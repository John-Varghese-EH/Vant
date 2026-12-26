use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PoolError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Peer '{0}' not found in pool '{1}'")]
    PeerNotFound(String, String),
    #[error("Invalid pool name '{0}'")]
    InvalidPoolName(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerState {
    Online,
    Degraded,
    Offline,
    Draining,
}

impl std::fmt::Display for PeerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Online => write!(f, "online"),
            Self::Degraded => write!(f, "degraded"),
            Self::Offline => write!(f, "offline"),
            Self::Draining => write!(f, "draining"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTelemetry {
    pub loaded_models: Vec<String>,
    pub available_models: Vec<String>,
    pub active_requests: u32,
    pub max_concurrent: u32,
    pub vram_free_mb: Option<u64>,
    pub rtt_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolPeerConfig {
    pub endpoint_id: String,
    #[serde(default)]
    pub alias: Option<String>,
    pub invite_ticket: String,
    #[serde(default)]
    pub relay_urls: Vec<String>,
    #[serde(default)]
    pub direct_addrs: Vec<String>,
    pub token: String,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent: u32,
    #[serde(default)]
    pub renewable: bool,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default = "default_peer_state")]
    pub state: PeerState,
}

fn default_max_concurrent() -> u32 {
    4
}

fn default_weight() -> u32 {
    100
}

fn default_peer_state() -> PeerState {
    PeerState::Online
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerPool {
    pub name: String,
    pub peers: Vec<PoolPeerConfig>,
}

impl PeerPool {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            peers: Vec::new(),
        }
    }

    pub fn pool_file_path(data_dir: &Path, pool_name: &str) -> Result<PathBuf, PoolError> {
        let valid = !pool_name.is_empty()
            && pool_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(PoolError::InvalidPoolName(pool_name.to_string()));
        }
        Ok(data_dir.join("pools").join(format!("{}.json", pool_name)))
    }

    pub fn load_or_create(data_dir: &Path, pool_name: &str) -> Result<Self, PoolError> {
        let path = Self::pool_file_path(data_dir, pool_name)?;
        if !path.exists() {
            return Ok(Self::new(pool_name));
        }
        let raw = std::fs::read_to_string(&path)?;
        let pool: Self = serde_json::from_str(&raw)?;
        Ok(pool)
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), PoolError> {
        let path = Self::pool_file_path(data_dir, &self.name)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, json)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn add_or_update(&mut self, peer: PoolPeerConfig) {
        if let Some(existing) = self
            .peers
            .iter_mut()
            .find(|p| p.endpoint_id == peer.endpoint_id)
        {
            *existing = peer;
        } else {
            self.peers.push(peer);
        }
    }

    pub fn remove(&mut self, endpoint_id_or_alias: &str) -> Result<PoolPeerConfig, PoolError> {
        if let Some(pos) = self.peers.iter().position(|p| {
            p.endpoint_id == endpoint_id_or_alias
                || p.alias.as_deref() == Some(endpoint_id_or_alias)
        }) {
            Ok(self.peers.remove(pos))
        } else {
            Err(PoolError::PeerNotFound(
                endpoint_id_or_alias.to_string(),
                self.name.clone(),
            ))
        }
    }

    pub fn set_state(
        &mut self,
        endpoint_id_or_alias: &str,
        state: PeerState,
    ) -> Result<(), PoolError> {
        if let Some(peer) = self.peers.iter_mut().find(|p| {
            p.endpoint_id == endpoint_id_or_alias
                || p.alias.as_deref() == Some(endpoint_id_or_alias)
        }) {
            peer.state = state;
            Ok(())
        } else {
            Err(PoolError::PeerNotFound(
                endpoint_id_or_alias.to_string(),
                self.name.clone(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_pool_persistence_and_state_updates() {
        let dir = std::env::temp_dir().join(format!("vant-pool-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut pool = PeerPool::load_or_create(&dir, "default").unwrap();
        assert!(pool.peers.is_empty());

        pool.add_or_update(PoolPeerConfig {
            endpoint_id: "node-abc".to_string(),
            alias: Some("rtx-rig".to_string()),
            invite_ticket: "vant://ticket".to_string(),
            relay_urls: vec![],
            direct_addrs: vec![],
            token: "tok".to_string(),
            allowed_models: vec!["qwen3.8-27b".to_string()],
            max_concurrent: 4,
            renewable: true,
            weight: 100,
            state: PeerState::Online,
        });
        pool.save(&dir).unwrap();

        let mut reloaded = PeerPool::load_or_create(&dir, "default").unwrap();
        assert_eq!(reloaded.peers.len(), 1);
        reloaded.set_state("rtx-rig", PeerState::Draining).unwrap();
        assert_eq!(reloaded.peers[0].state, PeerState::Draining);

        let removed = reloaded.remove("rtx-rig").unwrap();
        assert_eq!(removed.endpoint_id, "node-abc");
        assert!(reloaded.peers.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
