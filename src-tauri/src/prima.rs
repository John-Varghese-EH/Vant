use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimaEnvironment {
    pub os: String,
    pub native_supported: bool,
    pub llama_server_path: Option<String>,
    pub llama_cli_path: Option<String>,
    pub has_cuda: bool,
    pub has_docker: bool,
    pub has_build_tools: bool,
    pub head_running: bool,
    pub server_healthy: bool,
    pub loaded_models: Vec<String>,
    pub local_ip: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimaClusterNode {
    pub name: String,
    pub ip: String,
    pub vram_gb: f32,
    pub gpu_layers: Option<u32>,
    pub is_master: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimaClusterConfig {
    pub model_path: String,
    pub ctx_size: u32,
    pub port: u16,
    pub prefetch: bool,
    pub keep_out_in_cuda: bool,
    pub cont_batching: bool,
    pub parallel_slots: u8,
    pub layer_window: Option<String>,
    pub data_port: u16,
    pub signal_port: u16,
    pub nodes: Vec<PrimaClusterNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimaNodeCommand {
    pub rank: usize,
    pub name: String,
    pub ip: String,
    pub next_ip: String,
    pub role: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimaClusterPlan {
    pub world_size: usize,
    pub master_ip: String,
    pub api_endpoint: String,
    pub commands: Vec<PrimaNodeCommand>,
    pub install_script: String,
}

pub struct PrimaManager {
    child: Option<Child>,
    logs: Arc<Mutex<VecDeque<String>>>,
    active_port: u16,
}

impl Default for PrimaManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PrimaManager {
    pub fn new() -> Self {
        Self {
            child: None,
            logs: Arc::new(Mutex::new(VecDeque::with_capacity(200))),
            active_port: 8080,
        }
    }

    pub fn is_running(&mut self) -> bool {
        if let Some(ref mut c) = self.child {
            match c.try_wait() {
                Ok(Some(_)) => {
                    self.child = None;
                    false
                }
                Ok(None) => true,
                Err(_) => false,
            }
        } else {
            false
        }
    }

    pub async fn get_logs(&self) -> Vec<String> {
        self.logs.lock().await.iter().cloned().collect()
    }

    pub async fn start_head(&mut self, config: &PrimaClusterConfig) -> Result<(), String> {
        if self.is_running() {
            return Err("prima.cpp Rank 0 server is already running.".to_string());
        }

        let bin = find_prima_binary("llama-server")
            .ok_or_else(|| "llama-server binary from prima.cpp not found in PATH or ~/.vant/prima.cpp".to_string())?;

        let master_ip = config
            .nodes
            .first()
            .map(|n| n.ip.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(detect_local_ip);

        let world = config.nodes.len().max(1);
        let next_ip = if world > 1 {
            config.nodes.get(1).map(|n| n.ip.clone()).unwrap_or_else(|| master_ip.clone())
        } else {
            master_ip.clone()
        };

        let mut args: Vec<String> = vec![
            "-m".into(),
            config.model_path.clone(),
            "-c".into(),
            config.ctx_size.to_string(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            config.port.to_string(),
        ];

        if world > 1 {
            args.extend([
                "--world".into(),
                world.to_string(),
                "--rank".into(),
                "0".into(),
                "--master".into(),
                master_ip.clone(),
                "--next".into(),
                next_ip,
                "--data-port".into(),
                config.data_port.to_string(),
                "--signal-port".into(),
                config.signal_port.to_string(),
            ]);
        }

        if config.prefetch {
            args.push("--prefetch".into());
        }
        if config.keep_out_in_cuda {
            args.push("--keep-out-in-cuda".into());
        }
        if config.cont_batching {
            args.push("--cont-batching".into());
            args.extend(["-np".into(), config.parallel_slots.max(1).to_string()]);
        }
        if let Some(ref lw) = config.layer_window {
            let trimmed = lw.trim();
            if !trimmed.is_empty() {
                args.extend(["-lw".into(), trimmed.to_string()]);
            }
        }
        if let Some(first) = config.nodes.first() {
            if let Some(ngl) = first.gpu_layers {
                args.extend(["-ngl".into(), ngl.to_string()]);
            } else if first.vram_gb > 0.0 && world > 1 {
                args.extend(["--gpu-mem".into(), format!("{:.0}", first.vram_gb)]);
            }
        }

        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start prima.cpp llama-server ({}): {}", bin, e))?;

        let logs_clone = self.logs.clone();
        logs_clone.lock().await.clear();
        logs_clone
            .lock()
            .await
            .push_back(format!("[vant] Spawned {} {}", bin, args.join(" ")));

        if let Some(stdout) = child.stdout.take() {
            let logs = logs_clone.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut guard = logs.lock().await;
                    if guard.len() >= 200 {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            });
        }

        if let Some(stderr) = child.stderr.take() {
            let logs = logs_clone;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut guard = logs.lock().await;
                    if guard.len() >= 200 {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            });
        }

        self.active_port = config.port;
        self.child = Some(child);
        Ok(())
    }

    pub async fn stop_head(&mut self) -> Result<(), String> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            self.logs
                .lock()
                .await
                .push_back("[vant] Stopped prima.cpp Rank 0 server.".to_string());
        }
        Ok(())
    }
}

fn candidate_prima_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        dirs.push(h.join(".vant").join("prima.cpp"));
        dirs.push(h.join(".vant").join("prima.cpp").join("build").join("bin"));
        dirs.push(h.join("prima.cpp"));
        dirs.push(h.join("prima.cpp").join("build").join("bin"));
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

pub fn find_prima_binary(name: &str) -> Option<String> {
    // Check explicit Vant prima dirs first so prima.cpp binaries take precedence over generic llama.cpp
    for dir in candidate_prima_dirs() {
        let p = dir.join(name);
        if p.exists() && p.is_file() {
            return Some(p.to_string_lossy().to_string());
        }
    }
    // Check PATH
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join(name);
            if p.exists() && p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
    }
    None
}

pub fn detect_local_ip() -> String {
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

pub async fn detect_environment(port: u16, head_running: bool) -> PrimaEnvironment {
    let os = std::env::consts::OS.to_string();
    let native_supported = matches!(os.as_str(), "linux" | "macos");

    let llama_server_path = find_prima_binary("llama-server");
    let llama_cli_path = find_prima_binary("llama-cli");

    let has_cuda = Command::new("nvidia-smi")
        .arg("--version")
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);

    let has_docker = Command::new("docker")
        .arg("--version")
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);

    let has_build_tools = Command::new("cmake")
        .arg("--version")
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(1200))
        .build()
        .unwrap_or_default();

    let health_url = format!("http://127.0.0.1:{}/health", port);
    let models_url = format!("http://127.0.0.1:{}/v1/models", port);

    let mut server_healthy = false;
    let mut loaded_models = Vec::new();

    if let Ok(res) = client.get(&models_url).send().await {
        if res.status().is_success() {
            server_healthy = true;
            if let Ok(json) = res.json::<serde_json::Value>().await {
                if let Some(arr) = json.get("data").and_then(|d| d.as_array()) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                            loaded_models.push(id.to_string());
                        }
                    }
                }
            }
        }
    }
    if !server_healthy {
        if let Ok(res) = client.get(&health_url).send().await {
            if res.status().is_success() {
                server_healthy = true;
            }
        }
    }

    PrimaEnvironment {
        os,
        native_supported,
        llama_server_path,
        llama_cli_path,
        has_cuda,
        has_docker,
        has_build_tools,
        head_running,
        server_healthy,
        loaded_models,
        local_ip: detect_local_ip(),
    }
}

pub fn generate_cluster_plan(config: &PrimaClusterConfig) -> PrimaClusterPlan {
    let nodes = if config.nodes.is_empty() {
        vec![PrimaClusterNode {
            name: "Local Host (Master)".to_string(),
            ip: detect_local_ip(),
            vram_gb: 8.0,
            gpu_layers: None,
            is_master: true,
        }]
    } else {
        config.nodes.clone()
    };

    let world = nodes.len();
    let master_ip = nodes[0].ip.clone();
    let mut commands = Vec::with_capacity(world);

    for (rank, node) in nodes.iter().enumerate() {
        let next_idx = (rank + 1) % world;
        let next_ip = nodes[next_idx].ip.clone();
        let is_master = rank == 0;

        let mut parts = Vec::new();
        if is_master {
            parts.push("./llama-server".to_string());
            parts.push(format!("-m {}", config.model_path));
            parts.push(format!("-c {}", config.ctx_size));
            parts.push("--host 127.0.0.1".to_string());
            parts.push(format!("--port {}", config.port));
            if config.cont_batching {
                parts.push(format!("-np {} --cont-batching", config.parallel_slots.max(1)));
            }
            if let Some(ref lw) = config.layer_window {
                if !lw.trim().is_empty() {
                    parts.push(format!("-lw \"{}\"", lw.trim()));
                }
            }
        } else {
            parts.push("./llama-cli".to_string());
            parts.push(format!("-m {}", config.model_path));
        }

        if world > 1 {
            parts.push(format!("--world {}", world));
            parts.push(format!("--rank {}", rank));
            parts.push(format!("--master {}", master_ip));
            parts.push(format!("--next {}", next_ip));
            if config.data_port != 9000 {
                parts.push(format!("--data-port {}", config.data_port));
            }
            if config.signal_port != 10000 {
                parts.push(format!("--signal-port {}", config.signal_port));
            }
        }

        if config.prefetch {
            parts.push("--prefetch".to_string());
        }
        if is_master && config.keep_out_in_cuda {
            parts.push("--keep-out-in-cuda".to_string());
        }
        if let Some(ngl) = node.gpu_layers {
            parts.push(format!("-ngl {}", ngl));
        } else if node.vram_gb > 0.0 {
            parts.push(format!("--gpu-mem {:.0}", node.vram_gb));
        }

        commands.push(PrimaNodeCommand {
            rank,
            name: node.name.clone(),
            ip: node.ip.clone(),
            next_ip,
            role: if is_master { "Rank 0 (Head API)".into() } else { format!("Rank {} (Worker)", rank) },
            command: parts.join(" "),
        });
    }

    let install_script = match std::env::consts::OS {
        "macos" => [
            "# Install dependencies via Homebrew",
            "brew install gcc make cmake fio git wget highs zeromq curl",
            "git clone https://github.com/OpenCPIL/prima.cpp ~/.vant/prima.cpp",
            "cd ~/.vant/prima.cpp && make USE_HIGHS=1 -j$(sysctl -n hw.ncpu)",
        ]
        .join("\n"),
        _ => [
            "# Install dependencies (Ubuntu/Debian) & build prima.cpp",
            "sudo apt update -y && sudo apt install -y gcc g++ make cmake fio git wget libzmq3-dev curl",
            "git clone https://github.com/ERGO-Code/HiGHS.git /tmp/HiGHS && cmake -S /tmp/HiGHS -B /tmp/HiGHS/build && cmake --build /tmp/HiGHS/build -j$(nproc) && sudo cmake --install /tmp/HiGHS/build && sudo ldconfig",
            "git clone https://github.com/OpenCPIL/prima.cpp ~/.vant/prima.cpp",
            "cd ~/.vant/prima.cpp && make USE_HIGHS=1 GGML_CUDA=1 -j$(nproc)",
        ]
        .join("\n"),
    };

    PrimaClusterPlan {
        world_size: world,
        master_ip,
        api_endpoint: format!("http://127.0.0.1:{}/v1", config.port),
        commands,
        install_script,
    }
}
