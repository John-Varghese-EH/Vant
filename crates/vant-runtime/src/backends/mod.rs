use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::{BackendKind, RuntimeError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendInfo {
    pub kind: BackendKind,
    pub name: String,
    pub base_url: String,
    pub priority: u8,
    pub reachable: bool,
    pub models: Vec<String>,
}

#[async_trait]
pub trait InferenceBackend: Send + Sync {
    fn kind(&self) -> BackendKind;
    fn name(&self) -> &str;
    fn base_url(&self) -> &str;
    /// Higher priority backends are preferred when multiple engines serve the same model.
    fn priority(&self) -> u8;
    async fn health_check(&self) -> bool;
    async fn list_models(&self) -> Result<Vec<String>, RuntimeError>;
}

pub struct HttpEngineBackend {
    kind: BackendKind,
    name: String,
    base_url: String,
    health_path: &'static str,
    models_path: &'static str,
    priority: u8,
    client: reqwest::Client,
}

impl HttpEngineBackend {
    pub fn new(kind: BackendKind, base_url: impl Into<String>) -> Self {
        let (name, health_path, models_path, priority) = match kind {
            BackendKind::Vllm => ("vLLM", "/v1/models", "/v1/models", 100),
            BackendKind::Sglang => ("SGLang", "/v1/models", "/v1/models", 90),
            BackendKind::LlamaServer => ("llama-server", "/health", "/v1/models", 80),
            BackendKind::LmStudio => ("LM Studio", "/v1/models", "/v1/models", 70),
            BackendKind::Ollama => ("Ollama", "/api/tags", "/api/tags", 50),
            BackendKind::RpcSplit => ("RPC Split", "/health", "/v1/models", 85),
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_default();
        Self {
            kind,
            name: name.to_string(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            health_path,
            models_path,
            priority,
            client,
        }
    }
}

#[async_trait]
impl InferenceBackend for HttpEngineBackend {
    fn kind(&self) -> BackendKind {
        self.kind
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn priority(&self) -> u8 {
        self.priority
    }

    async fn health_check(&self) -> bool {
        let url = format!("{}{}", self.base_url, self.health_path);
        match self.client.get(&url).send().await {
            Ok(res) => res.status().is_success(),
            Err(_) => false,
        }
    }

    async fn list_models(&self) -> Result<Vec<String>, RuntimeError> {
        let url = format!("{}{}", self.base_url, self.models_path);
        let res = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| RuntimeError::ProbeFailed {
                url: url.clone(),
                message: e.to_string(),
            })?;
        if !res.status().is_success() {
            return Err(RuntimeError::UnexpectedStatus(res.status().as_u16()));
        }

        let json: serde_json::Value = res.json().await.unwrap_or_default();
        let mut models = Vec::new();
        if let Some(arr) = json.get("data").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                    models.push(id.to_string());
                }
            }
        } else if let Some(arr) = json.get("models").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(name) = item.get("name").and_then(|s| s.as_str()) {
                    models.push(name.to_string());
                }
            }
        }
        Ok(models)
    }
}

pub struct BackendRegistry {
    backends: Vec<Arc<dyn InferenceBackend>>,
    snapshot: RwLock<HashMap<String, BackendInfo>>,
}

impl BackendRegistry {
    pub fn new(backends: Vec<Arc<dyn InferenceBackend>>) -> Self {
        Self {
            backends,
            snapshot: RwLock::new(HashMap::new()),
        }
    }

    pub fn default_local() -> Self {
        Self::new(vec![
            Arc::new(HttpEngineBackend::new(
                BackendKind::Vllm,
                "http://127.0.0.1:8000",
            )),
            Arc::new(HttpEngineBackend::new(
                BackendKind::Sglang,
                "http://127.0.0.1:30000",
            )),
            Arc::new(HttpEngineBackend::new(
                BackendKind::LlamaServer,
                "http://127.0.0.1:8080",
            )),
            Arc::new(HttpEngineBackend::new(
                BackendKind::LmStudio,
                "http://127.0.0.1:1234",
            )),
            Arc::new(HttpEngineBackend::new(
                BackendKind::Ollama,
                "http://127.0.0.1:11434",
            )),
        ])
    }

    pub async fn refresh_all(&self) -> Vec<BackendInfo> {
        let mut infos = Vec::with_capacity(self.backends.len());
        let mut map = HashMap::new();

        for backend in &self.backends {
            let reachable = backend.health_check().await;
            let models = if reachable {
                backend.list_models().await.unwrap_or_default()
            } else {
                Vec::new()
            };
            let info = BackendInfo {
                kind: backend.kind(),
                name: backend.name().to_string(),
                base_url: backend.base_url().to_string(),
                priority: backend.priority(),
                reachable,
                models,
            };
            map.insert(backend.base_url().to_string(), info.clone());
            infos.push(info);
        }

        *self.snapshot.write().await = map;
        infos
    }

    /// Selects the highest-priority healthy backend currently serving `model`.
    pub async fn route_model(&self, model: &str) -> Option<Arc<dyn InferenceBackend>> {
        let snap = self.snapshot.read().await;
        let mut candidates: Vec<(u8, Arc<dyn InferenceBackend>)> = Vec::new();
        for backend in &self.backends {
            if let Some(info) = snap.get(backend.base_url()) {
                if info.reachable && info.models.iter().any(|m| m == model) {
                    candidates.push((backend.priority(), backend.clone()));
                }
            }
        }
        candidates.sort_by_key(|b| std::cmp::Reverse(b.0));
        candidates.into_iter().next().map(|(_, b)| b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use tokio::net::TcpListener;

    async fn spawn_mock_backend(router: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        tokio::task::yield_now().await;
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn routes_model_to_highest_priority_healthy_backend() {
        let ollama_app = Router::new().route(
            "/api/tags",
            get(|| async {
                Json(serde_json::json!({
                    "models": [
                        { "name": "qwen3.8-27b" },
                        { "name": "llama3.3:latest" }
                    ]
                }))
            }),
        );
        let vllm_app = Router::new().route(
            "/v1/models",
            get(|| async {
                Json(serde_json::json!({
                    "data": [
                        { "id": "qwen3.8-27b" }
                    ]
                }))
            }),
        );

        let ollama_url = spawn_mock_backend(ollama_app).await;
        let vllm_url = spawn_mock_backend(vllm_app).await;

        let registry = BackendRegistry::new(vec![
            Arc::new(HttpEngineBackend::new(
                BackendKind::Ollama,
                ollama_url.clone(),
            )),
            Arc::new(HttpEngineBackend::new(BackendKind::Vllm, vllm_url.clone())),
        ]);

        registry.refresh_all().await;

        // Shared model prioritizes vLLM over Ollama
        let routed_shared = registry.route_model("qwen3.8-27b").await.unwrap();
        assert_eq!(routed_shared.kind(), BackendKind::Vllm);
        assert_eq!(routed_shared.base_url(), vllm_url);

        // Ollama-only model routes to Ollama
        let routed_ollama = registry.route_model("llama3.3:latest").await.unwrap();
        assert_eq!(routed_ollama.kind(), BackendKind::Ollama);
        assert_eq!(routed_ollama.base_url(), ollama_url);

        // Unknown model returns None
        assert!(registry.route_model("nonexistent-model").await.is_none());
    }
}
