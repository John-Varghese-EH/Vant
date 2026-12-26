import React, { useCallback, useEffect, useState } from 'react';
import {
  connectViaInvite,
  DaemonSnapshot,
  fetchDaemonSnapshot,
  fetchPoolPeers,
  fetchSecurityAndAudit,
  generateInviteQr,
  IssuedInviteResult,
  issueScopedInvite,
  PoolPeerConfig,
  revokeToken,
  runVantEnv,
  SecurityAuditSnapshot,
  setPoolPeerState,
  startLocalDaemon,
} from './lib/ipc';

type NavTab = 'overview' | 'invites' | 'connect' | 'split' | 'security';

interface IssuedSessionRow {
  token_id: string;
  expires_at: string;
  models: string;
  max_concurrent: number;
}

interface WorkerRow {
  id: string;
  vramOrRam: string;
  rttMs: number;
  status: string;
}

export function App() {
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [activeTab, setActiveTab] = useState<NavTab>('overview');
  const [snapshot, setSnapshot] = useState<DaemonSnapshot | null>(null);
  const [security, setSecurity] = useState<SecurityAuditSnapshot | null>(null);
  const [startingDaemon, setStartingDaemon] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  // Invite form state
  const [inviteModels, setInviteModels] = useState('');
  const [inviteTtlSecs, setInviteTtlSecs] = useState(14400);
  const [inviteMaxConcurrent, setInviteMaxConcurrent] = useState(4);
  const [inviteRpm, setInviteRpm] = useState(60);
  const [inviteRenewable, setInviteRenewable] = useState(true);
  const [issuedInvite, setIssuedInvite] = useState<IssuedInviteResult | null>(null);
  const [inviteQr, setInviteQr] = useState<string | null>(null);
  const [issuedHistory, setIssuedHistory] = useState<IssuedSessionRow[]>([]);

  // Connect form state
  const [connectTicket, setConnectTicket] = useState('');
  const [connectOutput, setConnectOutput] = useState<string | null>(null);
  const [showKey, setShowKey] = useState(false);
  const [envPreview, setEnvPreview] = useState<string | null>(null);
  const [envModel, setEnvModel] = useState('qwen2.5-coder:32b');

  // Split-compute workers state
  const [workers] = useState<WorkerRow[]>([]);
  const [poolPeers, setPoolPeers] = useState<PoolPeerConfig[]>([]);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  const refreshAll = useCallback(async () => {
    try {
      const [snap, sec, peers] = await Promise.all([
        fetchDaemonSnapshot(),
        fetchSecurityAndAudit().catch(() => null),
        fetchPoolPeers('default').catch(() => []),
      ]);
      setSnapshot(snap);
      if (sec) setSecurity(sec);
      setPoolPeers(peers);
    } catch (err) {
      setNotice(String(err));
    }
  }, []);

  useEffect(() => {
    refreshAll();
    const id = setInterval(refreshAll, 5000);
    return () => clearInterval(id);
  }, [refreshAll]);

  const handleStartDaemon = async () => {
    setStartingDaemon(true);
    setNotice(null);
    try {
      const msg = await startLocalDaemon();
      setNotice(msg);
      await refreshAll();
    } catch (err) {
      setNotice(String(err));
    } finally {
      setStartingDaemon(false);
    }
  };

  const handleIssueInvite = async (e: React.FormEvent) => {
    e.preventDefault();
    setNotice(null);
    try {
      const models = inviteModels
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
      const res = await issueScopedInvite({
        models,
        ttlSecs: inviteTtlSecs,
        maxConcurrent: inviteMaxConcurrent,
        rpm: inviteRpm,
        renewable: inviteRenewable,
      });
      setIssuedInvite(res);
      setIssuedHistory((prev) => [
        {
          token_id: res.token_id,
          expires_at: res.expires_at,
          models: models.length > 0 ? models.join(', ') : '*',
          max_concurrent: inviteMaxConcurrent,
        },
        ...prev,
      ]);
      const qr = await generateInviteQr(res.invite).catch(() => null);
      setInviteQr(qr);
    } catch (err) {
      setNotice(String(err));
    }
  };

  const handleRevoke = async (tokenId: string) => {
    try {
      const res = await revokeToken(tokenId);
      setIssuedHistory((prev) => prev.filter((r) => r.token_id !== tokenId));
      setNotice(`Revoked ${res.token_id} (${res.terminated_sessions} active sessions terminated)`);
      await refreshAll();
    } catch (err) {
      setNotice(String(err));
    }
  };

  const handleConnect = async (e: React.FormEvent) => {
    e.preventDefault();
    setConnectOutput(null);
    try {
      const res = await connectViaInvite(connectTicket);
      setConnectOutput(res);
    } catch (err) {
      setConnectOutput(`Error: ${String(err)}`);
    }
  };

  const handleEnvAction = async (target: string, mode: 'dry_run' | 'apply' | 'restore') => {
    try {
      const res = await runVantEnv(target, mode, 11434, envModel);
      setEnvPreview(res);
    } catch (err) {
      setEnvPreview(`Error: ${String(err)}`);
    }
  };

  const copyText = (value: string, label: string) => {
    navigator.clipboard.writeText(value);
    setNotice(`Copied ${label} to clipboard`);
  };

  const status = snapshot?.status ?? null;
  const backends = snapshot?.backends?.backends ?? [];
  const transportLabel = !snapshot?.running
    ? 'Offline'
    : status && status.relay_urls.length > 0
    ? 'Direct P2P / Relayed'
    : 'LAN-Only';

  const navItems: { id: NavTab; label: string }[] = [
    { id: 'overview', label: 'Overview' },
    { id: 'invites', label: 'Invites & Sessions' },
    { id: 'connect', label: 'Connect' },
    { id: 'split', label: 'Split-Compute' },
    { id: 'security', label: 'Security & Audit' },
  ];

  const maskedKey = security?.local_api_key
    ? showKey
      ? security.local_api_key
      : `${security.local_api_key.slice(0, 12)}••••••••••••`
    : 'Not generated yet';

  return (
    <div className="flex h-full w-full overflow-hidden">
      {/* Sidebar */}
      <aside
        className="flex w-56 shrink-0 flex-col justify-between p-4"
        style={{
          borderRight: '1px solid var(--vant-border)',
          backgroundColor: 'var(--vant-surface)',
        }}
      >
        <div className="flex flex-col gap-6">
          <div className="flex items-center justify-between px-2">
            <div>
              <div className="text-base font-bold tracking-tight">Vant</div>
              <div className="text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                v2.0 Companion
              </div>
            </div>
            <span
              className="h-2.5 w-2.5 rounded-full"
              title={snapshot?.running ? 'vantd online' : 'vantd offline'}
              style={{
                backgroundColor: snapshot?.running ? 'var(--vant-ok)' : 'var(--vant-danger)',
              }}
            />
          </div>

          <nav className="flex flex-col gap-1">
            {navItems.map((item) => {
              const active = activeTab === item.id;
              return (
                <button
                  key={item.id}
                  onClick={() => setActiveTab(item.id)}
                  className="flex w-full items-center rounded-lg px-3 py-2 text-left text-sm font-medium transition-colors"
                  style={{
                    backgroundColor: active ? 'var(--vant-accent-soft)' : 'transparent',
                    color: active ? 'var(--vant-accent)' : 'var(--vant-text)',
                    cursor: 'pointer',
                    border: 'none',
                  }}
                >
                  {item.label}
                </button>
              );
            })}
          </nav>
        </div>

        <div className="flex flex-col gap-2">
          <button
            onClick={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
            className="vant-btn w-full justify-between text-xs"
          >
            <span>Appearance</span>
            <span>{theme === 'dark' ? 'Obsidian' : 'Light'}</span>
          </button>
          <button onClick={refreshAll} className="vant-btn w-full text-xs">
            Sync IPC
          </button>
        </div>
      </aside>

      {/* Main Content */}
      <main className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto flex max-w-5xl flex-col gap-5">
          {notice && (
            <div
              className="vant-card flex items-center justify-between px-4 py-2.5 text-xs"
              style={{ borderColor: 'var(--vant-accent)' }}
            >
              <span>{notice}</span>
              <button
                onClick={() => setNotice(null)}
                className="font-mono-code text-xs"
                style={{ background: 'none', border: 'none', color: 'var(--vant-text-muted)', cursor: 'pointer' }}
              >
                dismiss
              </button>
            </div>
          )}

          {!snapshot?.running && (
            <div className="vant-card flex flex-wrap items-center justify-between gap-4 p-5">
              <div>
                <h2 className="text-sm font-semibold">Local Daemon Not Running</h2>
                <p className="mt-1 text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                  {snapshot?.error || 'Start vantd to enable iroh P2P transport, scoped invites, and backend monitoring.'}
                </p>
              </div>
              <button
                onClick={handleStartDaemon}
                disabled={startingDaemon}
                className="vant-btn vant-btn-primary"
              >
                {startingDaemon ? 'Starting vantd...' : 'Start Local Daemon (vantd)'}
              </button>
            </div>
          )}

          {/* 1. Overview & Node Status */}
          {activeTab === 'overview' && (
            <div className="flex flex-col gap-5">
              <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
                <div className="vant-card p-4">
                  <div className="text-xs font-medium" style={{ color: 'var(--vant-text-muted)' }}>
                    Permanent EndpointId
                  </div>
                  <div className="mt-2 flex items-center justify-between gap-2">
                    <span className="font-mono-code truncate text-xs">
                      {status?.endpoint_id || 'Unavailable'}
                    </span>
                    {status?.endpoint_id && (
                      <button
                        onClick={() => copyText(status.endpoint_id, 'EndpointId')}
                        className="vant-btn px-2 py-1 text-xs"
                      >
                        Copy
                      </button>
                    )}
                  </div>
                </div>

                <div className="vant-card p-4">
                  <div className="text-xs font-medium" style={{ color: 'var(--vant-text-muted)' }}>
                    Transport & Relay
                  </div>
                  <div className="mt-2 text-sm font-semibold">{transportLabel}</div>
                  <div className="font-mono-code mt-1 truncate text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                    {status?.relay_urls?.[0] || 'No external relay configured'}
                  </div>
                </div>

                <div className="vant-card p-4">
                  <div className="text-xs font-medium" style={{ color: 'var(--vant-text-muted)' }}>
                    Active Sessions & Tray
                  </div>
                  <div className="mt-2 text-sm font-semibold">
                    {status?.active_sessions ?? 0} authenticated session(s)
                  </div>
                  <div className="mt-1 text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                    System tray service active
                  </div>
                </div>
              </div>

              <div className="vant-card p-5">
                <h3 className="text-sm font-semibold">Local Inference Backends</h3>
                <div className="mt-3 overflow-x-auto">
                  <table className="w-full text-left text-xs">
                    <thead>
                      <tr style={{ color: 'var(--vant-text-muted)', borderBottom: '1px solid var(--vant-border)' }}>
                        <th className="pb-2 font-medium">Engine</th>
                        <th className="pb-2 font-medium">Endpoint</th>
                        <th className="pb-2 font-medium">Priority</th>
                        <th className="pb-2 font-medium">Health</th>
                        <th className="pb-2 font-medium">Loaded Models</th>
                      </tr>
                    </thead>
                    <tbody>
                      {backends.length === 0 ? (
                        <tr>
                          <td colSpan={5} className="py-4" style={{ color: 'var(--vant-text-muted)' }}>
                            No backend telemetry available while vantd is offline.
                          </td>
                        </tr>
                      ) : (
                        backends.map((b) => (
                          <tr key={b.base_url} style={{ borderBottom: '1px solid var(--vant-border)' }}>
                            <td className="py-2.5 font-medium">{b.name}</td>
                            <td className="font-mono-code py-2.5">{b.base_url}</td>
                            <td className="py-2.5">{b.priority}</td>
                            <td className="py-2.5">
                              <span style={{ color: b.reachable ? 'var(--vant-ok)' : 'var(--vant-text-muted)' }}>
                                {b.reachable ? 'Healthy' : 'Offline'}
                              </span>
                            </td>
                            <td className="font-mono-code py-2.5">
                              {b.models.length > 0 ? b.models.join(', ') : 'None'}
                            </td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </div>
              </div>
            </div>
          )}

          {/* 2. Scoped Invites & Active Sessions */}
          {activeTab === 'invites' && (
            <div className="flex flex-col gap-5">
              <form onSubmit={handleIssueInvite} className="vant-card flex flex-col gap-4 p-5">
                <h3 className="text-sm font-semibold">Issue Scoped Invite Ticket</h3>
                <div className="grid grid-cols-1 gap-3 md:grid-cols-4">
                  <div>
                    <label className="mb-1 block text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                      Allowed Models (comma-separated)
                    </label>
                    <input
                      className="vant-input font-mono-code"
                      placeholder="* or qwen2.5-coder:32b"
                      value={inviteModels}
                      onChange={(e) => setInviteModels(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                      TTL (seconds)
                    </label>
                    <input
                      type="number"
                      className="vant-input font-mono-code"
                      value={inviteTtlSecs}
                      onChange={(e) => setInviteTtlSecs(Number(e.target.value))}
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                      Max Concurrent Streams
                    </label>
                    <input
                      type="number"
                      className="vant-input font-mono-code"
                      value={inviteMaxConcurrent}
                      onChange={(e) => setInviteMaxConcurrent(Number(e.target.value))}
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                      RPM Limit
                    </label>
                    <input
                      type="number"
                      className="vant-input font-mono-code"
                      value={inviteRpm}
                      onChange={(e) => setInviteRpm(Number(e.target.value))}
                    />
                  </div>
                </div>

                <div className="flex items-center justify-between">
                  <label className="flex items-center gap-2 text-xs">
                    <input
                      type="checkbox"
                      checked={inviteRenewable}
                      onChange={(e) => setInviteRenewable(e.target.checked)}
                    />
                    Renewable token rotation enabled
                  </label>
                  <button type="submit" className="vant-btn vant-btn-primary">
                    Generate vant:// Invite
                  </button>
                </div>
              </form>

              {issuedInvite && (
                <div className="vant-card flex flex-wrap items-center justify-between gap-4 p-5">
                  <div className="flex-1 min-w-[260px]">
                    <div className="text-xs font-medium" style={{ color: 'var(--vant-text-muted)' }}>
                      Token ID: <span className="font-mono-code">{issuedInvite.token_id}</span>
                    </div>
                    <div className="font-mono-code mt-2 break-all rounded-lg p-3 text-xs" style={{ backgroundColor: 'var(--vant-surface-subtle)' }}>
                      {issuedInvite.invite}
                    </div>
                    <div className="mt-3 flex gap-2">
                      <button
                        onClick={() => copyText(issuedInvite.invite, 'invite ticket')}
                        className="vant-btn vant-btn-primary text-xs"
                      >
                        Copy Ticket
                      </button>
                      <button
                        onClick={() => handleRevoke(issuedInvite.token_id)}
                        className="vant-btn vant-btn-danger text-xs"
                      >
                        Revoke Immediately
                      </button>
                    </div>
                  </div>
                  {inviteQr && (
                    <img
                      src={inviteQr}
                      alt="Invite QR"
                      className="h-32 w-32 rounded-lg border"
                      style={{ borderColor: 'var(--vant-border)' }}
                    />
                  )}
                </div>
              )}

              <div className="vant-card p-5">
                <h3 className="text-sm font-semibold">Issued Tokens & Active Sessions</h3>
                <div className="mt-3 overflow-x-auto">
                  <table className="w-full text-left text-xs">
                    <thead>
                      <tr style={{ color: 'var(--vant-text-muted)', borderBottom: '1px solid var(--vant-border)' }}>
                        <th className="pb-2 font-medium">Token ID</th>
                        <th className="pb-2 font-medium">Models</th>
                        <th className="pb-2 font-medium">Max Streams</th>
                        <th className="pb-2 font-medium">Expires At</th>
                        <th className="pb-2 font-medium">Action</th>
                      </tr>
                    </thead>
                    <tbody>
                      {issuedHistory.length === 0 ? (
                        <tr>
                          <td colSpan={5} className="py-4" style={{ color: 'var(--vant-text-muted)' }}>
                            No tokens issued in this session.
                          </td>
                        </tr>
                      ) : (
                        issuedHistory.map((row) => (
                          <tr key={row.token_id} style={{ borderBottom: '1px solid var(--vant-border)' }}>
                            <td className="font-mono-code py-2.5">{row.token_id}</td>
                            <td className="font-mono-code py-2.5">{row.models}</td>
                            <td className="py-2.5">{row.max_concurrent}</td>
                            <td className="font-mono-code py-2.5">{row.expires_at}</td>
                            <td className="py-2.5">
                              <button
                                onClick={() => handleRevoke(row.token_id)}
                                className="vant-btn vant-btn-danger px-2.5 py-1 text-xs"
                              >
                                Revoke
                              </button>
                            </td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </div>
              </div>
            </div>
          )}

          {/* 3. Connect (Client Mode) */}
          {activeTab === 'connect' && (
            <div className="flex flex-col gap-5">
              <form onSubmit={handleConnect} className="vant-card flex flex-col gap-3 p-5">
                <h3 className="text-sm font-semibold">Connect to Remote GPU Host</h3>
                <div className="flex flex-wrap gap-2">
                  <input
                    className="vant-input font-mono-code flex-1"
                    placeholder="Paste vant://... invite ticket"
                    value={connectTicket}
                    onChange={(e) => setConnectTicket(e.target.value)}
                  />
                  <button type="submit" className="vant-btn vant-btn-primary">
                    Connect over iroh
                  </button>
                </div>
                {connectOutput && (
                  <pre className="font-mono-code rounded-lg p-3 text-xs whitespace-pre-wrap" style={{ backgroundColor: 'var(--vant-surface-subtle)' }}>
                    {connectOutput}
                  </pre>
                )}
              </form>

              <div className="vant-card flex flex-col gap-3 p-5">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-semibold">Pooled GPU Hosts</h3>
                  <span className="text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                    {poolPeers.length} configured
                  </span>
                </div>
                {poolPeers.length === 0 ? (
                  <p className="text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                    No pooled hosts configured. Add hosts with{' '}
                    <code className="font-mono-code">vant pool add &lt;invite&gt;</code>.
                  </p>
                ) : (
                  <div className="flex flex-col gap-3">
                    {poolPeers.map((peer) => {
                      const isDraining = peer.state === 'draining';
                      const loadPct = peer.state === 'online' ? 25 : 0;
                      return (
                        <div
                          key={peer.endpoint_id}
                          className="flex flex-col gap-2 rounded-xl p-3"
                          style={{
                            backgroundColor: 'var(--vant-surface-subtle)',
                            border: '1px solid var(--vant-border)',
                          }}
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex items-center gap-2">
                              <span className="font-mono-code text-xs font-semibold">
                                {peer.alias || `${peer.endpoint_id.slice(0, 14)}...`}
                              </span>
                              <span className="vant-pill text-[11px]">{peer.state}</span>
                              <span className="text-[11px]" style={{ color: 'var(--vant-text-muted)' }}>
                                weight {peer.weight}
                              </span>
                            </div>
                            <button
                              onClick={async () => {
                                await setPoolPeerState(
                                  'default',
                                  peer.endpoint_id,
                                  isDraining ? 'online' : 'draining',
                                );
                                await refreshAll();
                              }}
                              className="vant-btn px-2.5 py-1 text-xs"
                            >
                              {isDraining ? 'Resume' : 'Drain'}
                            </button>
                          </div>
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-black/10 dark:bg-white/10">
                            <div
                              className="h-full rounded-full transition-all"
                              style={{
                                width: `${loadPct}%`,
                                backgroundColor: isDraining ? 'var(--vant-text-muted)' : '#10b981',
                              }}
                            />
                          </div>
                          <div className="flex flex-wrap items-center gap-1.5">
                            {(peer.allowed_models.length > 0 ? peer.allowed_models : ['*']).map(
                              (model) => (
                                <span key={model} className="vant-pill font-mono-code text-[11px]">
                                  {model}
                                </span>
                              ),
                            )}
                            <span className="ml-auto text-[11px]" style={{ color: 'var(--vant-text-muted)' }}>
                              max {peer.max_concurrent} concurrent
                            </span>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>

              <div className="vant-card grid grid-cols-1 gap-4 p-5 md:grid-cols-2">
                <div>
                  <div className="text-xs font-medium" style={{ color: 'var(--vant-text-muted)' }}>
                    Local Loopback Gateway
                  </div>
                  <div className="font-mono-code mt-1 text-sm font-semibold">
                    {security?.local_proxy_url || 'http://127.0.0.1:11434'}
                  </div>
                </div>
                <div>
                  <div className="text-xs font-medium" style={{ color: 'var(--vant-text-muted)' }}>
                    Per-Install Local Bearer Token
                  </div>
                  <div className="mt-1 flex items-center gap-2">
                    <span className="font-mono-code truncate text-xs">{maskedKey}</span>
                    {security?.local_api_key && (
                      <>
                        <button onClick={() => setShowKey((s) => !s)} className="vant-btn px-2 py-1 text-xs">
                          {showKey ? 'Hide' : 'Reveal'}
                        </button>
                        <button
                          onClick={() => copyText(security.local_api_key!, 'local bearer token')}
                          className="vant-btn px-2 py-1 text-xs"
                        >
                          Copy
                        </button>
                      </>
                    )}
                  </div>
                </div>
              </div>

              <div className="vant-card flex flex-col gap-4 p-5">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <h3 className="text-sm font-semibold">Opt-In Coding-Agent Configuration</h3>
                  <input
                    className="vant-input font-mono-code max-w-xs"
                    value={envModel}
                    onChange={(e) => setEnvModel(e.target.value)}
                    placeholder="Target model"
                  />
                </div>
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                  {[
                    { id: 'claude', name: 'Claude Code' },
                    { id: 'codex', name: 'Codex CLI' },
                    { id: 'cursor', name: 'Cursor' },
                    { id: 'opencode', name: 'OpenCode' },
                  ].map((tool) => (
                    <div
                      key={tool.id}
                      className="flex items-center justify-between rounded-xl p-3"
                      style={{ backgroundColor: 'var(--vant-surface-subtle)', border: '1px solid var(--vant-border)' }}
                    >
                      <span className="text-xs font-semibold">{tool.name}</span>
                      <div className="flex gap-1.5">
                        <button onClick={() => handleEnvAction(tool.id, 'dry_run')} className="vant-btn px-2.5 py-1 text-xs">
                          Dry Run
                        </button>
                        <button onClick={() => handleEnvAction(tool.id, 'apply')} className="vant-btn vant-btn-primary px-2.5 py-1 text-xs">
                          Apply
                        </button>
                        <button onClick={() => handleEnvAction(tool.id, 'restore')} className="vant-btn px-2.5 py-1 text-xs">
                          Restore
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
                {envPreview && (
                  <pre className="font-mono-code max-h-56 overflow-auto rounded-lg p-3 text-xs whitespace-pre-wrap" style={{ backgroundColor: 'var(--vant-surface-subtle)' }}>
                    {envPreview}
                  </pre>
                )}
              </div>
            </div>
          )}

          {/* 4. Split-Compute Topology */}
          {activeTab === 'split' && (
            <div className="vant-card flex flex-col gap-4 p-5">
              <div className="flex items-center justify-between">
                <div>
                  <h3 className="text-sm font-semibold">Split-Compute RPC Topology</h3>
                  <p className="mt-1 text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                    Bridges llama.cpp rpc-server workers over authenticated /vant/rpc/2 QUIC streams.
                  </p>
                </div>
                <span className="font-mono-code text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                  Workers: {workers.length}
                </span>
              </div>

              {workers.length === 0 ? (
                <div className="rounded-xl p-4 text-xs" style={{ backgroundColor: 'var(--vant-surface-subtle)', color: 'var(--vant-text-muted)' }}>
                  No active RPC workers attached. Start a worker with <code className="font-mono-code">vant worker --rpc-port 50052</code> and connect via <code className="font-mono-code">vant serve --split-workers &lt;invite&gt;</code>.
                </div>
              ) : (
                <table className="w-full text-left text-xs">
                  <thead>
                    <tr style={{ color: 'var(--vant-text-muted)', borderBottom: '1px solid var(--vant-border)' }}>
                      <th className="pb-2 font-medium">Worker Endpoint</th>
                      <th className="pb-2 font-medium">Memory</th>
                      <th className="pb-2 font-medium">RTT</th>
                      <th className="pb-2 font-medium">Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {workers.map((w) => (
                      <tr key={w.id} style={{ borderBottom: '1px solid var(--vant-border)' }}>
                        <td className="font-mono-code py-2.5">{w.id}</td>
                        <td className="py-2.5">{w.vramOrRam}</td>
                        <td className="py-2.5">
                          <span style={{ color: w.rttMs > 15 ? 'var(--vant-warn)' : 'var(--vant-ok)' }}>
                            {w.rttMs}ms {w.rttMs > 15 ? '(WAN bottleneck warning)' : ''}
                          </span>
                        </td>
                        <td className="py-2.5">{w.status}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          )}

          {/* 5. Security & Audit Stream */}
          {activeTab === 'security' && (
            <div className="flex flex-col gap-5">
              <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
                <div className="vant-card p-5">
                  <h3 className="text-sm font-semibold">Cloud-Leak & Runtime Guard</h3>
                  <div className="mt-3 flex flex-col gap-2 text-xs">
                    <div className="flex justify-between">
                      <span style={{ color: 'var(--vant-text-muted)' }}>OLLAMA_NO_CLOUD=1</span>
                      <span style={{ color: security?.ollama_no_cloud ? 'var(--vant-ok)' : 'var(--vant-warn)' }}>
                        {security?.ollama_no_cloud ? 'Enforced' : 'Not set in environment'}
                      </span>
                    </div>
                    <div className="flex justify-between">
                      <span style={{ color: 'var(--vant-text-muted)' }}>MDM block_cloud_fallback</span>
                      <span>{security?.policy.block_cloud_fallback ? 'Enabled' : 'Default'}</span>
                    </div>
                    <div className="flex justify-between">
                      <span style={{ color: 'var(--vant-text-muted)' }}>MDM disable_public_relays</span>
                      <span>{security?.policy.disable_public_relays ? 'Enabled' : 'Default'}</span>
                    </div>
                  </div>
                </div>

                <div className="vant-card p-5">
                  <h3 className="text-sm font-semibold">Enterprise MDM Policy (policy.toml)</h3>
                  <div className="mt-3 flex flex-col gap-2 text-xs">
                    <div className="flex justify-between">
                      <span style={{ color: 'var(--vant-text-muted)' }}>Pinned Relays</span>
                      <span className="font-mono-code">
                        {security?.policy.pinned_relays?.join(', ') || 'None'}
                      </span>
                    </div>
                    <div className="flex justify-between">
                      <span style={{ color: 'var(--vant-text-muted)' }}>Max Token TTL</span>
                      <span className="font-mono-code">
                        {security?.policy.max_token_ttl_seconds
                          ? `${security.policy.max_token_ttl_seconds}s`
                          : 'Unbounded'}
                      </span>
                    </div>
                    <div className="flex justify-between">
                      <span style={{ color: 'var(--vant-text-muted)' }}>Allowed Formats</span>
                      <span className="font-mono-code">
                        {security?.policy.allowed_model_formats?.length
                          ? security.policy.allowed_model_formats.join(', ')
                          : 'All'}
                      </span>
                    </div>
                  </div>
                </div>
              </div>

              <div className="vant-card p-5">
                <h3 className="text-sm font-semibold">Privacy-Safe NDJSON Audit Stream (Metadata Only)</h3>
                <div className="mt-3 max-h-72 overflow-y-auto">
                  {!security || security.audit_events.length === 0 ? (
                    <div className="py-4 text-xs" style={{ color: 'var(--vant-text-muted)' }}>
                      No audit records found at ~/.vant/audit.ndjson.
                    </div>
                  ) : (
                    <table className="w-full text-left text-xs">
                      <thead>
                        <tr style={{ color: 'var(--vant-text-muted)', borderBottom: '1px solid var(--vant-border)' }}>
                          <th className="pb-2 font-medium">Timestamp</th>
                          <th className="pb-2 font-medium">Event</th>
                          <th className="pb-2 font-medium">Model</th>
                          <th className="pb-2 font-medium">Token ID</th>
                          <th className="pb-2 font-medium">Status</th>
                        </tr>
                      </thead>
                      <tbody>
                        {security.audit_events.map((ev, i) => (
                          <tr key={i} style={{ borderBottom: '1px solid var(--vant-border)' }}>
                            <td className="font-mono-code py-2">{ev.timestamp}</td>
                            <td className="py-2">{ev.event_type}</td>
                            <td className="font-mono-code py-2">{ev.model || '-'}</td>
                            <td className="font-mono-code py-2">{ev.token_id || '-'}</td>
                            <td className="py-2">{ev.status_code}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>
      </main>
    </div>
  );
}

export default App;
