## Summary

Describe the change and the affected workspace crate(s).

## Checklist

- [ ] Code and dependencies comply with the **Apache-2.0** license (`cargo deny check licenses`).
- [ ] `cargo test --workspace --exclude vant-desktop` passes with zero failures.
- [ ] `cargo clippy --workspace --exclude vant-desktop -- -D warnings` passes with zero warnings.
- [ ] `cargo fmt --all -- --check` passes.
- [ ] No prompt bodies, completion text, or secrets are written to audit logs or default telemetry.
- [ ] Any external tool dotfile changes remain opt-in and reversible (`--dry-run` / `restore`).
