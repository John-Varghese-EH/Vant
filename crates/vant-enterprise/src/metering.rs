use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MeteringError {
    #[error("SQLite metering error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageRecord {
    pub timestamp_unix: i64,
    pub user_sub: String,
    pub group_name: String,
    pub model: String,
    pub backend: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub duration_ms: u64,
}

impl UsageRecord {
    pub fn now(
        user_sub: impl Into<String>,
        group_name: impl Into<String>,
        model: impl Into<String>,
        backend: impl Into<String>,
        prompt_tokens: u64,
        completion_tokens: u64,
        duration_ms: u64,
    ) -> Self {
        Self {
            timestamp_unix: Utc::now().timestamp(),
            user_sub: user_sub.into(),
            group_name: group_name.into(),
            model: model.into(),
            backend: backend.into(),
            prompt_tokens,
            completion_tokens,
            duration_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    User,
    Group,
    Model,
}

impl GroupBy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_lowercase().as_str() {
            "user" => Ok(Self::User),
            "group" => Ok(Self::Group),
            "model" => Ok(Self::Model),
            other => Err(format!(
                "Invalid --group-by '{}'; expected user, group, or model",
                other
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    Table,
    Json,
    Csv,
}

impl ReportFormat {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_lowercase().as_str() {
            "table" => Ok(Self::Table),
            "json" => Ok(Self::Json),
            "csv" => Ok(Self::Csv),
            other => Err(format!(
                "Invalid --format '{}'; expected table, json, or csv",
                other
            )),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RateCard {
    pub default_rate_per_1m_tokens: Option<f64>,
    pub gpu_hour_rate: Option<f64>,
    pub model_rates_per_1m_tokens: HashMap<String, f64>,
}

impl RateCard {
    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self, MeteringError> {
        let raw = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    pub fn estimate_cost(
        &self,
        model: Option<&str>,
        prompt_tokens: u64,
        completion_tokens: u64,
        duration_ms: u64,
    ) -> f64 {
        let total_tokens = (prompt_tokens + completion_tokens) as f64;
        let token_rate = model
            .and_then(|m| self.model_rates_per_1m_tokens.get(m).copied())
            .or(self.default_rate_per_1m_tokens)
            .unwrap_or(0.0);
        let token_cost = (total_tokens / 1_000_000.0) * token_rate;
        let gpu_hours = (duration_ms as f64) / 3_600_000.0;
        let gpu_cost = gpu_hours * self.gpu_hour_rate.unwrap_or(0.0);
        token_cost + gpu_cost
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAggregate {
    pub key: String,
    pub request_count: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub duration_ms: u64,
    pub estimated_cost_usd: f64,
}

pub struct UsageLedger {
    conn: Mutex<Connection>,
}

impl UsageLedger {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, MeteringError> {
        let path = db_path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS usage_events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 timestamp_unix INTEGER NOT NULL,
                 user_sub TEXT NOT NULL,
                 group_name TEXT NOT NULL,
                 model TEXT NOT NULL,
                 backend TEXT NOT NULL,
                 prompt_tokens INTEGER NOT NULL,
                 completion_tokens INTEGER NOT NULL,
                 duration_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_usage_ts ON usage_events(timestamp_unix);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn record(&self, ev: &UsageRecord) -> Result<(), MeteringError> {
        let conn = self.conn.lock().expect("usage ledger mutex poisoned");
        conn.execute(
            "INSERT INTO usage_events (
                timestamp_unix, user_sub, group_name, model, backend,
                prompt_tokens, completion_tokens, duration_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                ev.timestamp_unix,
                ev.user_sub,
                ev.group_name,
                ev.model,
                ev.backend,
                ev.prompt_tokens as i64,
                ev.completion_tokens as i64,
                ev.duration_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn query_report(
        &self,
        since_unix: i64,
        group_by: GroupBy,
        rate_card: Option<&RateCard>,
    ) -> Result<Vec<UsageAggregate>, MeteringError> {
        let conn = self.conn.lock().expect("usage ledger mutex poisoned");
        let group_col = match group_by {
            GroupBy::User => "user_sub",
            GroupBy::Group => "group_name",
            GroupBy::Model => "model",
        };

        let sql = format!(
            "SELECT {col}, COUNT(*), COALESCE(SUM(prompt_tokens), 0),
                    COALESCE(SUM(completion_tokens), 0), COALESCE(SUM(duration_ms), 0)
             FROM usage_events
             WHERE timestamp_unix >= ?1
             GROUP BY {col}
             ORDER BY SUM(prompt_tokens + completion_tokens) DESC",
            col = group_col
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![since_unix], |row| {
            let key: String = row.get(0)?;
            let request_count: i64 = row.get(1)?;
            let prompt_tokens: i64 = row.get(2)?;
            let completion_tokens: i64 = row.get(3)?;
            let duration_ms: i64 = row.get(4)?;
            Ok((
                key,
                request_count.max(0) as u64,
                prompt_tokens.max(0) as u64,
                completion_tokens.max(0) as u64,
                duration_ms.max(0) as u64,
            ))
        })?;

        let mut out = Vec::new();
        for item in rows {
            let (key, request_count, prompt_tokens, completion_tokens, duration_ms) = item?;
            let model_hint = if group_by == GroupBy::Model {
                Some(key.as_str())
            } else {
                None
            };
            let estimated_cost_usd = rate_card
                .map(|rc| {
                    rc.estimate_cost(model_hint, prompt_tokens, completion_tokens, duration_ms)
                })
                .unwrap_or(0.0);
            out.push(UsageAggregate {
                key,
                request_count,
                prompt_tokens,
                completion_tokens,
                duration_ms,
                estimated_cost_usd,
            });
        }
        Ok(out)
    }
}

pub fn format_report(rows: &[UsageAggregate], fmt: ReportFormat) -> Result<String, MeteringError> {
    match fmt {
        ReportFormat::Json => Ok(serde_json::to_string_pretty(rows)?),
        ReportFormat::Csv => {
            let mut out = String::from(
                "key,requests,prompt_tokens,completion_tokens,duration_ms,estimated_cost_usd\n",
            );
            for r in rows {
                let escaped = if r.key.contains(',') || r.key.contains('"') {
                    format!("\"{}\"", r.key.replace('"', "\"\""))
                } else {
                    r.key.clone()
                };
                out.push_str(&format!(
                    "{},{},{},{},{},{:.6}\n",
                    escaped,
                    r.request_count,
                    r.prompt_tokens,
                    r.completion_tokens,
                    r.duration_ms,
                    r.estimated_cost_usd
                ));
            }
            Ok(out)
        }
        ReportFormat::Table => {
            if rows.is_empty() {
                return Ok("No usage records found for the requested window.".to_string());
            }
            let mut out = format!(
                "{:<24} {:>8} {:>12} {:>12} {:>12} {:>10}\n",
                "KEY", "REQUESTS", "PROMPT_TOK", "COMPL_TOK", "DURATION_MS", "COST_USD"
            );
            for r in rows {
                let k: String = r.key.chars().take(22).collect();
                out.push_str(&format!(
                    "{:<24} {:>8} {:>12} {:>12} {:>12} {:>10.4}\n",
                    k,
                    r.request_count,
                    r.prompt_tokens,
                    r.completion_tokens,
                    r.duration_ms,
                    r.estimated_cost_usd
                ));
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_usage_ledger_and_report_formats() {
        let dir = std::env::temp_dir().join(format!("vant-meter-{}", uuid::Uuid::new_v4()));
        let db_path = dir.join("usage.db");
        let ledger = UsageLedger::open(&db_path).unwrap();

        let now = Utc::now().timestamp();
        ledger
            .record(&UsageRecord {
                timestamp_unix: now - 60,
                user_sub: "alice@corp.internal".into(),
                group_name: "ml-engineers".into(),
                model: "qwen3.8-27b".into(),
                backend: "vllm".into(),
                prompt_tokens: 100_000,
                completion_tokens: 50_000,
                duration_ms: 18_000,
            })
            .unwrap();
        ledger
            .record(&UsageRecord {
                timestamp_unix: now - 30,
                user_sub: "bob@corp.internal".into(),
                group_name: "contractors".into(),
                model: "llama3.3-70b".into(),
                backend: "sglang".into(),
                prompt_tokens: 200_000,
                completion_tokens: 100_000,
                duration_ms: 36_000,
            })
            .unwrap();

        let mut rates = RateCard {
            default_rate_per_1m_tokens: Some(1.0),
            gpu_hour_rate: Some(2.0),
            model_rates_per_1m_tokens: HashMap::new(),
        };
        rates
            .model_rates_per_1m_tokens
            .insert("qwen3.8-27b".to_string(), 0.8);

        let by_model = ledger
            .query_report(now - 3600, GroupBy::Model, Some(&rates))
            .unwrap();
        assert_eq!(by_model.len(), 2);
        assert_eq!(by_model[0].key, "llama3.3-70b");
        assert_eq!(by_model[0].prompt_tokens, 200_000);
        assert!(by_model[0].estimated_cost_usd > 0.3);

        let by_group = ledger
            .query_report(now - 3600, GroupBy::Group, Some(&rates))
            .unwrap();
        assert_eq!(by_group.len(), 2);

        let table = format_report(&by_model, ReportFormat::Table).unwrap();
        assert!(table.contains("llama3.3-70b"));
        let json = format_report(&by_model, ReportFormat::Json).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 2);
        let csv = format_report(&by_model, ReportFormat::Csv).unwrap();
        assert!(csv.starts_with(
            "key,requests,prompt_tokens,completion_tokens,duration_ms,estimated_cost_usd\n"
        ));
        assert!(csv.contains("qwen3.8-27b,1,100000,50000,18000"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
