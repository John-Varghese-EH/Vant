# Vant Kubernetes GPU Worker Chart

Deploy `vantd` alongside a vLLM or SGLang sidecar container inside the same Kubernetes Pod to expose cluster GPUs over `iroh` P2P without Kubernetes Ingress, LoadBalancers, or `kubectl port-forward`.

## Prerequisites

- NVIDIA GPU Operator (or NVIDIA Device Plugin) installed on cluster nodes.
- A self-hosted `iroh-relay` deployed via `deploy/enterprise-relay/helm/`.

## Deploy with vLLM Sidecar

```bash
helm install vant-gpu-01 ./deploy/k8s/vant-worker \
  --set vant.relayUrl=https://relay.internal.example.com \
  --set sidecar.gpuResourceName=nvidia.com/gpu \
  --set sidecar.gpuCount=1
```

## Deploy with NVIDIA MIG Slice and SGLang Sidecar

```bash
helm install vant-mig-01 ./deploy/k8s/vant-worker \
  --set sidecar.name=sglang \
  --set sidecar.image=lmsysorg/sglang:latest \
  --set sidecar.gpuResourceName=nvidia.com/mig-1g.10gb \
  --set sidecar.gpuCount=1
```

## Security Posture

- Runs `vantd` as non-root UID `65532` with `readOnlyRootFilesystem: true` and `allowPrivilegeEscalation: false`.
- Mounts `policy.toml` read-only at `/etc/vant/policy.toml`.
- Sets `OLLAMA_NO_CLOUD=1` by default and disables automatic self-updates inside immutable containers.
