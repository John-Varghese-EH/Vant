# Distributed Split-Compute

Run large GGUF models across multiple machines by tunneling `llama.cpp` RPC over authenticated `iroh` QUIC streams (`b"/vant/rpc/2"`).

## 1. Start Worker Nodes

On each helper machine running `llama.cpp` `rpc-server`:

```bash
vant worker --rpc-port 50052
```

The `rpc-server` binds strictly to `127.0.0.1:50052` and is never exposed on `0.0.0.0`.

## 2. Launch the Coordinator

On the primary machine:

```bash
vant serve --split-workers vant://<worker1>,vant://<worker2> --model /models/qwen3-72b.gguf
```

Vant dials each worker over `iroh`, measures RTT (warning if RTT exceeds 15 ms), binds local loopback RPC ports, and launches `llama-server --rpc 127.0.0.1:<p1>,127.0.0.1:<p2>`. Use `--dry-run` to print the exact `llama-server` command without launching it.
