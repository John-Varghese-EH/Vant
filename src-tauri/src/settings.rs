use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

fn default_host_port() -> u16 {
    8384
}
fn default_max_concurrent_requests() -> u8 {
    4
}
fn default_max_payload_bytes() -> usize {
    1024 * 1024
}
fn default_max_context_tokens() -> u32 {
    4096
}
fn default_api_proxy_port() -> u16 {
    11434
}
fn default_inference_engine() -> String {
    "ollama".to_string()
}
fn default_inference_port() -> u16 {
    11434
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppSettings {
    pub cloudflare_token: Option<String>,
    pub cloudflare_tunnel_url: Option<String>,
    pub gemini_api_key: Option<String>,
    pub groq_api_key: Option<String>,
    #[serde(default = "default_host_port")]
    pub host_port: u16,
    #[serde(default)]
    pub auto_start_hosting: bool,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default = "default_max_concurrent_requests")]
    pub max_concurrent_requests: u8,
    #[serde(default = "default_max_payload_bytes")]
    pub max_payload_bytes: usize,
    #[serde(default = "default_max_context_tokens")]
    pub max_context_tokens: u32,
    #[serde(default)]
    pub compression_enabled: bool,
    #[serde(default)]
    pub strip_credentials: bool,
    #[serde(default)]
    pub api_proxy_enabled: bool,
    #[serde(default = "default_api_proxy_port")]
    pub api_proxy_port: u16,
    #[serde(default)]
    pub api_proxy_key: Option<String>,
    #[serde(default = "default_inference_engine")]
    pub inference_engine: String,
    #[serde(default = "default_inference_port")]
    pub inference_port: u16,
    #[serde(default)]
    pub proxy_temperature: Option<f32>,
    #[serde(default)]
    pub proxy_repeat_penalty: Option<f32>,
    #[serde(default)]
    pub proxy_num_ctx: Option<u32>,
    #[serde(default)]
    pub proxy_system_prompt: Option<String>,
    #[serde(default)]
    pub proxy_replace_system_prompt: bool,
    #[serde(default)]
    pub proxy_strip_tools: bool,
    #[serde(default)]
    pub proxy_top_p: Option<f32>,
    #[serde(default)]
    pub proxy_top_k: Option<u32>,
    #[serde(default)]
    pub proxy_min_p: Option<f32>,
    #[serde(default)]
    pub proxy_num_predict: Option<u32>,
    #[serde(default)]
    pub proxy_seed: Option<i64>,
    #[serde(default)]
    pub proxy_think_mode: Option<String>,
    #[serde(default)]
    pub proxy_json_mode: bool,
    #[serde(default)]
    pub proxy_keep_alive: Option<String>,
    #[serde(default)]
    pub proxy_stop_sequences: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            cloudflare_token: None,
            cloudflare_tunnel_url: None,
            gemini_api_key: None,
            groq_api_key: None,
            host_port: default_host_port(),
            auto_start_hosting: false,
            default_model: None,
            max_concurrent_requests: default_max_concurrent_requests(),
            max_payload_bytes: default_max_payload_bytes(),
            max_context_tokens: default_max_context_tokens(),
            compression_enabled: false,
            strip_credentials: false,
            api_proxy_enabled: false,
            api_proxy_port: default_api_proxy_port(),
            api_proxy_key: None,
            inference_engine: default_inference_engine(),
            inference_port: default_inference_port(),
            proxy_temperature: None,
            proxy_repeat_penalty: Some(1.15),
            proxy_num_ctx: Some(16384),
            proxy_system_prompt: None,
            proxy_replace_system_prompt: false,
            proxy_strip_tools: false,
            proxy_top_p: None,
            proxy_top_k: None,
            proxy_min_p: None,
            proxy_num_predict: None,
            proxy_seed: None,
            proxy_think_mode: None,
            proxy_json_mode: false,
            proxy_keep_alive: Some("30m".to_string()),
            proxy_stop_sequences: None,
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    settings: AppSettings,
}

impl SettingsStore {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, SettingsError> {
        let path = path.as_ref().to_path_buf();
        let settings = if path.exists() {
            let data = fs::read_to_string(&path)?;
            serde_json::from_str(&data)?
        } else {
            let default_settings = AppSettings::default();
            let data = serde_json::to_string_pretty(&default_settings)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, data)?;
            default_settings
        };

        Ok(Self { path, settings })
    }

    pub fn get(&self) -> AppSettings {
        self.settings.clone()
    }

    pub fn save(&mut self, new_settings: AppSettings) -> Result<(), SettingsError> {
        self.settings = new_settings;
        let data = serde_json::to_string_pretty(&self.settings)?;
        fs::write(&self.path, data)?;
        Ok(())
    }
}
