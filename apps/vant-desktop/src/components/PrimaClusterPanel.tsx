import React, { useEffect, useState, useCallback } from 'react';
import { Icon } from './common/Icon';
import { Button } from './common/Button';
import { Badge } from './common/Badge';
import { StatusDot } from './common/StatusDot';
import { useToast } from './common/Toast';
import { useSettings } from '../hooks/useSettings';
import { useDiscovery } from '../hooks/useDiscovery';
import {
  primaDetectEnvironment,
  primaGenerateClusterPlan,
  primaStartHead,
  primaStopHead,
  primaGetLogs,
  PrimaEnvironment,
  PrimaClusterNode,
  PrimaClusterConfig,
  PrimaClusterPlan,
} from '../lib/tauri';

const MODEL_PRESETS = [
  { label: 'QwQ-32B (Q4_K_M)', path: 'download/qwq-32b-q4_k_m.gguf' },
  { label: 'Qwen2.5-72B (Q4_K_M)', path: 'download/qwen2.5-72b-instruct-q4_k_m.gguf' },
  { label: 'DeepSeek-R1-70B (Q4_K_M)', path: 'download/DeepSeek-R1-Distill-Llama-70B-Q4_K_M.gguf' },
  { label: 'Llama-3.3-70B (Q4_K_M)', path: 'download/Llama-3.3-70B-Instruct-Q4_K_M.gguf' },
];

export const PrimaClusterPanel: React.FC = () => {
  const toast = useToast();
  const { settings, save } = useSettings();
  const { peers, startSearching } = useDiscovery();

  const [env, setEnv] = useState<PrimaEnvironment | null>(null);
  const [plan, setPlan] = useState<PrimaClusterPlan | null>(null);
  const [logs, setLogs] = useState<string[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [showInstall, setShowInstall] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [isStarting, setIsStarting] = useState(false);
  const [customPort, setCustomPort] = useState<number>(8080);

  const [config, setConfig] = useState<PrimaClusterConfig>({
    model_path: 'download/qwq-32b-q4_k_m.gguf',
    ctx_size: 4096,
    port: 8080,
    prefetch: true,
    keep_out_in_cuda: false,
    cont_batching: true,
    parallel_slots: 4,
    layer_window: null,
    data_port: 9000,
    signal_port: 10000,
    nodes: [
      { name: 'Host Master (Rank 0)', ip: '192.168.1.2', vram_gb: 8, gpu_layers: null, is_master: true },
    ],
  });

  const refreshEnv = useCallback(async () => {
    try {
      const detected = await primaDetectEnvironment(config.port);
      if (!detected) return;
      setEnv(detected);
      setConfig(prev => {
        if (prev.nodes.length > 0 && prev.nodes[0].ip === '192.168.1.2' && detected.local_ip && detected.local_ip !== '127.0.0.1') {
          const updated = [...prev.nodes];
          updated[0] = { ...updated[0], ip: detected.local_ip };
          return { ...prev, nodes: updated };
        }
        return prev;
      });
    } catch (e) {
      console.error('primaDetectEnvironment failed:', e);
    }
  }, [config.port]);

  useEffect(() => {
    refreshEnv();
    startSearching();
    const timer = setInterval(refreshEnv, 6000);
    return () => clearInterval(timer);
  }, [refreshEnv, startSearching]);

  useEffect(() => {
    if (settings?.inference_port && settings.inference_engine === 'prima') {
      setCustomPort(settings.inference_port);
    }
  }, [settings]);

  useEffect(() => {
    primaGenerateClusterPlan(config)
      .then(setPlan)
      .catch(e => console.error('primaGenerateClusterPlan failed:', e));
  }, [config]);

  useEffect(() => {
    if (!showLogs && !env?.head_running) return;
    const poll = setInterval(async () => {
      try {
        const l = await primaGetLogs();
        setLogs(l);
      } catch {
        // ignore
      }
    }, 1500);
    return () => clearInterval(poll);
  }, [showLogs, env?.head_running]);

  const activeEngine = settings?.inference_engine || 'ollama';
  const activePort = settings?.inference_port || 11434;

  const handleSelectEngine = async (engine: 'ollama' | 'prima' | 'custom', port: number) => {
    if (!settings) return;
    try {
      await save({
        ...settings,
        inference_engine: engine,
        inference_port: port,
      });
      toast.success(
        engine === 'ollama'
          ? 'Host upstream switched to Ollama (:11434)'
          : `Host upstream switched to ${engine === 'prima' ? 'prima.cpp' : 'Custom OpenAI'} (:${port})`
      );
    } catch (e) {
      toast.error(`Failed to save upstream engine: ${e}`);
    }
  };

  const handleCopy = (key: string, text: string) => {
    navigator.clipboard.writeText(text);
    setCopiedKey(key);
    toast.success('Copied to clipboard');
    setTimeout(() => setCopiedKey(null), 1800);
  };

  const addWorkerNode = (name = 'LAN Worker', ip = '192.168.1.3', vram = 8) => {
    setConfig(prev => ({
      ...prev,
      nodes: [
        ...prev.nodes,
        { name, ip, vram_gb: vram, gpu_layers: null, is_master: false },
      ],
    }));
  };

  const importDiscoveredPeers = () => {
    if (!peers || peers.length === 0) {
      toast.info('No LAN peers discovered yet via mDNS.');
      return;
    }
    const existingIps = new Set(config.nodes.map(n => n.ip));
    const additions: PrimaClusterNode[] = [];
    for (const p of peers) {
      const ip = p.addresses?.[0];
      if (ip && !existingIps.has(ip)) {
        existingIps.add(ip);
        additions.push({
          name: p.device_name || 'LAN Node',
          ip,
          vram_gb: 0,
          gpu_layers: null,
          is_master: false,
        });
      }
    }
    if (additions.length === 0) {
      toast.info('All discovered LAN peers are already in the ring.');
      return;
    }
    setConfig(prev => ({ ...prev, nodes: [...prev.nodes, ...additions] }));
    toast.success(`Added ${additions.length} LAN peer(s) to the ring`);
  };

  const updateNode = (idx: number, patch: Partial<PrimaClusterNode>) => {
    setConfig(prev => {
      const next = [...prev.nodes];
      next[idx] = { ...next[idx], ...patch };
      return { ...prev, nodes: next };
    });
  };

  const removeNode = (idx: number) => {
    if (idx === 0) return;
    setConfig(prev => ({
      ...prev,
      nodes: prev.nodes.filter((_, i) => i !== idx),
    }));
  };

  const handleStartHead = async () => {
    setIsStarting(true);
    try {
      await primaStartHead(config);
      setShowLogs(true);
      await refreshEnv();
      toast.success(`prima.cpp Rank 0 server started on :${config.port} and linked to Vant tunnel`);
    } catch (e) {
      toast.error(String(e));
    } finally {
      setIsStarting(false);
    }
  };

  const handleStopHead = async () => {
    try {
      await primaStopHead();
      await refreshEnv();
      toast.info('Stopped prima.cpp Rank 0 server');
    } catch (e) {
      toast.error(String(e));
    }
  };

  return (
    <div className="flex flex-col gap-5 max-w-5xl mx-auto pb-10">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex items-center gap-2.5">
            <h2 className="text-[20px] font-semibold tracking-tight text-[var(--gc-text)]">
              Distributed Cluster (prima.cpp)
            </h2>
            <Badge variant={env?.server_healthy ? 'success' : 'neutral'}>
              <StatusDot status={env?.server_healthy ? 'active' : 'idle'} />
              <span>{env?.server_healthy ? `API Ready :${config.port}` : 'Standby'}</span>
            </Badge>
          </div>
          <p className="text-[13px] text-[var(--gc-text-muted)] mt-1 max-w-2xl">
            Pool VRAM and RAM across multiple LAN devices (Linux, macOS, Android Termux) to run 30B to 70B+ GGUF models, then expose Rank 0 over Vant's encrypted tunnel.
          </p>
        </div>

        <div className="flex items-center gap-2">
          <Button variant="ghost" size="sm" onClick={() => setShowInstall(!showInstall)}>
            <Icon name="download" size={14} />
            <span>{showInstall ? 'Hide Setup' : 'Install Guide'}</span>
          </Button>
          <Button variant="ghost" size="sm" onClick={refreshEnv}>
            <Icon name="refresh" size={14} />
            <span>Scan</span>
          </Button>
        </div>
      </div>

      {/* Host Upstream Engine Switcher */}
      <div className="card glass-panel p-4 flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="text-[13px] font-semibold text-[var(--gc-text)]">
              Active Host Tunnel Upstream
            </div>
            <div className="text-[12px] text-[var(--gc-text-muted)]">
              Controls which local inference engine receives requests from paired Vant client laptops and coding agents.
            </div>
          </div>
          <div className="text-[12px] font-mono text-accent">
            Routing to 127.0.0.1:{activePort}
          </div>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
          <button
            type="button"
            onClick={() => handleSelectEngine('ollama', 11434)}
            className={`text-left p-3 rounded-xl border transition-all cursor-pointer ${
              activeEngine === 'ollama'
                ? 'border-[var(--gc-accent)] bg-[var(--gc-accent-muted)]'
                : 'border-[var(--gc-border)] hover:border-[var(--gc-border-light)]'
            }`}
          >
            <div className="flex items-center justify-between">
              <span className="text-[13px] font-semibold text-[var(--gc-text)]">Ollama Engine</span>
              <span className="text-[11px] font-mono text-[var(--gc-text-muted)]">:11434</span>
            </div>
            <div className="text-[11.5px] text-[var(--gc-text-muted)] mt-1">
              Single-host local GGUF inference (default)
            </div>
          </button>

          <button
            type="button"
            onClick={() => handleSelectEngine('prima', config.port)}
            className={`text-left p-3 rounded-xl border transition-all cursor-pointer ${
              activeEngine === 'prima'
                ? 'border-[var(--gc-accent)] bg-[var(--gc-accent-muted)]'
                : 'border-[var(--gc-border)] hover:border-[var(--gc-border-light)]'
            }`}
          >
            <div className="flex items-center justify-between">
              <span className="text-[13px] font-semibold text-[var(--gc-text)]">prima.cpp Cluster</span>
              <span className="text-[11px] font-mono text-[var(--gc-text-muted)]">:{config.port}</span>
            </div>
            <div className="text-[11.5px] text-[var(--gc-text-muted)] mt-1">
              Multi-device LAN ring with /api/tags bridge
            </div>
          </button>

          <div
            className={`p-3 rounded-xl border transition-all ${
              activeEngine === 'custom'
                ? 'border-[var(--gc-accent)] bg-[var(--gc-accent-muted)]'
                : 'border-[var(--gc-border)]'
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-[13px] font-semibold text-[var(--gc-text)]">Custom OpenAI</span>
              <div className="flex items-center gap-1">
                <input
                  type="number"
                  value={customPort}
                  onChange={e => setCustomPort(Number(e.target.value) || 8080)}
                  className="input w-20 text-right font-mono text-[11.5px] py-0.5 px-1.5"
                />
                <Button
                  size="sm"
                  variant={activeEngine === 'custom' ? 'primary' : 'ghost'}
                  onClick={() => handleSelectEngine('custom', customPort)}
                >
                  Use
                </Button>
              </div>
            </div>
            <div className="text-[11.5px] text-[var(--gc-text-muted)] mt-1">
              llama-server, vLLM, or LM Studio port
            </div>
          </div>
        </div>
      </div>

      {/* Environment Detection Strip */}
      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
        <div className="card glass-panel p-3">
          <div className="text-[11px] uppercase tracking-wider text-[var(--gc-text-dim)] font-mono">Host OS</div>
          <div className="text-[13px] font-semibold text-[var(--gc-text)] mt-1 flex items-center gap-1.5">
            <span>{env?.os || '...'}</span>
            {env && !env.native_supported && (
              <Badge variant="warning">Docker/WSL</Badge>
            )}
          </div>
        </div>
        <div className="card glass-panel p-3">
          <div className="text-[11px] uppercase tracking-wider text-[var(--gc-text-dim)] font-mono">llama-server</div>
          <div className="text-[13px] font-semibold mt-1 text-[var(--gc-text)]">
            {env?.llama_server_path ? (
              <span className="text-emerald-400">Detected</span>
            ) : (
              <span className="text-amber-400">Not Installed</span>
            )}
          </div>
        </div>
        <div className="card glass-panel p-3">
          <div className="text-[11px] uppercase tracking-wider text-[var(--gc-text-dim)] font-mono">Acceleration</div>
          <div className="text-[13px] font-semibold mt-1 text-[var(--gc-text)]">
            {env?.has_cuda ? 'NVIDIA CUDA' : env?.os === 'macos' ? 'Apple / CPU' : 'CPU / RAM'}
          </div>
        </div>
        <div className="card glass-panel p-3">
          <div className="text-[11px] uppercase tracking-wider text-[var(--gc-text-dim)] font-mono">Loaded Models</div>
          <div className="text-[13px] font-mono font-medium mt-1 text-[var(--gc-text)] truncate">
            {env?.loaded_models && env.loaded_models.length > 0 ? env.loaded_models.join(', ') : 'None active'}
          </div>
        </div>
      </div>

      {/* Expandable Install Guide */}
      {showInstall && plan && (
        <div className="card glass-panel p-4 flex flex-col gap-3">
          <div className="flex items-center justify-between">
            <div>
              <div className="text-[13px] font-semibold text-[var(--gc-text)]">
                Build & Install prima.cpp into ~/.vant/prima.cpp
              </div>
              <div className="text-[12px] text-[var(--gc-text-muted)]">
                {env?.os === 'windows'
                  ? 'Windows hosts should run prima.cpp inside WSL2 (Ubuntu) or Docker Desktop with NVIDIA CUDA.'
                  : 'Run these commands on each participating Linux or macOS machine (USE_HIGHS=1 is required on Rank 0).'}
              </div>
            </div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => handleCopy('install', plan.install_script)}
            >
              <Icon name={copiedKey === 'install' ? 'check' : 'content_copy'} size={13} />
              <span>{copiedKey === 'install' ? 'Copied' : 'Copy Script'}</span>
            </Button>
          </div>
          <pre className="p-3 rounded-xl bg-[var(--gc-surface-sunken)] border border-[var(--gc-border)] text-[11.5px] font-mono text-[var(--gc-text-muted)] overflow-x-auto">
            {plan.install_script}
          </pre>
        </div>
      )}

      {/* Model & Runtime Configuration */}
      <div className="card glass-panel p-4 flex flex-col gap-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-[14px] font-semibold text-[var(--gc-text)]">1. Model & Inference Settings</h3>
          <div className="flex flex-wrap gap-1.5">
            {MODEL_PRESETS.map(p => (
              <button
                key={p.label}
                type="button"
                onClick={() => setConfig(prev => ({ ...prev, model_path: p.path }))}
                className="px-2.5 py-1 rounded-lg text-[11px] font-mono border border-[var(--gc-border)] hover:border-[var(--gc-accent)] text-[var(--gc-text-muted)] hover:text-[var(--gc-text)] transition-colors cursor-pointer"
              >
                {p.label}
              </button>
            ))}
          </div>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
          <div className="md:col-span-2 flex flex-col gap-1">
            <label className="text-[11.5px] text-[var(--gc-text-muted)]">GGUF Model Path (same path on each node)</label>
            <input
              type="text"
              className="input font-mono text-[12.5px]"
              value={config.model_path}
              onChange={e => setConfig(prev => ({ ...prev, model_path: e.target.value }))}
              placeholder="download/qwq-32b-q4_k_m.gguf"
            />
          </div>

          <div className="grid grid-cols-2 gap-2">
            <div className="flex flex-col gap-1">
              <label className="text-[11.5px] text-[var(--gc-text-muted)]">API Port</label>
              <input
                type="number"
                className="input font-mono text-[12.5px]"
                value={config.port}
                onChange={e => setConfig(prev => ({ ...prev, port: Number(e.target.value) || 8080 }))}
              />
            </div>
            <div className="flex flex-col gap-1">
              <label className="text-[11.5px] text-[var(--gc-text-muted)]">Context (-c)</label>
              <input
                type="number"
                className="input font-mono text-[12.5px]"
                value={config.ctx_size}
                onChange={e => setConfig(prev => ({ ...prev, ctx_size: Number(e.target.value) || 4096 }))}
              />
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-4 pt-1">
          <label className="flex items-center gap-2 text-[12.5px] text-[var(--gc-text)] cursor-pointer">
            <input
              type="checkbox"
              checked={config.prefetch}
              onChange={e => setConfig(prev => ({ ...prev, prefetch: e.target.checked }))}
            />
            <span>Pipelined Prefetch (--prefetch)</span>
          </label>
          <label className="flex items-center gap-2 text-[12.5px] text-[var(--gc-text)] cursor-pointer">
            <input
              type="checkbox"
              checked={config.cont_batching}
              onChange={e => setConfig(prev => ({ ...prev, cont_batching: e.target.checked }))}
            />
            <span>Continuous Batching (-np {config.parallel_slots})</span>
          </label>
          <label className="flex items-center gap-2 text-[12.5px] text-[var(--gc-text)] cursor-pointer">
            <input
              type="checkbox"
              checked={config.keep_out_in_cuda}
              onChange={e => setConfig(prev => ({ ...prev, keep_out_in_cuda: e.target.checked }))}
            />
            <span>Keep Output in CUDA</span>
          </label>
          <div className="flex items-center gap-2 ml-auto">
            <span className="text-[11.5px] text-[var(--gc-text-muted)]">Manual Split (-lw):</span>
            <input
              type="text"
              className="input font-mono text-[12px] w-32 py-1"
              placeholder="auto (Halda)"
              value={config.layer_window || ''}
              onChange={e => setConfig(prev => ({ ...prev, layer_window: e.target.value || null }))}
            />
          </div>
        </div>
      </div>

      {/* Ring Nodes Builder */}
      <div className="card glass-panel p-4 flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-[14px] font-semibold text-[var(--gc-text)]">
              2. LAN Ring Topology ({config.nodes.length} {config.nodes.length === 1 ? 'Device' : 'Devices'})
            </h3>
            <p className="text-[12px] text-[var(--gc-text-muted)]">
              Rank 0 exposes the OpenAI API for Vant. Worker nodes run llama-cli in a closed ring on ports {config.data_port}/{config.signal_port}.
            </p>
          </div>
          <div className="flex items-center gap-2">
            <Button variant="ghost" size="sm" onClick={importDiscoveredPeers}>
              <Icon name="sensors" size={14} />
              <span>Import LAN Peers ({peers.length})</span>
            </Button>
            <Button variant="secondary" size="sm" onClick={() => addWorkerNode()}>
              <Icon name="add" size={14} />
              <span>Add Worker</span>
            </Button>
          </div>
        </div>

        <div className="flex flex-col gap-2">
          {config.nodes.map((node, idx) => (
            <div
              key={idx}
              className="grid grid-cols-1 sm:grid-cols-12 gap-2 items-center p-2.5 rounded-xl bg-[var(--gc-surface-sunken)] border border-[var(--gc-border)]"
            >
              <div className="sm:col-span-2 flex items-center gap-2">
                <Badge variant={idx === 0 ? 'info' : 'neutral'}>
                  {idx === 0 ? 'Rank 0' : `Rank ${idx}`}
                </Badge>
              </div>
              <div className="sm:col-span-4">
                <input
                  type="text"
                  className="input text-[12.5px] py-1"
                  value={node.name}
                  onChange={e => updateNode(idx, { name: e.target.value })}
                  placeholder="Device Name"
                />
              </div>
              <div className="sm:col-span-3">
                <input
                  type="text"
                  className="input font-mono text-[12.5px] py-1"
                  value={node.ip}
                  onChange={e => updateNode(idx, { ip: e.target.value })}
                  placeholder="192.168.1.x"
                />
              </div>
              <div className="sm:col-span-2 flex items-center gap-1">
                <input
                  type="number"
                  className="input font-mono text-[12.5px] py-1"
                  value={node.vram_gb}
                  onChange={e => updateNode(idx, { vram_gb: Number(e.target.value) || 0 })}
                  placeholder="VRAM"
                />
                <span className="text-[11px] text-[var(--gc-text-muted)] shrink-0">GB</span>
              </div>
              <div className="sm:col-span-1 flex justify-end">
                {idx > 0 && (
                  <button
                    type="button"
                    onClick={() => removeNode(idx)}
                    className="p-1.5 rounded-lg text-[var(--gc-text-muted)] hover:text-red-400 hover:bg-red-500/10 cursor-pointer"
                    title="Remove worker"
                  >
                    <Icon name="delete" size={15} />
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      </div>

      {/* Generated Launch Commands & Rank 0 Controls */}
      {plan && (
        <div className="card glass-panel p-4 flex flex-col gap-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-[14px] font-semibold text-[var(--gc-text)]">
                3. Launch Ring & Connect Tunnel
              </h3>
              <div className="text-[12px] text-[var(--gc-text-muted)]">
                Start workers first or in parallel, then launch Rank 0. Vant will automatically proxy remote clients to {plan.api_endpoint}.
              </div>
            </div>
            <div className="flex items-center gap-2">
              {env?.head_running ? (
                <Button variant="danger" size="sm" onClick={handleStopHead}>
                  <Icon name="stop" size={14} />
                  <span>Stop Rank 0</span>
                </Button>
              ) : (
                <Button
                  variant="primary"
                  size="sm"
                  onClick={handleStartHead}
                  disabled={isStarting || !env?.llama_server_path}
                >
                  <Icon name="play_arrow" size={14} />
                  <span>{isStarting ? 'Starting...' : 'Start Rank 0 Server'}</span>
                </Button>
              )}
              <Button variant="ghost" size="sm" onClick={() => setShowLogs(!showLogs)}>
                <Icon name="terminal" size={14} />
                <span>{showLogs ? 'Hide Logs' : 'Logs'}</span>
              </Button>
            </div>
          </div>

          <div className="flex flex-col gap-2">
            {(plan.commands ?? []).map(cmd => (
              <div
                key={cmd.rank}
                className="p-3 rounded-xl bg-[var(--gc-surface-sunken)] border border-[var(--gc-border)] flex flex-col gap-1.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2 text-[12px]">
                    <span className="font-semibold text-[var(--gc-text)]">{cmd.role}</span>
                    <span className="text-[var(--gc-text-muted)]">{cmd.name}</span>
                    <span className="font-mono text-[11px] text-[var(--gc-text-dim)]">
                      {cmd.ip} &rarr; {cmd.next_ip}
                    </span>
                  </div>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => handleCopy(`cmd-${cmd.rank}`, cmd.command)}
                  >
                    <Icon name={copiedKey === `cmd-${cmd.rank}` ? 'check' : 'content_copy'} size={13} />
                    <span>{copiedKey === `cmd-${cmd.rank}` ? 'Copied' : 'Copy'}</span>
                  </Button>
                </div>
                <code className="text-[11.5px] font-mono text-accent break-all select-all">
                  {cmd.command}
                </code>
              </div>
            ))}
          </div>

          {showLogs && (
            <div className="mt-1 p-3 rounded-xl bg-[var(--gc-surface-sunken)] border border-[var(--gc-border)] max-h-56 overflow-y-auto font-mono text-[11px] text-[var(--gc-text-muted)]">
              {logs.length === 0 ? (
                <div>No logs yet. Start Rank 0 server to stream output.</div>
              ) : (
                logs.map((line, i) => <div key={i}>{line}</div>)
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
};
