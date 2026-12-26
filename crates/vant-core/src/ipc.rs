use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum IpcRequest {
    Status,
    Sessions,
    Invite {
        models: Vec<String>,
        ttl_secs: u64,
        max_concurrent: u32,
        rpm: u32,
        renewable: bool,
    },
    Revoke {
        token_id: String,
    },
    Backends,
    PoolList {
        pool: String,
    },
    PoolSetState {
        pool: String,
        peer_id: String,
        state: crate::PeerState,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub data: Option<serde_json::Value>,
    pub error: Option<String>,
}

impl IpcResponse {
    pub fn success(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(msg.into()),
        }
    }
}
