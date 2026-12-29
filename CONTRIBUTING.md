# Contributing to OpsDeck

Thanks for helping improve **OpsDeck**! PRs and issues are welcome from SREs, DevOps engineers, and Rust developers alike.

## Local Checks Before Opening a PR

    cargo check --all-targets
    cargo clippy --all-targets -- -D warnings
    cargo test --lib

## Architecture Guidelines
- **Keep core logic in `src/lib.rs`:** Both `opsdeck` (GUI) and `opsdeck-tui` (TUI) share this engine.
- **Never block the UI thread:** Run subprocesses (`docker`, `kubectl`, `systemctl`) on background threads with short timeouts.
- **Keep drills safe:** All break-fix scenarios must stay sandboxed under `/tmp/opsdeck-drills/` or dedicated `opsdeck-drill-*` containers.
- **Add tests:** Include unit tests under `#[cfg(test)]` in `src/lib.rs` for new Preflight rules or log parsers.
