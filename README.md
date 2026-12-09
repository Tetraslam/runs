# runs

A local-first, zero-SDK cockpit for ML and RL training runs across local disks, Modal volumes, SSH/Tailscale nodes, S3/Tigris buckets, and custom plugins.

Files are the contract: any directory with `metrics.jsonl`, `metrics.parquet`, or `config.json` works out of the box.

## Architecture

See [SPEC.md](SPEC.md) for the full contract.

- `crates/runs-core` — run model, resume-aware JSONL reader (handles Python `NaN`/`Infinity`), Parquet compaction, LTTB downsampling, config diffing, SQLite WAL + FTS5 index, ffmpeg contact sheets.
- `crates/runs-sources` — `Source` trait + built-in adapters (`local`, `modal`, `ssh`, `s3`/Tigris, and external JSON-RPC stdio `plugin`).
- `crates/runs-daemon` (`runsd`) — local Axum HTTP + SSE daemon on `127.0.0.1:4730`, background sync with circuit breakers, built-in + custom-script watchers, `eventsd` / `ntfy` / webhook alert sinks, and optional embedded Web UI (`--features web`, default on; `--no-default-features` or `--no-ui` for headless).
- `crates/runs-cli` (`runs`) — agent-first CLI (`--json` everywhere, `runs ui` for browser, `runs tui` for standalone OpenTUI cockpit behind `--features tui`, `--no-default-features` for headless).
- `crates/runs-tui` — standalone Rust OpenTUI cockpit (`ImageView` Kitty pixel multi-run overlay 2×2 grid + Braille toggle, `VideoView` live `.mp4` playback inside Ghostty + contact sheets, diff, info, sources & alerts). Run `./scripts/fetch-opentui.sh` once before building with `--features tui`.
- `web/` — embedded Vite + React 19 + Tailwind CSS 4 + Vercel UI SDK (`@ui-sdk/react`) + `uPlot` + `nuqs` + `zod` + Fontsource (Inter + Commit Mono) Tufte data-ink Web UI.
- `python/runs_log` — optional ~120-line zero-dep Python writer for `config.json`, `meta.json`, `metrics.jsonl`, and `sys.jsonl`.
- `plugins/opencode` — OpenCode V2 TUI plugin (`sidebar.content` live chart widget + `/runs` interactive `session.panel` with Kitty pixel, quadrant-block, Braille, and sparkline modes plus inline video contact sheets).

## Stack

Rust workspace (edition 2024): `axum` 0.8 · `rusqlite` 0.37 (bundled WAL + FTS5) · `tokio` · `clap` · `reqwest` (rustls) · `arrow-array` + `arrow-schema` + `parquet` (ZSTD) · `object_store` (AWS S3 + Tigris) · `notify` · `anyhow` · `tracing`.

## Quickstart

```sh
./scripts/check                                        # fmt, clippy, unit + integration tests
cargo build --release --bin runs --bin runsd
runs init                                              # create starter ~/.config/runs/config.toml
runsd                                                  # start local daemon on 127.0.0.1:4730
runs ls                                                # list runs across all configured sources
runs show ./path/to/local/run                          # works offline without the daemon too
runs series mini2-clean hits_per_point,faults --spark  # terminal sparklines + bounds
runs diff mini2-league:4800 mini2-clean                # config diff + metric comparison
runs media mini2-clean watch-2000-self.mp4 --sheet     # generate ffmpeg contact sheet
```
