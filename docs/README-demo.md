# Regenerating the Vant Demo GIF

The terminal walkthrough in [README.md](../README.md) is recorded declaratively using Charmbracelet [vhs](https://github.com/charmbracelet/vhs).

## Prerequisites

- Install `vhs`, `ttyd`, and `ffmpeg`.
- Build and add `vant` and `vantd` to `PATH`:

```bash
cargo build --release -p vant-daemon -p vant-cli
export PATH="$PWD/target/release:$PATH"
```

## Record

```bash
vhs docs/demo.tape
```

This writes `docs/vant-demo.gif` (approx. 30 seconds at 1120x640).
