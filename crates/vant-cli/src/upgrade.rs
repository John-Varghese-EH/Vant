use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use vant_core::SystemPolicy;

const GITHUB_RELEASES_API: &str = "https://api.github.com/repos/John-Varghese-EH/Vant/releases";

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

pub fn current_target_triple() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else {
        "unknown"
    }
}

pub fn check_upgrade_policy(
    policy: &SystemPolicy,
    requested_version: Option<&str>,
) -> Result<(), String> {
    if policy.disable_self_update {
        return Err(
            "Self-update is disabled by enterprise MDM policy (disable_self_update = true)"
                .to_string(),
        );
    }
    if let Some(pinned) = &policy.pinned_version {
        if let Some(req) = requested_version {
            if req.trim_start_matches('v') != pinned.trim_start_matches('v') {
                return Err(format!(
                    "Requested version '{}' violates MDM pinned_version '{}'",
                    req, pinned
                ));
            }
        }
    }
    Ok(())
}

pub fn parse_sha256_manifest(manifest: &str, asset_name: &str) -> Option<String> {
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let digest = parts.next()?;
        let file = parts.next()?.trim_start_matches('*');
        if file == asset_name && digest.len() == 64 {
            return Some(digest.to_lowercase());
        }
    }
    None
}

pub fn verify_archive_sha256(
    archive_bytes: &[u8],
    manifest: &str,
    asset_name: &str,
) -> Result<String, String> {
    let expected = parse_sha256_manifest(manifest, asset_name).ok_or_else(|| {
        format!(
            "SHA256SUMS.txt does not contain an entry for '{}'",
            asset_name
        )
    })?;
    let actual = hex::encode(Sha256::digest(archive_bytes));
    if actual != expected {
        return Err(format!(
            "SHA-256 verification failed for '{}': expected {}, got {}",
            asset_name, expected, actual
        ));
    }
    Ok(actual)
}

pub fn atomic_swap_binary(new_bin: &Path, target_bin: &Path) -> Result<(), String> {
    let check = std::process::Command::new(new_bin)
        .arg("--version")
        .output()
        .map_err(|e| {
            format!(
                "Failed to execute staged binary {}: {}",
                new_bin.display(),
                e
            )
        })?;
    if !check.status.success() {
        return Err(format!(
            "Staged binary '{}' failed --version health check",
            new_bin.display()
        ));
    }

    let backup = target_bin.with_extension("bak");
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    if target_bin.exists() {
        std::fs::rename(target_bin, &backup)
            .map_err(|e| format!("Failed to back up {}: {}", target_bin.display(), e))?;
    }

    if let Err(e) = std::fs::rename(new_bin, target_bin) {
        if backup.exists() {
            let _ = std::fs::rename(&backup, target_bin);
        }
        return Err(format!("Failed to swap new binary into place: {}", e));
    }

    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    Ok(())
}

pub async fn run_upgrade(
    check_only: bool,
    requested_version: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let policy = SystemPolicy::load_default();
    let effective_target_version = requested_version
        .as_deref()
        .or(policy.pinned_version.as_deref())
        .map(|s| s.to_string());
    check_upgrade_policy(&policy, effective_target_version.as_deref())?;

    let target = current_target_triple();
    if target == "unknown" {
        return Err("Unsupported OS/architecture for automatic upgrade".into());
    }

    let url = match &effective_target_version {
        Some(tag) => format!("{}/tags/{}", GITHUB_RELEASES_API, tag),
        None => format!("{}/latest", GITHUB_RELEASES_API),
    };

    let client = reqwest::Client::builder()
        .user_agent("vant-cli-updater/2.0")
        .timeout(std::time::Duration::from_secs(30))
        .build()?;

    let release: GitHubRelease = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let current = format!("v{}", env!("CARGO_PKG_VERSION"));
    println!("Current version: {}", current);
    println!("Latest release:  {}", release.tag_name);

    if check_only {
        return Ok(());
    }

    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let archive_name = format!("vant-{}.{}", target, ext);
    let archive_asset = release
        .assets
        .iter()
        .find(|a| a.name == archive_name)
        .ok_or_else(|| {
            format!(
                "Release {} has no asset '{}'",
                release.tag_name, archive_name
            )
        })?;
    let sums_asset = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .ok_or_else(|| format!("Release {} is missing SHA256SUMS.txt", release.tag_name))?;

    let tmp_dir = std::env::temp_dir().join(format!("vant-upgrade-{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir)?;

    let sums_text = client
        .get(&sums_asset.browser_download_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let archive_bytes = client
        .get(&archive_asset.browser_download_url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    let digest = verify_archive_sha256(&archive_bytes, &sums_text, &archive_name)?;
    println!("Verified SHA-256 ({}): {}", archive_name, digest);

    let archive_path = tmp_dir.join(&archive_name);
    std::fs::write(&archive_path, &archive_bytes)?;

    let extract_dir = tmp_dir.join("extracted");
    std::fs::create_dir_all(&extract_dir)?;

    #[cfg(not(windows))]
    {
        let status = std::process::Command::new("tar")
            .args([
                "-xzf",
                &archive_path.to_string_lossy(),
                "-C",
                &extract_dir.to_string_lossy(),
            ])
            .status()?;
        if !status.success() {
            return Err("Failed to extract release archive".into());
        }
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                    archive_path.display(),
                    extract_dir.display()
                ),
            ])
            .status()?;
        if !status.success() {
            return Err("Failed to extract release archive".into());
        }
    }

    let current_exe = std::env::current_exe()?;
    let bin_name = if cfg!(windows) { "vant.exe" } else { "vant" };
    let staged_vant = extract_dir.join(bin_name);
    atomic_swap_binary(&staged_vant, &current_exe)?;

    let daemon_name = if cfg!(windows) { "vantd.exe" } else { "vantd" };
    let staged_vantd = extract_dir.join(daemon_name);
    if staged_vantd.exists() {
        if let Some(parent) = current_exe.parent() {
            let target_vantd = parent.join(daemon_name);
            let _ = atomic_swap_binary(&staged_vantd, &target_vantd);
        }
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
    println!("Successfully upgraded Vant to {}", release.tag_name);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_sha256_verification_rejects_tampered_archive() {
        let valid_bytes = b"vant-binary-payload-v2.0.1";
        let valid_digest = hex::encode(Sha256::digest(valid_bytes));
        let manifest = format!("{}  vant-x86_64-unknown-linux-gnu.tar.gz\n", valid_digest);

        let verified = verify_archive_sha256(
            valid_bytes,
            &manifest,
            "vant-x86_64-unknown-linux-gnu.tar.gz",
        )
        .unwrap();
        assert_eq!(verified, valid_digest);

        let tampered = b"tampered-payload";
        let err =
            verify_archive_sha256(tampered, &manifest, "vant-x86_64-unknown-linux-gnu.tar.gz")
                .unwrap_err();
        assert!(err.contains("SHA-256 verification failed"));
    }

    #[test]
    fn upgrade_respects_mdm_disable_self_update_policy() {
        let policy = SystemPolicy {
            disable_self_update: true,
            ..SystemPolicy::default()
        };
        let err = check_upgrade_policy(&policy, None).unwrap_err();
        assert!(err.contains("disable_self_update"));

        let pinned = SystemPolicy {
            disable_self_update: false,
            pinned_version: Some("v2.0.0".to_string()),
            ..SystemPolicy::default()
        };
        assert!(check_upgrade_policy(&pinned, Some("v2.0.0")).is_ok());
        assert!(check_upgrade_policy(&pinned, Some("v2.1.0")).is_err());
    }
}
