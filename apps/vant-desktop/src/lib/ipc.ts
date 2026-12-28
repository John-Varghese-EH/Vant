import { invoke } from '@tauri-apps/api/core';

export interface DaemonStatusData {
  pid: number;
  endpoint_id: string;
  relay_urls: string[];
  direct_addrs: string[];
  active_sessions: number;
}

export interface BackendInfo {
  kind: string;
  name: string;
  base_url: string;
  priority: number;
  reachable: boolean;
  models: string[];
}

export interface DaemonSnapshot {
  running: boolean;
  status: DaemonStatusData | null;
  backends: { backends: BackendInfo[] } | null;
  error: string | null;
}

export interface SystemPolicy {
  pinned_relays: string[] | null;
  disable_public_relays: boolean;
  block_cloud_fallback: boolean;
  allowed_model_formats: string[];
  max_token_ttl_seconds: number | null;
}

export interface AuditEventRecord {
  timestamp: string;
  event_type: string;
  peer_endpoint_id?: string | null;
  token_id?: string | null;
  model?: string | null;
  backend?: string | null;
  prompt_tokens?: number | null;
  completion_tokens?: number | null;
  ttft_ms?: number | null;
  total_duration_ms?: number | null;
  status_code: number;
}

export interface SecurityAuditSnapshot {
  local_proxy_url: string;
  local_api_key: string | null;
  ollama_no_cloud: boolean;
  policy: SystemPolicy;
  audit_events: AuditEventRecord[];
}

export interface IssuedInviteResult {
  token_id: string;
  expires_at: string;
  invite: string;
}

const isTauri =
  typeof window !== 'undefined' &&
  ('__TAURI_INTERNALS__' in window || '__TAURI__' in window);

async function callTauri<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauri) {
    throw new Error('Tauri runtime unavailable in browser preview.');
  }
  return invoke<T>(cmd, args);
}

export async function fetchDaemonSnapshot(): Promise<DaemonSnapshot> {
  if (!isTauri) {
    return {
      running: false,
      status: null,
      backends: null,
      error: 'Start Vant Desktop via Tauri to connect to vantd local IPC.',
    };
  }
  return callTauri<DaemonSnapshot>('daemon_snapshot');
}

export const startLocalDaemon = () => callTauri<string>('start_local_daemon');

export const issueScopedInvite = (params: {
  models: string[];
  ttlSecs: number;
  maxConcurrent: number;
  rpm: number;
  renewable: boolean;
}) =>
  callTauri<IssuedInviteResult>('daemon_issue_invite', {
    models: params.models,
    ttlSecs: params.ttlSecs,
    maxConcurrent: params.maxConcurrent,
    rpm: params.rpm,
    renewable: params.renewable,
  });

export const revokeToken = (tokenId: string) =>
  callTauri<{ token_id: string; terminated_sessions: number }>('daemon_revoke_token', {
    tokenId,
  });

export const fetchSecurityAndAudit = async (): Promise<SecurityAuditSnapshot> => {
  if (!isTauri) {
    return {
      local_proxy_url: 'http://127.0.0.1:11434',
      local_api_key: null,
      ollama_no_cloud: false,
      policy: {
        pinned_relays: null,
        disable_public_relays: false,
        block_cloud_fallback: false,
        allowed_model_formats: [],
        max_token_ttl_seconds: null,
      },
      audit_events: [],
    };
  }
  return callTauri<SecurityAuditSnapshot>('get_security_and_audit');
};

export const runVantEnv = (
  target: string,
  mode: 'dry_run' | 'apply' | 'restore',
  port: number,
  model: string,
) => callTauri<string>('run_vant_env', { target, mode, port, model });

export const connectViaInvite = (ticket: string) =>
  callTauri<string>('connect_via_invite', { ticket });

export type PeerState = 'online' | 'degraded' | 'offline' | 'draining';

export interface PoolPeerConfig {
  endpoint_id: string;
  alias?: string | null;
  invite_ticket: string;
  relay_urls: string[];
  direct_addrs: string[];
  allowed_models: string[];
  max_concurrent: number;
  weight: number;
  state: PeerState;
}

export interface PeerPoolData {
  name: string;
  peers: PoolPeerConfig[];
}

export const fetchPoolPeers = async (pool = 'default'): Promise<PoolPeerConfig[]> => {
  if (!isTauri) return [];
  const res = await callTauri<{ pool: PeerPoolData }>('daemon_pool_list', { pool });
  return res.pool?.peers ?? [];
};

export const setPoolPeerState = (pool: string, peerId: string, state: PeerState) =>
  callTauri<{ pool: string; peer_id: string; state: PeerState }>('daemon_pool_set_state', {
    pool,
    peerId,
    state,
  });

export const generateInviteQr = (invite: string) =>
  callTauri<string>('generate_invite_qr', { invite });
