use chrono::Utc;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvTarget {
    Claude,
    Codex,
    Cursor,
    Opencode,
}

impl EnvTarget {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "codex" | "codex-cli" => Ok(Self::Codex),
            "cursor" => Ok(Self::Cursor),
            "opencode" => Ok(Self::Opencode),
            other => Err(format!(
                "Unsupported env target '{}'. Supported: claude, codex, cursor, opencode",
                other
            )),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Opencode => "opencode",
        }
    }

    pub fn config_path(self, home_dir: &Path) -> PathBuf {
        match self {
            Self::Claude => home_dir.join(".claude.json"),
            Self::Codex => home_dir.join(".codex").join("config.toml"),
            Self::Cursor => home_dir.join(".cursor").join("vant.env.json"),
            Self::Opencode => home_dir
                .join(".config")
                .join("opencode")
                .join("opencode.json"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

impl ShellKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bash" => Ok(Self::Bash),
            "zsh" => Ok(Self::Zsh),
            "fish" => Ok(Self::Fish),
            "powershell" | "pwsh" | "ps" => Ok(Self::Powershell),
            other => Err(format!(
                "Unsupported shell '{}'. Use bash, zsh, fish, or powershell",
                other
            )),
        }
    }
}

pub fn render_shell_exports(
    target: EnvTarget,
    port: u16,
    api_key: &str,
    shell: ShellKind,
) -> String {
    let base = format!("http://127.0.0.1:{}", port);
    let pairs: Vec<(&str, String)> = match target {
        EnvTarget::Claude => vec![
            ("ANTHROPIC_BASE_URL", base),
            ("ANTHROPIC_AUTH_TOKEN", api_key.to_string()),
            ("ANTHROPIC_API_KEY", String::new()),
        ],
        EnvTarget::Codex | EnvTarget::Cursor | EnvTarget::Opencode => vec![
            ("OPENAI_BASE_URL", format!("{}/v1", base)),
            ("OPENAI_API_KEY", api_key.to_string()),
            ("OLLAMA_HOST", base),
        ],
    };

    pairs
        .into_iter()
        .map(|(k, v)| match shell {
            ShellKind::Bash | ShellKind::Zsh => format!("export {}=\"{}\"", k, v),
            ShellKind::Fish => format!("set -gx {} \"{}\"", k, v),
            ShellKind::Powershell => format!("$env:{} = \"{}\"", k, v),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Computes the new config file contents without writing to disk (`--dry-run`).
pub fn preview_config_contents(
    target: EnvTarget,
    home_dir: &Path,
    port: u16,
    api_key: &str,
    model: &str,
) -> Result<(PathBuf, String), String> {
    let path = target.config_path(home_dir);
    let endpoint = format!("http://127.0.0.1:{}", port);

    let next_content = match target {
        EnvTarget::Claude => {
            let mut val: serde_json::Value = if path.exists() {
                let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
                serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}))
            } else {
                serde_json::json!({})
            };
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "hasCompletedOnboarding".to_string(),
                    serde_json::json!(true),
                );
                obj.insert("vantBaseUrl".to_string(), serde_json::json!(endpoint));
            }
            serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?
        }
        EnvTarget::Codex => {
            let existing = if path.exists() {
                std::fs::read_to_string(&path).unwrap_or_default()
            } else {
                String::new()
            };
            let mut preserved = Vec::new();
            let mut in_section = false;
            let mut in_vant = false;
            for line in existing.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
                    in_section = true;
                    in_vant = trimmed == "[model_providers.vant]";
                    if in_vant {
                        continue;
                    }
                } else if trimmed.starts_with("[[") {
                    in_section = true;
                    in_vant = false;
                }
                if in_vant {
                    continue;
                }
                if !in_section
                    && (trimmed.starts_with("model_provider")
                        || trimmed.starts_with("model ")
                        || trimmed.starts_with("model="))
                {
                    continue;
                }
                preserved.push(line);
            }
            let remainder = preserved.join("\n").trim_start_matches('\n').to_string();
            let header = format!(
                "model_provider = \"vant\"\nmodel = \"{}\"\n\n[model_providers.vant]\nname = \"Vant Local\"\nbase_url = \"{}/v1\"\nwire_api = \"responses\"\nenv_key = \"VANT_LOCAL_API_KEY\"\n",
                model, endpoint
            );
            if remainder.is_empty() {
                header
            } else {
                format!("{}\n{}", header, remainder)
            }
        }
        EnvTarget::Cursor => serde_json::to_string_pretty(&serde_json::json!({
            "openai_base_url": format!("{}/v1", endpoint),
            "openai_api_key": api_key,
            "model": model
        }))
        .map_err(|e| e.to_string())?,
        EnvTarget::Opencode => {
            let mut val: serde_json::Value = if path.exists() {
                let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
                serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}))
            } else {
                serde_json::json!({})
            };
            if let Some(obj) = val.as_object_mut() {
                let providers = obj
                    .entry("provider")
                    .or_insert_with(|| serde_json::json!({}));
                if let Some(p_obj) = providers.as_object_mut() {
                    p_obj.insert(
                        "vant".to_string(),
                        serde_json::json!({
                            "npm": "@ai-sdk/openai-compatible",
                            "name": "Vant",
                            "options": {
                                "baseURL": format!("{}/v1", endpoint),
                                "apiKey": api_key
                            },
                            "models": { model: { "name": model } }
                        }),
                    );
                }
                obj.insert(
                    "model".to_string(),
                    serde_json::json!(format!("vant/{}", model)),
                );
            }
            serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?
        }
    };

    Ok((path, next_content))
}

pub fn apply_config(
    target: EnvTarget,
    home_dir: &Path,
    config_dir: &Path,
    port: u16,
    api_key: &str,
    model: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let (target_path, next_content) =
        preview_config_contents(target, home_dir, port, api_key, model)?;

    let backups_dir = config_dir.join("backups");
    std::fs::create_dir_all(&backups_dir).map_err(|e| format!("create backups dir: {}", e))?;
    let stamp = Utc::now().format("%Y%m%dT%H%M%S%f");
    let backup_path = if target_path.exists() {
        let bak = backups_dir.join(format!("{}.{}.bak", target.id(), stamp));
        std::fs::copy(&target_path, &bak).map_err(|e| format!("backup failed: {}", e))?;
        bak
    } else {
        let marker = backups_dir.join(format!("{}.{}.created", target.id(), stamp));
        std::fs::write(&marker, b"vant-created-marker")
            .map_err(|e| format!("marker write failed: {}", e))?;
        marker
    };

    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {}", e))?;
    }
    std::fs::write(&target_path, next_content).map_err(|e| format!("write config: {}", e))?;

    Ok((target_path, backup_path))
}

pub fn restore_config(
    target: EnvTarget,
    home_dir: &Path,
    config_dir: &Path,
) -> Result<PathBuf, String> {
    let target_path = target.config_path(home_dir);
    let backups_dir = config_dir.join("backups");
    if !backups_dir.exists() {
        return Err(format!(
            "No backups directory found at {}",
            backups_dir.display()
        ));
    }

    let prefix = format!("{}.", target.id());
    let mut matches: Vec<PathBuf> = std::fs::read_dir(&backups_dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with(&prefix) && (n.ends_with(".bak") || n.ends_with(".created"))
            })
        })
        .collect();
    matches.sort();

    let latest = matches
        .pop()
        .ok_or_else(|| format!("No backup found for '{}'", target.id()))?;

    if latest.extension().and_then(|e| e.to_str()) == Some("bak") {
        std::fs::copy(&latest, &target_path).map_err(|e| format!("restore failed: {}", e))?;
    } else if target_path.exists() {
        std::fs::remove_file(&target_path).map_err(|e| format!("remove created file: {}", e))?;
    }
    let _ = std::fs::remove_file(&latest);
    Ok(target_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_dry_run_apply_and_restore_preserves_exact_original_file() {
        let root = std::env::temp_dir().join(format!("vant-env-test-{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        let cfg = root.join("config");
        std::fs::create_dir_all(home.join(".codex")).unwrap();

        let original = "[tui]\nscreen_reader_detection_done = true\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n";
        let codex_path = home.join(".codex").join("config.toml");
        std::fs::write(&codex_path, original).unwrap();

        // 1. --dry-run does not touch disk
        let (preview_path, preview_body) = preview_config_contents(
            EnvTarget::Codex,
            &home,
            11434,
            "vant_sk_test",
            "qwen2.5-coder:32b",
        )
        .unwrap();
        assert_eq!(preview_path, codex_path);
        assert!(preview_body.contains("[model_providers.vant]"));
        assert_eq!(std::fs::read_to_string(&codex_path).unwrap(), original);

        // 2. --apply saves backup and injects config
        let (_written, backup) = apply_config(
            EnvTarget::Codex,
            &home,
            &cfg,
            11434,
            "vant_sk_test",
            "qwen2.5-coder:32b",
        )
        .unwrap();
        assert!(backup.exists());
        let modified = std::fs::read_to_string(&codex_path).unwrap();
        assert!(modified.contains("model_provider = \"vant\""));
        assert!(modified.contains("[tui]"));

        // 3. restore reverts exact original file
        restore_config(EnvTarget::Codex, &home, &cfg).unwrap();
        assert_eq!(std::fs::read_to_string(&codex_path).unwrap(), original);

        let _ = std::fs::remove_dir_all(&root);
    }
}
