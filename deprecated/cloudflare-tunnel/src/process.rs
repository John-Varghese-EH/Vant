use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("cloudflared binary not found in PATH or standard install locations")]
    BinaryNotFound,
    #[error("Failed to spawn cloudflared: {0}")]
    SpawnFailed(String),
    #[error("Cloudflare tunnel failed before ready: {0}")]
    StartupFailed(String),
    #[error("Timed out waiting for trycloudflare.com URL")]
    StartupTimeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudflareMode {
    Quick,
    NamedToken(String),
    NamedConfig(PathBuf),
}

pub fn find_cloudflared_binary() -> Result<PathBuf, ProcessError> {
    let binary_name = if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    };

    let candidates = [
        PathBuf::from(binary_name),
        PathBuf::from("/usr/local/bin").join(binary_name),
        PathBuf::from("/usr/bin").join(binary_name),
        PathBuf::from("/bin").join(binary_name),
        PathBuf::from("/opt/homebrew/bin").join(binary_name),
    ];

    for candidate in &candidates {
        if let Ok(output) = std::process::Command::new(candidate).arg("version").output() {
            if output.status.success() {
                return Ok(candidate.clone());
            }
        }
    }

    Err(ProcessError::BinaryNotFound)
}

/// Locates `cloudflared` on PATH or downloads the official release binary into `data_dir`.
pub async fn ensure_cloudflared_in_dir(data_dir: &Path) -> Result<PathBuf, ProcessError> {
    if let Ok(existing) = find_cloudflared_binary() {
        return Ok(existing);
    }

    if !data_dir.exists() {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| ProcessError::SpawnFailed(format!("create data_dir: {}", e)))?;
    }

    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let binary_name = if os == "windows" { "cloudflared.exe" } else { "cloudflared" };
    let binary_path = data_dir.join(binary_name);
    if binary_path.exists() {
        return Ok(binary_path);
    }

    let download_url = match (os, arch) {
        ("windows", "x86_64") => "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-amd64.exe",
        ("windows", "x86") => "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-386.exe",
        ("linux", "x86_64") => "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64",
        ("linux", "aarch64") => "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-arm64",
        ("macos", "x86_64") => "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-darwin-amd64.tgz",
        ("macos", "aarch64") => "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-darwin-arm64.tgz",
        _ => return Err(ProcessError::SpawnFailed(format!("unsupported OS/arch: {}/{}", os, arch))),
    };

    let response = reqwest::get(download_url)
        .await
        .map_err(|e| ProcessError::SpawnFailed(format!("fetch cloudflared: {}", e)))?;
    if !response.status().is_success() {
        return Err(ProcessError::SpawnFailed(format!("HTTP {}", response.status())));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| ProcessError::SpawnFailed(format!("read body: {}", e)))?;

    if download_url.ends_with(".tgz") {
        #[cfg(unix)]
        {
            use flate2::read::GzDecoder;
            use std::io::Cursor;
            use tar::Archive;

            let tar = GzDecoder::new(Cursor::new(bytes));
            let mut archive = Archive::new(tar);
            for entry in archive
                .entries()
                .map_err(|e| ProcessError::SpawnFailed(format!("tar entries: {}", e)))?
            {
                let mut file =
                    entry.map_err(|e| ProcessError::SpawnFailed(format!("tar entry: {}", e)))?;
                let path = file
                    .path()
                    .map_err(|e| ProcessError::SpawnFailed(format!("tar path: {}", e)))?;
                if path.to_string_lossy().contains("cloudflared") {
                    let mut out = std::fs::File::create(&binary_path)
                        .map_err(|e| ProcessError::SpawnFailed(format!("create bin: {}", e)))?;
                    std::io::copy(&mut file, &mut out)
                        .map_err(|e| ProcessError::SpawnFailed(format!("write bin: {}", e)))?;
                    break;
                }
            }
        }
    } else {
        std::fs::write(&binary_path, &bytes)
            .map_err(|e| ProcessError::SpawnFailed(format!("write bin: {}", e)))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&binary_path)
            .map_err(|e| ProcessError::SpawnFailed(format!("metadata: {}", e)))?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&binary_path, perms)
            .map_err(|e| ProcessError::SpawnFailed(format!("chmod: {}", e)))?;
    }

    Ok(binary_path)
}

pub fn parse_trycloudflare_url(line: &str) -> Option<String> {
    if !line.contains(".trycloudflare.com") {
        return None;
    }
    for raw_word in line.split_whitespace() {
        let word = raw_word.trim_matches(|c| {
            c == '|' || c == ' ' || c == '\t' || c == ',' || c == '"' || c == '\''
        });
        if word.starts_with("https://") && word.contains(".trycloudflare.com") {
            return Some(word.to_string());
        }
    }
    None
}

pub struct CloudflareTunnelProcess {
    child: Child,
    pub public_url: Option<String>,
}

impl CloudflareTunnelProcess {
    pub async fn spawn(
        local_port: u16,
        mode: CloudflareMode,
        startup_timeout: Duration,
    ) -> Result<Self, ProcessError> {
        let bin = find_cloudflared_binary()?;
        let mut cmd = Command::new(&bin);
        cmd.kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        match &mode {
            CloudflareMode::Quick => {
                cmd.arg("tunnel")
                    .arg("--no-autoupdate")
                    .arg("--url")
                    .arg(format!("http://127.0.0.1:{}", local_port));
            }
            CloudflareMode::NamedToken(token) => {
                cmd.arg("tunnel")
                    .arg("--no-autoupdate")
                    .arg("run")
                    .arg("--token")
                    .arg(token);
            }
            CloudflareMode::NamedConfig(config_path) => {
                cmd.arg("tunnel")
                    .arg("--no-autoupdate")
                    .arg("--config")
                    .arg(config_path)
                    .arg("run");
            }
        }

        #[cfg(target_os = "windows")]
        {
            cmd.creation_flags(0x08000000);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| ProcessError::SpawnFailed(e.to_string()))?;

        if !matches!(mode, CloudflareMode::Quick) {
            return Ok(Self {
                child,
                public_url: None,
            });
        }

        let (tx, mut rx) = mpsc::channel::<String>(128);
        if let Some(stdout) = child.stdout.take() {
            let tx_out = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx_out.send(line).await;
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let tx_err = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx_err.send(line).await;
                }
            });
        }
        drop(tx);

        let wait_fut = async {
            while let Some(line) = rx.recv().await {
                if let Some(url) = parse_trycloudflare_url(&line) {
                    return Ok(Some(url));
                }
                if line.contains("Tunnelstore request failed")
                    || line.contains("provisioning failed")
                    || line.contains("failed to request quick Tunnel")
                    || line.contains("context deadline exceeded")
                {
                    return Err(ProcessError::StartupFailed(line));
                }
            }
            Err(ProcessError::StartupFailed(
                "cloudflared exited before emitting a URL".to_string(),
            ))
        };

        let public_url = tokio::time::timeout(startup_timeout, wait_fut)
            .await
            .map_err(|_| ProcessError::StartupTimeout)??;

        Ok(Self { child, public_url })
    }

    pub async fn stop(&mut self) {
        let _ = self.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_trycloudflare_url_from_log_line() {
        let line = "2026-12-01T10:00:00Z INF |  https://amber-tiger-921.trycloudflare.com  |";
        assert_eq!(
            parse_trycloudflare_url(line).as_deref(),
            Some("https://amber-tiger-921.trycloudflare.com")
        );
        assert_eq!(parse_trycloudflare_url("INF Registered tunnel connection"), None);
    }
}
