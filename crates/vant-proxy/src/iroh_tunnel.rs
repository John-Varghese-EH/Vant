use crate::host_filter::{validate_remote_request, HostFilterConfig};
use crate::{ProxyError, UpstreamClient, UpstreamResponse};
use async_trait::async_trait;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use vant_core::AccessTokenClaims;

const MAX_PROXY_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyRequestFrame {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProxyResponseFrame {
    Head {
        status: u16,
        headers: Vec<(String, String)>,
    },
    Chunk(Vec<u8>),
    End,
    Error {
        status: u16,
        message: String,
    },
}

async fn write_proxy_frame<T: Serialize>(
    send: &mut SendStream,
    value: &T,
) -> Result<(), ProxyError> {
    let bytes = postcard::to_allocvec(value).map_err(|e| ProxyError::Upstream(e.to_string()))?;
    if bytes.len() > MAX_PROXY_FRAME_BYTES {
        return Err(ProxyError::Upstream(
            "proxy frame exceeds limit".to_string(),
        ));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    send.write_all(&len)
        .await
        .map_err(|e| ProxyError::Upstream(e.to_string()))?;
    send.write_all(&bytes)
        .await
        .map_err(|e| ProxyError::Upstream(e.to_string()))?;
    Ok(())
}

async fn read_proxy_frame<T: for<'de> Deserialize<'de>>(
    recv: &mut RecvStream,
) -> Result<T, ProxyError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| ProxyError::Upstream(e.to_string()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_PROXY_FRAME_BYTES {
        return Err(ProxyError::Upstream(format!(
            "invalid proxy frame length {}",
            len
        )));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| ProxyError::Upstream(e.to_string()))?;
    postcard::from_bytes(&buf).map_err(|e| ProxyError::Upstream(e.to_string()))
}

/// Client-side UpstreamClient multiplexing HTTP inference requests over `iroh` QUIC `open_bi()`.
pub struct IrohProxyUpstream {
    conn: Connection,
    timeout: Duration,
}

impl IrohProxyUpstream {
    pub fn new(conn: Connection, timeout: Duration) -> Self {
        Self { conn, timeout }
    }
}

#[async_trait]
impl UpstreamClient for IrohProxyUpstream {
    async fn forward(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<UpstreamResponse, ProxyError> {
        let req_frame = ProxyRequestFrame {
            method: method.to_string(),
            path: path.to_string(),
            headers: headers.to_vec(),
            body,
        };

        let fut = async {
            let (mut send, mut recv) = self
                .conn
                .open_bi()
                .await
                .map_err(|e| ProxyError::Upstream(e.to_string()))?;

            write_proxy_frame(&mut send, &req_frame).await?;
            let _ = send.finish();

            let mut status = 200u16;
            let mut resp_headers = Vec::new();
            let mut full_body = Vec::new();

            loop {
                let frame: ProxyResponseFrame = read_proxy_frame(&mut recv).await?;
                match frame {
                    ProxyResponseFrame::Head {
                        status: s,
                        headers: h,
                    } => {
                        status = s;
                        resp_headers = h;
                    }
                    ProxyResponseFrame::Chunk(data) => {
                        full_body.extend_from_slice(&data);
                    }
                    ProxyResponseFrame::End => break,
                    ProxyResponseFrame::Error { status: s, message } => {
                        return Ok(UpstreamResponse {
                            status: s,
                            headers: vec![("content-type".to_string(), "text/plain".to_string())],
                            body: message.into_bytes(),
                        });
                    }
                }
            }

            Ok(UpstreamResponse {
                status,
                headers: resp_headers,
                body: full_body,
            })
        };

        tokio::time::timeout(self.timeout, fut).await.map_err(|_| {
            ProxyError::Upstream(format!("inference timeout after {:?}", self.timeout))
        })?
    }
}

/// Host-side handler for an incoming multiplexed QUIC HTTP proxy stream.
pub async fn handle_iroh_proxy_stream(
    mut send: SendStream,
    mut recv: RecvStream,
    claims: &AccessTokenClaims,
    filter_cfg: &HostFilterConfig,
    local_upstream: &dyn UpstreamClient,
) -> Result<(), ProxyError> {
    let req: ProxyRequestFrame = read_proxy_frame(&mut recv).await?;

    if let Err(err) = validate_remote_request(&req.method, &req.path, &req.body, claims, filter_cfg)
    {
        let _ = write_proxy_frame(
            &mut send,
            &ProxyResponseFrame::Error {
                status: 403,
                message: err.to_string(),
            },
        )
        .await;
        let _ = send.finish();
        return Ok(());
    }

    match local_upstream
        .forward(&req.method, &req.path, &req.headers, req.body)
        .await
    {
        Ok(resp) => {
            write_proxy_frame(
                &mut send,
                &ProxyResponseFrame::Head {
                    status: resp.status,
                    headers: resp.headers,
                },
            )
            .await?;
            for chunk in resp.body.chunks(64 * 1024) {
                write_proxy_frame(&mut send, &ProxyResponseFrame::Chunk(chunk.to_vec())).await?;
            }
            write_proxy_frame(&mut send, &ProxyResponseFrame::End).await?;
        }
        Err(e) => {
            write_proxy_frame(
                &mut send,
                &ProxyResponseFrame::Error {
                    status: 502,
                    message: e.to_string(),
                },
            )
            .await?;
        }
    }

    let _ = send.finish();
    Ok(())
}
