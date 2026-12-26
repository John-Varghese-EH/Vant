pub mod iroh_transport;

pub use iroh_transport::{
    serve_iroh_connections, AuthenticatedIrohClient, ConnectionPathKind, ControlFrame, IrohConfig,
    IrohTransport, RelayConfig, VANT_COMPUTE_ALPN,
};

use async_trait::async_trait;
use futures_util::StreamExt;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::net::TcpListener;
use vant_core::{
    handshake_as_initiator, handshake_as_responder, BoxSink, BoxStream, NoiseSession,
    TransportError,
};

pub const MDNS_SERVICE_TYPE: &str = "_vant._tcp.local.";

#[derive(Debug, Error)]
pub enum NetError {
    #[error("Transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid endpoint '{0}': {1}")]
    InvalidEndpoint(String, String),
    #[error("mDNS error: {0}")]
    Mdns(String),
    #[error("Not implemented for mode: {0}")]
    UnsupportedMode(String),
    #[error("Iroh transport error: {0}")]
    Iroh(String),
    #[error("Authentication failed: {0}")]
    Auth(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    NoiseWebSocket,
    IrohQuic,
    MdnsLan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerEndpoint {
    pub mode: TransportMode,
    pub address: String,
    pub token: Option<String>,
}

impl PeerEndpoint {
    pub fn parse(raw: &str) -> Result<Self, NetError> {
        let trimmed = raw
            .trim()
            .trim_matches(|c| c == '"' || c == '\'' || c == '`');
        if trimmed.is_empty() {
            return Err(NetError::InvalidEndpoint(
                raw.to_string(),
                "empty endpoint".to_string(),
            ));
        }

        if trimmed.starts_with("iroh://") {
            return Ok(Self {
                mode: TransportMode::IrohQuic,
                address: trimmed.to_string(),
                token: None,
            });
        }

        if trimmed.starts_with("vant://") {
            let parsed = url::Url::parse(trimmed)
                .map_err(|e| NetError::InvalidEndpoint(raw.to_string(), e.to_string()))?;
            let mut target_url = None;
            let mut token = None;
            for (k, v) in parsed.query_pairs() {
                if k == "url" {
                    target_url = Some(v.into_owned());
                } else if k == "token" {
                    token = Some(v.into_owned());
                }
            }
            let addr = target_url.unwrap_or_else(|| trimmed.to_string());
            return Ok(Self {
                mode: TransportMode::NoiseWebSocket,
                address: addr,
                token,
            });
        }

        let normalized = if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
            trimmed.to_string()
        } else if let Some(rest) = trimmed.strip_prefix("http://") {
            format!("ws://{}", rest)
        } else if let Some(rest) = trimmed.strip_prefix("https://") {
            format!("wss://{}", rest)
        } else if trimmed.contains(':') {
            format!("ws://{}", trimmed)
        } else {
            format!("ws://{}:8384", trimmed)
        };

        Ok(Self {
            mode: TransportMode::NoiseWebSocket,
            address: normalized,
            token: None,
        })
    }
}

#[async_trait]
pub trait TransportConnection: Send {
    fn peer_id(&self) -> &str;
    fn mode(&self) -> TransportMode;
    async fn send(&mut self, payload: &[u8]) -> Result<(), NetError>;
    async fn recv(&mut self) -> Result<Vec<u8>, NetError>;
}

#[async_trait]
pub trait TransportListener: Send + Sync {
    fn local_addr(&self) -> SocketAddr;
    async fn accept(&self) -> Result<Box<dyn TransportConnection>, NetError>;
}

pub struct NoiseWsConnection {
    session: NoiseSession,
}

#[async_trait]
impl TransportConnection for NoiseWsConnection {
    fn peer_id(&self) -> &str {
        self.session.peer_id()
    }

    fn mode(&self) -> TransportMode {
        TransportMode::NoiseWebSocket
    }

    async fn send(&mut self, payload: &[u8]) -> Result<(), NetError> {
        self.session.send(payload).await?;
        Ok(())
    }

    async fn recv(&mut self) -> Result<Vec<u8>, NetError> {
        Ok(self.session.recv().await?)
    }
}

pub struct NoiseWsListener {
    listener: TcpListener,
    local_addr: SocketAddr,
    local_noise_priv: [u8; 32],
}

impl NoiseWsListener {
    pub async fn bind(addr: &str, local_noise_priv: [u8; 32]) -> Result<Self, NetError> {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            listener,
            local_addr,
            local_noise_priv,
        })
    }
}

#[async_trait]
impl TransportListener for NoiseWsListener {
    fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    async fn accept(&self) -> Result<Box<dyn TransportConnection>, NetError> {
        let (stream, _) = self.listener.accept().await?;
        let ws = tokio_tungstenite::accept_async(stream)
            .await
            .map_err(TransportError::WebSocket)?;
        let (tx, rx) = ws.split();
        let tx: BoxSink = Box::new(tx);
        let rx: BoxStream = Box::new(rx);
        let session = handshake_as_responder(tx, rx, &self.local_noise_priv).await?;
        Ok(Box::new(NoiseWsConnection { session }))
    }
}

pub async fn connect_noise_ws(
    endpoint: &PeerEndpoint,
    local_noise_priv: [u8; 32],
) -> Result<NoiseWsConnection, NetError> {
    if endpoint.mode != TransportMode::NoiseWebSocket {
        return Err(NetError::UnsupportedMode(format!("{:?}", endpoint.mode)));
    }
    let (ws, _) = tokio_tungstenite::connect_async(&endpoint.address)
        .await
        .map_err(TransportError::WebSocket)?;
    let (tx, rx) = ws.split();
    let tx: BoxSink = Box::new(tx);
    let rx: BoxStream = Box::new(rx);
    let session = handshake_as_initiator(tx, rx, &local_noise_priv).await?;
    Ok(NoiseWsConnection { session })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub peer_id: String,
    pub device_name: String,
    pub address: String,
    pub port: u16,
}

pub struct MdnsDiscovery {
    daemon: ServiceDaemon,
}

impl MdnsDiscovery {
    pub fn new() -> Result<Self, NetError> {
        let daemon = ServiceDaemon::new().map_err(|e| NetError::Mdns(e.to_string()))?;
        Ok(Self { daemon })
    }

    pub fn advertise(&self, peer_id: &str, device_name: &str, port: u16) -> Result<(), NetError> {
        let instance_name = format!("vant-{}", &peer_id[..8.min(peer_id.len())]);
        let host_label = format!("{}.local.", instance_name);
        let mut props = HashMap::new();
        props.insert("peer_id".to_string(), peer_id.to_string());
        props.insert("device_name".to_string(), device_name.to_string());

        let service = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance_name,
            &host_label,
            "",
            port,
            props,
        )
        .map_err(|e| NetError::Mdns(e.to_string()))?
        .enable_addr_auto();

        self.daemon
            .register(service)
            .map_err(|e| NetError::Mdns(e.to_string()))?;
        Ok(())
    }

    pub fn browse(&self) -> Result<Arc<Mutex<Vec<DiscoveredPeer>>>, NetError> {
        let receiver = self
            .daemon
            .browse(MDNS_SERVICE_TYPE)
            .map_err(|e| NetError::Mdns(e.to_string()))?;
        let peers = Arc::new(Mutex::new(Vec::<DiscoveredPeer>::new()));
        let peers_clone = peers.clone();

        std::thread::spawn(move || {
            while let Ok(event) = receiver.recv() {
                if let ServiceEvent::ServiceResolved(info) = event {
                    let peer_id = info
                        .get_property_val_str("peer_id")
                        .unwrap_or_default()
                        .to_string();
                    let device_name = info
                        .get_property_val_str("device_name")
                        .unwrap_or("Vant Host")
                        .to_string();
                    if let Some(addr) = info.get_addresses().iter().next() {
                        let entry = DiscoveredPeer {
                            peer_id,
                            device_name,
                            address: addr.to_string(),
                            port: info.get_port(),
                        };
                        if let Ok(mut guard) = peers_clone.lock() {
                            guard.retain(|p| p.peer_id != entry.peer_id);
                            guard.push(entry);
                        }
                    }
                }
            }
        });

        Ok(peers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vant_core::NodeIdentity;

    #[test]
    fn parse_endpoints() {
        let ws = PeerEndpoint::parse("192.168.1.40").unwrap();
        assert_eq!(ws.mode, TransportMode::NoiseWebSocket);
        assert_eq!(ws.address, "ws://192.168.1.40:8384");

        let iroh = PeerEndpoint::parse("iroh://node123").unwrap();
        assert_eq!(iroh.mode, TransportMode::IrohQuic);
    }

    #[tokio::test]
    async fn noise_ws_loopback_handshake_and_echo() {
        let host_id = NodeIdentity::generate().unwrap();
        let client_id = NodeIdentity::generate().unwrap();

        let listener = NoiseWsListener::bind("127.0.0.1:0", host_id.noise_private)
            .await
            .unwrap();
        let addr = listener.local_addr();

        let server_task = tokio::spawn(async move {
            let mut conn = listener.accept().await.unwrap();
            let msg = conn.recv().await.unwrap();
            assert_eq!(msg, b"ping-vant");
            conn.send(b"pong-vant").await.unwrap();
            conn.peer_id().to_string()
        });

        let ep = PeerEndpoint::parse(&format!("ws://{}", addr)).unwrap();
        let mut client_conn = connect_noise_ws(&ep, client_id.noise_private)
            .await
            .unwrap();
        assert_eq!(client_conn.peer_id(), host_id.peer_id());

        client_conn.send(b"ping-vant").await.unwrap();
        let reply = client_conn.recv().await.unwrap();
        assert_eq!(reply, b"pong-vant");

        let seen_client = server_task.await.unwrap();
        assert_eq!(seen_client, client_id.peer_id());
    }
}
