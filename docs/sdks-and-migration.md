# SDKs & Migration

## Python SDK (`vant-sdk`)

```python
from vant_sdk import VantClient

vant = VantClient()
print(vant.status())
client = vant.get_openai_client()
```

See `sdks/python/` for installation and `unittest` suite.

## TypeScript SDK (`@vant/sdk`)

```ts
import { VantClient } from '@vant/sdk';

const vant = new VantClient();
const status = await vant.status();
const proxy = vant.proxyConfig();
```

See `sdks/typescript/` for package details and `node --test` suite.

## Migrating from Cloudflare Tunnel

Legacy `cloudflared` support has been archived in `deprecated/cloudflare-tunnel/` and excluded from default builds. To migrate:

1. Replace `vant serve --tunnel cloudflare` with `vant serve` (uses `iroh` QUIC P2P by default).
2. For UDP-restricted corporate networks, deploy `deploy/enterprise-relay/` and pass `--relay https://relay.internal.example.com`.
3. Only build `deprecated/cloudflare-tunnel/` if you explicitly require Named Cloudflare Tunnels over TCP/HTTPS.
