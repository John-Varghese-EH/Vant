import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import * as net from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';
import { test } from 'node:test';

import { VantClient } from '../src/index.ts';

test('VantClient IPC roundtrip and proxyConfig', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'vant-ts-sdk-'));
  const sockPath = path.join(tmpDir, 'vantd.sock');
  fs.writeFileSync(path.join(tmpDir, 'local_api_key'), 'vant_sk_ts_test_999\n', 'utf8');

  const server = net.createServer((socket) => {
    let buf = '';
    socket.on('data', (chunk) => {
      buf += chunk.toString('utf8');
      if (buf.includes('\n')) {
        const req = JSON.parse(buf.trim()) as {
          method: string;
          params?: Record<string, unknown>;
        };
        let data: Record<string, unknown> = {};
        if (req.method === 'status') {
          data = { pid: 42, endpoint_id: 'node-ts', relay_urls: [], direct_addrs: [], active_sessions: 0 };
        } else if (req.method === 'pool_list') {
          data = { pool: { name: 'default', peers: [] } };
        } else if (req.method === 'invite') {
          data = { token_id: 'tok-ts', expires_at: '2026-12-27T00:00:00Z', invite: 'vant://ts' };
        } else if (req.method === 'revoke') {
          data = { token_id: req.params?.token_id, terminated_sessions: 2 };
        }
        socket.write(`${JSON.stringify({ ok: true, data })}\n`);
      }
    });
  });

  await new Promise<void>((resolve) => server.listen(sockPath, resolve));
  try {
    const client = new VantClient({ socketPath: sockPath, configDir: tmpDir, proxyPort: 11434 });
    const st = await client.status();
    assert.equal(st.endpoint_id, 'node-ts');

    const pool = await client.listPool('default');
    assert.ok(pool.pool);

    const inv = await client.createInvite({ models: ['qwen3.8-27b'], ttlSecs: 3600 });
    assert.equal(inv.token_id, 'tok-ts');

    const rev = await client.revoke('tok-ts');
    assert.equal(rev.terminated_sessions, 2);

    const cfg = client.proxyConfig();
    assert.equal(cfg.baseUrl, 'http://127.0.0.1:11434');
    assert.equal(cfg.openaiBaseUrl, 'http://127.0.0.1:11434/v1');
    assert.equal(cfg.apiKey, 'vant_sk_ts_test_999');
  } finally {
    server.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
