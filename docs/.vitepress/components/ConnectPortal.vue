<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';

interface TicketMeta {
  endpoint_id?: string;
  relay_urls?: string[];
  direct_addrs?: string[];
}

const rawTicket = ref('');
const copiedKey = ref('');

function extractTicket(input: string): string {
  const trimmed = (input || '').trim();
  if (!trimmed) return '';
  const hashIdx = trimmed.indexOf('#ticket=');
  if (hashIdx !== -1) {
    return decodeURIComponent(trimmed.slice(hashIdx + 8));
  }
  return trimmed;
}

function decodeTicketMeta(ticket: string): TicketMeta | null {
  if (!ticket.startsWith('vant://')) return null;
  try {
    let b64 = ticket.slice('vant://'.length).replace(/-/g, '+').replace(/_/g, '/');
    while (b64.length % 4 !== 0) b64 += '=';
    const json = atob(b64);
    return JSON.parse(json) as TicketMeta;
  } catch {
    return null;
  }
}

onMounted(() => {
  if (typeof window !== 'undefined') {
    const hash = window.location.hash || '';
    if (hash.startsWith('#ticket=')) {
      rawTicket.value = decodeURIComponent(hash.slice('#ticket='.length));
    }
  }
});

const ticket = computed(() => extractTicket(rawTicket.value));
const meta = computed(() => decodeTicketMeta(ticket.value));
const cliConnectCmd = computed(() =>
  ticket.value ? `vant connect "${ticket.value}"` : 'vant connect "vant://TICKET"'
);
const cliTeeCmd = computed(() =>
  ticket.value
    ? `vant connect --require-tee-attestation "${ticket.value}"`
    : 'vant connect --require-tee-attestation "vant://TICKET"'
);
const cliPoolCmd = computed(() =>
  ticket.value
    ? `vant pool add "${ticket.value}" --alias gpu-1`
    : 'vant pool add "vant://TICKET" --alias gpu-1'
);

async function copyText(key: string, value: string) {
  if (typeof navigator !== 'undefined' && navigator.clipboard) {
    await navigator.clipboard.writeText(value);
    copiedKey.value = key;
    setTimeout(() => {
      if (copiedKey.value === key) copiedKey.value = '';
    }, 2000);
  }
}
</script>

<template>
  <div class="vant-connect-portal">
    <div class="vant-box">
      <label class="vant-label">Invite Ticket (vant://...)</label>
      <input
        v-model="rawTicket"
        type="text"
        class="vant-input"
        placeholder="Paste vant://... invite ticket or full connect URL"
      />
      <div v-if="meta" class="vant-meta">
        <div><strong>Host EndpointId:</strong> <code>{{ meta.endpoint_id }}</code></div>
        <div v-if="meta.relay_urls && meta.relay_urls.length">
          <strong>Relay Hints:</strong> <code>{{ meta.relay_urls.join(', ') }}</code>
        </div>
        <div v-if="meta.direct_addrs && meta.direct_addrs.length">
          <strong>Direct Addresses:</strong> <code>{{ meta.direct_addrs.join(', ') }}</code>
        </div>
      </div>
    </div>

    <h2>1. Open in Vant Desktop</h2>
    <p>Launch the Vant desktop app directly with the <code>vant://</code> invite, or copy the ticket into Client Mode.</p>
    <div v-if="ticket" class="vant-actions">
      <a :href="ticket" class="vant-btn-primary">Open in Vant Desktop</a>
      <button type="button" class="vant-btn" @click="copyText('ticket', ticket)">
        {{ copiedKey === 'ticket' ? 'Copied Ticket' : 'Copy vant:// Ticket' }}
      </button>
    </div>

    <h2>2. Connect via Vant CLI</h2>
    <pre class="vant-code"><code>{{ cliConnectCmd }}</code></pre>
    <button type="button" class="vant-btn" @click="copyText('cli', cliConnectCmd)">
      {{ copiedKey === 'cli' ? 'Copied CLI Command' : 'Copy CLI Command' }}
    </button>

    <p>For Tier 3 Confidential Computing hosts (NVIDIA Hopper/Blackwell CC or Intel TDX / AMD SEV-SNP):</p>
    <pre class="vant-code"><code>{{ cliTeeCmd }}</code></pre>

    <h2>3. Add to a Multi-Host GPU Pool</h2>
    <pre class="vant-code"><code>{{ cliPoolCmd }}</code></pre>
    <button type="button" class="vant-btn" @click="copyText('pool', cliPoolCmd)">
      {{ copiedKey === 'pool' ? 'Copied Pool Command' : 'Copy Pool Command' }}
    </button>
  </div>
</template>

<style scoped>
.vant-box {
  margin: 16px 0;
  padding: 16px;
  border: 1px solid var(--vp-c-divider);
  border-radius: 10px;
  background: var(--vp-c-bg-soft);
}
.vant-label {
  display: block;
  font-size: 12px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  margin-bottom: 8px;
}
.vant-input {
  width: 100%;
  padding: 10px 12px;
  border-radius: 8px;
  border: 1px solid var(--vp-c-divider);
  background: var(--vp-c-bg);
  font-family: var(--vp-font-family-mono);
  font-size: 12px;
}
.vant-meta {
  margin-top: 12px;
  font-size: 13px;
  display: grid;
  gap: 6px;
}
.vant-actions {
  display: flex;
  gap: 10px;
  flex-wrap: wrap;
  margin: 12px 0;
}
.vant-btn-primary {
  display: inline-block;
  padding: 8px 16px;
  border-radius: 8px;
  background: var(--vp-c-brand-1);
  color: #fff;
  font-weight: 600;
  text-decoration: none;
  font-size: 13px;
}
.vant-btn {
  padding: 7px 14px;
  border-radius: 8px;
  border: 1px solid var(--vp-c-divider);
  background: var(--vp-c-bg-soft);
  cursor: pointer;
  font-size: 12px;
  margin-bottom: 12px;
}
.vant-code {
  padding: 12px 14px;
  border-radius: 8px;
  border: 1px solid var(--vp-c-divider);
  background: var(--vp-c-bg-soft);
  overflow-x: auto;
  font-size: 12px;
}
</style>
