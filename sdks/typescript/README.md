# Vant TypeScript SDK (`@vant/sdk`)

Zero-dependency TypeScript client for `vantd` local IPC control and hardened proxy configuration.

## Usage

```ts
import { VantClient } from '@vant/sdk';

const vant = new VantClient();
const status = await vant.status();
const proxy = vant.proxyConfig();
```

## Tests

```bash
npm test
```
