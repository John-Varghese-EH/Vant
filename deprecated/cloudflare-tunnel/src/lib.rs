pub mod process;

use async_trait::async_trait;
use process::{CloudflareMode, CloudflareTunnelProcess, ProcessError};
use std::net::SocketAddr;
use std::time::Duration;
use thiserror::Error;
use vant_net::{NetError, NoiseWsListener, TransportConnection, TransportListener};

#[derive(Debug, Error)]
pub enum CloudflareError {
    #[error("Underlying Noise/WebSocket listener error: {0}")]
    Net(#[from] NetError),
    #[error("Cloudflared process error: {0}")]
    Process(#[from] ProcessError),
}

/// Legacy transport combining a local Noise-XX WebSocket listener with an
/// external `cloudflared` tunnel process (Quick or Named tunnel).
pub struct CloudflareTransport {
    listener: NoiseWsListener,
    tunnel: Option<CloudflareTunnelProcess>,
}

impl CloudflareTransport {
    pub async fn bind_local_only(
        bind_addr: &str,
        local_noise_priv: [u8; 32],
    ) -> Result<Self, CloudflareError> {
        let listener = NoiseWsListener::bind(bind_addr, local_noise_priv).await?;
        Ok(Self {
            listener,
            tunnel: None,
        })
    }

    pub async fn bind_with_tunnel(
        bind_addr: &str,
        local_noise_priv: [u8; 32],
        mode: CloudflareMode,
        startup_timeout: Duration,
    ) -> Result<Self, CloudflareError> {
        let listener = NoiseWsListener::bind(bind_addr, local_noise_priv).await?;
        let port = listener.local_addr().port();
        let tunnel = CloudflareTunnelProcess::spawn(port, mode, startup_timeout).await?;
        Ok(Self {
            listener,
            tunnel: Some(tunnel),
        })
    }

    pub fn public_url(&self) -> Option<&str> {
        self.tunnel.as_ref().and_then(|t| t.public_url.as_deref())
    }

    pub async fn shutdown(&mut self) {
        if let Some(ref mut proc) = self.tunnel {
            proc.stop().await;
        }
        self.tunnel = None;
    }
}

#[async_trait]
impl TransportListener for CloudflareTransport {
    fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr()
    }

    async fn accept(&self) -> Result<Box<dyn TransportConnection>, NetError> {
        self.listener.accept().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vant_core::NodeIdentity;

    #[tokio::test]
    async fn binds_local_noise_listener_without_cloudflared_binary() {
        let id = NodeIdentity::generate().unwrap();
        let transport = CloudflareTransport::bind_local_only("127.0.0.1:0", id.noise_private)
            .await
            .unwrap();
        assert_ne!(transport.local_addr().port(), 0);
        assert!(transport.public_url().is_none());
    }
}
