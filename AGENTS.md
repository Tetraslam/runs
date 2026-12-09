# runs — Agent Guide

Read `SPEC.md` for the full architectural contract before modifying boundaries.

## Stack
- Rust edition 2024 workspace: `runs-core`, `runs-sources`, `runs-daemon` (`runsd`), `runs-cli` (`runs`).
- `axum` 0.8 (path syntax `{id}` and `{*path}`), `rusqlite` 0.37 (WAL + FTS5), `tokio`, `clap`, `reqwest` (rustls), `arrow-array`/`arrow-schema`/`parquet` (ZSTD), `object_store` (S3 + Tigris), `notify`, `anyhow`, `tracing`.
- Optional Python helper in `python/runs_log` (zero runtime dependencies, tested with `uv run pytest`).

## Checks
Run `./scripts/check` before committing:
- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `uv run --directory python/runs_log pytest` (if Python tests are present)

## Rules
- Never add UI crates until Phase 1 core/sources/daemon/cli are verified end-to-end against real backends.
- Never require an SDK to read a run: plain `metrics.jsonl` / `metrics.parquet` / `config.json` must always work.
- Never bulk-download checkpoints automatically; fetch artifacts only on demand.
- Keep `runs ls` and sidebar-facing endpoints off full-history scans (read `latest_metrics` in SQLite).
