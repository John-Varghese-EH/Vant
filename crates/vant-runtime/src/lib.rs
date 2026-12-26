pub mod backends;
pub mod quota;
pub mod split;

use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

pub use backends::{BackendInfo, BackendRegistry, HttpEngineBackend, InferenceBackend};
pub use quota::{QuotaError, QuotaManager, QuotaPermit};
pub use split::{
    bind_coordinator_worker_tunnel, bind_rpc_endpoint, format_llama_server_rpc_args,
    serve_rpc_worker, spawn_local_rpc_server, RpcHandshake, RpcHandshakeAck, SplitError,
    WorkerHardwareInfo, WorkerTunnelBinding, VANT_RPC_ALPN,
};

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("HTTP probe failed for {url}: {message}")]
    ProbeFailed { url: String, message: String },
    #[error("Backend returned status {0}")]
    UnexpectedStatus(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Ollama,
    Vllm,
    Sglang,
    LlamaServer,
    LmStudio,
    RpcSplit,
}

impl BackendKind {
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "vllm" => Self::Vllm,
            "sglang" => Self::Sglang,
            "llama" | "llama-server" | "llama_server" | "llamacpp" => Self::LlamaServer,
            "lmstudio" | "lm-studio" | "lm_studio" => Self::LmStudio,
            "rpc" | "rpc-split" | "prima" => Self::RpcSplit,
            _ => Self::Ollama,
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Ollama => 11434,
            Self::Vllm => 8000,
            Self::Sglang => 30000,
            Self::LlamaServer => 8080,
            Self::LmStudio => 1234,
            Self::RpcSplit => 8080,
        }
    }

    pub fn models_path(self) -> &'static str {
        match self {
            Self::Ollama => "/api/tags",
            Self::Vllm | Self::Sglang | Self::LlamaServer | Self::LmStudio | Self::RpcSplit => {
                "/v1/models"
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendConfig {
    pub kind: BackendKind,
    pub host: String,
    pub port: u16,
}

impl BackendConfig {
    pub fn new(kind: BackendKind, host: impl Into<String>, port: Option<u16>) -> Self {
        Self {
            kind,
            host: host.into(),
            port: port.unwrap_or_else(|| kind.default_port()),
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }

    pub fn models_url(&self) -> String {
        format!("{}{}", self.base_url(), self.kind.models_path())
    }
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self::new(BackendKind::Ollama, "127.0.0.1", None)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendHealth {
    pub reachable: bool,
    pub models: Vec<String>,
}

pub struct RuntimeManager {
    config: BackendConfig,
    client: reqwest::Client,
}

impl RuntimeManager {
    pub fn new(config: BackendConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_default();
        Self { config, client }
    }

    pub fn config(&self) -> &BackendConfig {
        &self.config
    }

    pub async fn probe(&self) -> Result<BackendHealth, RuntimeError> {
        let url = self.config.models_url();
        let res = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| RuntimeError::ProbeFailed {
                url: url.clone(),
                message: e.to_string(),
            })?;

        let status = res.status().as_u16();
        if !res.status().is_success() {
            return Err(RuntimeError::UnexpectedStatus(status));
        }

        let json: serde_json::Value = res.json().await.unwrap_or_default();
        let mut models = Vec::new();
        if let Some(arr) = json.get("models").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(name) = item.get("name").and_then(|s| s.as_str()) {
                    models.push(name.to_string());
                }
            }
        } else if let Some(arr) = json.get("data").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                    models.push(id.to_string());
                }
            }
        }

        Ok(BackendHealth {
            reachable: true,
            models,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_defaults_and_urls() {
        let vllm = BackendConfig::new(BackendKind::Vllm, "127.0.0.1", None);
        assert_eq!(vllm.port, 8000);
        assert_eq!(vllm.models_url(), "http://127.0.0.1:8000/v1/models");

        let ollama = BackendConfig::new(BackendKind::Ollama, "127.0.0.1", Some(11435));
        assert_eq!(ollama.models_url(), "http://127.0.0.1:11435/api/tags");
    }
}
