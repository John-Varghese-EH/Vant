use axum::{extract::State, http::header, response::IntoResponse, routing::get, Router};
use chrono::{DateTime, Utc};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::TracerProvider;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditEventType {
    AuthAttempt,
    TokenIssued,
    TokenRevoked,
    InferenceRequest,
}

/// Privacy-safe metadata-only audit event. Prompt and completion bodies are strictly excluded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub timestamp: DateTime<Utc>,
    pub event_type: AuditEventType,
    pub peer_endpoint_id: Option<String>,
    pub token_id: Option<String>,
    pub model: Option<String>,
    pub backend: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub ttft_ms: Option<u64>,
    pub total_duration_ms: Option<u64>,
    pub status_code: u16,
}

impl AuditEvent {
    pub fn new(event_type: AuditEventType, status_code: u16) -> Self {
        Self {
            timestamp: Utc::now(),
            event_type,
            peer_endpoint_id: None,
            token_id: None,
            model: None,
            backend: None,
            prompt_tokens: None,
            completion_tokens: None,
            ttft_ms: None,
            total_duration_ms: None,
            status_code,
        }
    }
}

pub struct AuditLogger {
    path: Option<PathBuf>,
    write_lock: Mutex<()>,
}

impl AuditLogger {
    pub fn disabled() -> Self {
        Self {
            path: None,
            write_lock: Mutex::new(()),
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let path_buf = path.as_ref().to_path_buf();
        if let Some(parent) = path_buf.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !path_buf.exists() {
            std::fs::write(&path_buf, b"")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path_buf, std::fs::Permissions::from_mode(0o600))?;
            }
        }
        Ok(Self {
            path: Some(path_buf),
            write_lock: Mutex::new(()),
        })
    }

    pub fn record(&self, event: &AuditEvent) -> Result<(), std::io::Error> {
        let Some(ref path) = self.path else {
            return Ok(());
        };
        let line = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string());
        let _guard = self.write_lock.lock().expect("audit lock poisoned");
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}", line)?;
        Ok(())
    }
}

#[derive(Default)]
pub struct MetricsRegistry {
    pub active_p2p_sessions: AtomicU64,
    pub direct_connections_total: AtomicU64,
    pub relayed_connections_total: AtomicU64,
    pub ttft_ms_sum: AtomicU64,
    pub ttft_ms_count: AtomicU64,
    pub tokens_generated_total: AtomicU64,
}

impl MetricsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_ttft_ms(&self, ms: u64) {
        self.ttft_ms_sum.fetch_add(ms, Ordering::Relaxed);
        self.ttft_ms_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_tokens(&self, count: u64) {
        self.tokens_generated_total
            .fetch_add(count, Ordering::Relaxed);
    }

    pub fn render_prometheus(&self) -> String {
        format!(
            concat!(
                "# TYPE vant_active_p2p_sessions gauge\n",
                "vant_active_p2p_sessions {}\n",
                "# TYPE vant_direct_connections_total counter\n",
                "vant_direct_connections_total {}\n",
                "# TYPE vant_relayed_connections_total counter\n",
                "vant_relayed_connections_total {}\n",
                "# TYPE vant_ttft_ms_sum counter\n",
                "vant_ttft_ms_sum {}\n",
                "# TYPE vant_ttft_ms_count counter\n",
                "vant_ttft_ms_count {}\n",
                "# TYPE vant_tokens_generated_total counter\n",
                "vant_tokens_generated_total {}\n"
            ),
            self.active_p2p_sessions.load(Ordering::Relaxed),
            self.direct_connections_total.load(Ordering::Relaxed),
            self.relayed_connections_total.load(Ordering::Relaxed),
            self.ttft_ms_sum.load(Ordering::Relaxed),
            self.ttft_ms_count.load(Ordering::Relaxed),
            self.tokens_generated_total.load(Ordering::Relaxed),
        )
    }
}

async fn prometheus_metrics_handler(State(reg): State<Arc<MetricsRegistry>>) -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        reg.render_prometheus(),
    )
}

/// Binds an opt-in Prometheus `/metrics` endpoint strictly on `127.0.0.1:<port>`.
pub async fn spawn_prometheus_server(
    port: u16,
    registry: Arc<MetricsRegistry>,
) -> Result<(), std::io::Error> {
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", port)).await?;
    let app = Router::new()
        .route("/metrics", get(prometheus_metrics_handler))
        .with_state(registry);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(())
}

/// Initializes OpenTelemetry tracing when `--otlp-endpoint` is provided.
pub fn init_otel_tracing(otlp_endpoint: Option<&str>) -> Option<TracerProvider> {
    let endpoint = otlp_endpoint.map(str::trim).filter(|s| !s.is_empty())?;
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_endpoint(endpoint)
        .build()
        .ok()?;
    let provider = TracerProvider::builder()
        .with_batch_exporter(exporter, opentelemetry_sdk::runtime::Tokio)
        .build();
    let tracer = provider.tracer("vant");
    let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::from_default_env())
        .with(otel_layer)
        .try_init();
    Some(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_excludes_prompt_content_and_emits_ndjson() {
        let path = std::env::temp_dir().join(format!("vant-audit-{}.ndjson", uuid::Uuid::new_v4()));
        let logger = AuditLogger::open(&path).unwrap();

        let mut ev = AuditEvent::new(AuditEventType::InferenceRequest, 200);
        ev.peer_endpoint_id = Some("peer-123".to_string());
        ev.token_id = Some("tok-abc".to_string());
        ev.model = Some("qwen2.5-coder:32b".to_string());
        ev.backend = Some("vllm".to_string());
        ev.prompt_tokens = Some(128);
        ev.completion_tokens = Some(64);
        ev.ttft_ms = Some(42);
        ev.total_duration_ms = Some(850);
        logger.record(&ev).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(parsed["event_type"], "inference_request");
        assert_eq!(parsed["status_code"], 200);
        assert!(parsed.get("prompt").is_none());
        assert!(parsed.get("messages").is_none());
        assert!(parsed.get("completion").is_none());
        assert!(!raw.contains("SECRET_USER_PROMPT"));

        let _ = std::fs::remove_file(&path);
    }
}
