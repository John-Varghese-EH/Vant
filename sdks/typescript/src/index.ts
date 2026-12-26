import * as fs from 'node:fs';
import * as net from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';

export interface DaemonStatus {
  pid: number;
  endpoint_id: string;
  relay_urls: string[];
  direct_addrs: string[];
  active_sessions: number;
}

export interface CreateInviteOptions {
  models?: string[];
  ttlSecs?: number;
  maxConcurrent?: number;
  rpm?: number;
  renewable?: boolean;
}

export interface InviteResult {
  token_id: string;
  expires_at: string;
  invite: string;
}

export interface RevokeResult {
  token_id: string;
  terminated_sessions: number;
}

export interface ProxyConfig {
  baseUrl: string;
  openaiBaseUrl: string;
  apiKey: string;
}

export interface VantClientOptions {
  socketPath?: string;
  proxyPort?: number;
  configDir?: string;
}

export function defaultConfigDir(): string {
  const xdg = process.env.XDG_CONFIG_HOME;
  if (xdg) {
    return path.join(xdg, 'vant');
  }
  return path.join(os.homedir(), '.config', 'vant');
}

export function defaultIpcSocket(configDir?: string): string {
  if (process.platform === 'win32') {
    return '\\\\.\\pipe\\vantd';
  }
  const runtimeDir = process.env.XDG_RUNTIME_DIR;
  if (runtimeDir) {
    return path.join(runtimeDir, 'vantd.sock');
  }
  return path.join(configDir ?? defaultConfigDir(), 'vantd.sock');
}

export class VantClient {
  public readonly configDir: string;
  public readonly socketPath: string;
  public readonly proxyPort: number;

  constructor(options: VantClientOptions = {}) {
    this.configDir = options.configDir ?? defaultConfigDir();
    this.socketPath = options.socketPath ?? defaultIpcSocket(this.configDir);
    this.proxyPort = options.proxyPort ?? 11434;
  }

  private callIpc<T>(method: string, params?: Record<string, unknown>): Promise<T> {
    return new Promise((resolve, reject) => {
      const sock = net.createConnection(this.socketPath);
      sock.setTimeout(5000);
      let buffer = '';

      sock.on('connect', () => {
        const payload = params ? { method, params } : { method };
        sock.write(`${JSON.stringify(payload)}\n`);
      });

      sock.on('data', (chunk) => {
        buffer += chunk.toString('utf8');
        const nl = buffer.indexOf('\n');
        if (nl !== -1) {
          const line = buffer.slice(0, nl);
          sock.end();
          try {
            const resp = JSON.parse(line) as { ok: boolean; data?: T; error?: string };
            if (!resp.ok) {
              reject(new Error(resp.error ?? `IPC call '${method}' failed`));
            } else {
              resolve((resp.data ?? {}) as T);
            }
          } catch (err) {
            reject(err);
          }
        }
      });

      sock.on('timeout', () => {
        sock.destroy(new Error(`IPC timeout connecting to ${this.socketPath}`));
      });

      sock.on('error', (err) => {
        reject(err);
      });
    });
  }

  status(): Promise<DaemonStatus> {
    return this.callIpc<DaemonStatus>('status');
  }

  listPool(pool = 'default'): Promise<Record<string, unknown>> {
    return this.callIpc<Record<string, unknown>>('pool_list', { pool });
  }

  createInvite(options: CreateInviteOptions = {}): Promise<InviteResult> {
    return this.callIpc<InviteResult>('invite', {
      models: options.models ?? [],
      ttl_secs: options.ttlSecs ?? 14400,
      max_concurrent: options.maxConcurrent ?? 4,
      rpm: options.rpm ?? 60,
      renewable: options.renewable ?? false,
    });
  }

  revoke(tokenId: string): Promise<RevokeResult> {
    return this.callIpc<RevokeResult>('revoke', { token_id: tokenId });
  }

  proxyConfig(): ProxyConfig {
    const keyPath = path.join(this.configDir, 'local_api_key');
    if (!fs.existsSync(keyPath)) {
      throw new Error(`Local Vant API key not found at ${keyPath}`);
    }
    const apiKey = fs.readFileSync(keyPath, 'utf8').trim();
    const baseUrl = `http://127.0.0.1:${this.proxyPort}`;
    return {
      baseUrl,
      openaiBaseUrl: `${baseUrl}/v1`,
      apiKey,
    };
  }
}
