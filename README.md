# runs

[![CI](https://github.com/Tetraslam/runs/actions/workflows/ci.yml/badge.svg)](https://github.com/Tetraslam/runs/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Local-first, zero-SDK cockpit for ML and RL training runs across local disks, Modal volumes, SSH/Tailscale nodes, S3/Tigris buckets, and custom JSON-RPC plugins.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/web-charts-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/web-charts-light.png">
  <img alt="runs web UI comparing two RL training runs" src="docs/screenshots/web-charts-light.png">
</picture>

## Files are the contract

No cloud account, no training-loop SDK, no vendor lock-in. Any directory containing `metrics.jsonl`, `metrics.parquet`, or `config.json` is a run:

| File | Role |
| --- | --- |
| `metrics.jsonl` | Append-only step metrics (tolerates Python `NaN`/`Infinity`, resume deduplication, restart markers) |
| `metrics.parquet` | Optional ZSTD-compacted metric table (`runs compact <id>`) |
| `config.json` / `.toml` / `.yaml` | Hyperparameters and config flattened for search and `runs diff` |
| `meta.json` | Optional run status (`running`, `stopped`, `failed`, `finished`), timestamps, external URL |
| `sys.jsonl` | Optional hardware telemetry (`elapsed_s`, `gpu_util`, `gpu_mem_mb`, `gpu_temp_c`) |
| `*.mp4`, `*.png`, `*.gif`, ... | Rollout videos and media artifacts; videos auto-generate cached `ffmpeg` contact sheets on demand |

If you want a zero-dependency Python helper that writes these files (plus background `nvidia-smi` telemetry), see [`python/runs_log`](python/runs_log).

## Install and quickstart

### Prebuilt binaries (Linux x86_64 and macOS Apple Silicon)

Download the latest release tarball with `curl` (using `curl` avoids macOS Gatekeeper browser quarantine; if you download via a browser on macOS, run `xattr -d com.apple.quarantine runs runsd`):

```sh
# macOS (Apple Silicon)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-aarch64-apple-darwin.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-aarch64-apple-darwin/runs runs-v0.1.0-aarch64-apple-darwin/runsd ~/.local/bin/

# Linux (x86_64)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-x86_64-unknown-linux-gnu/runs runs-v0.1.0-x86_64-unknown-linux-gnu/runsd ~/.local/bin/
```

Install `ffmpeg` (`brew install ffmpeg` on macOS) if you want video contact sheets or live `VideoView` playback in `runs tui`.

### Build from source

Requires Rust (edition 2024), Node 22 + `pnpm` (for the embedded Web UI), and `ffmpeg` on `PATH` if you use video contact sheets or TUI video playback.

```sh
git clone https://github.com/Tetraslam/runs.git
cd runs

# Build the embedded Web UI and fetch the prebuilt OpenTUI native archive
(cd web && pnpm install && pnpm run build)
./scripts/fetch-opentui.sh

# Build release binaries (`runs` CLI+TUI and `runsd` daemon+Web UI)
cargo build --release --bin runs --bin runsd
```

For headless servers with no UI dependencies:

```sh
cargo build --release -p runs-daemon --no-default-features
cargo build --release -p runs-cli --no-default-features
```

Configure sources and start the daemon:

```sh
runs init                                              # write starter ~/.config/runs/config.toml
runsd                                                  # local HTTP + SSE daemon on 127.0.0.1:4730
runs ui                                                # open embedded Web UI in browser
runs tui                                               # launch standalone OpenTUI terminal cockpit
```

## CLI and agent workflow

Every command supports `--json` before the subcommand (`runs --json ...`), and read commands work offline directly on local directories (`runs show ./path/to/run`).

```sh
runs ls --source athanor --status running              # filter by source, status, or FTS query
runs show mini2-clean                                  # latest metrics, config, artifacts, alerts
runs series mini2-clean hits_per_point,faults --spark  # LTTB-downsampled curves + terminal sparklines
runs series mini2-clean --sys --spark                  # sys.jsonl GPU utilization / memory / temp
runs diff mini2-league:4800 mini2-clean                # config diff + step-matched metric deltas
runs tail mini2-clean -n 20 -f                         # follow live metrics over SSE
runs media mini2-clean watch-2000-self.mp4 --sheet     # generate cached ffmpeg contact sheet PNG
runs sql "SELECT id, last_step FROM runs ORDER BY updated_at DESC LIMIT 10"
runs compact mini2-clean                               # compact metrics.jsonl -> ZSTD metrics.parquet
runs alerts                                            # list or --ack watcher alerts
```

An agent skill for OpenCode, Claude Code, and Codex lives at [`skill/runs/SKILL.md`](skill/runs/SKILL.md). Symlink it into `~/.claude/skills/runs` (or your agent's skill directory) so coding agents know how to inspect runs and read video contact sheets directly.

## Four surfaces, one daemon

All surfaces talk to the same local `runsd` HTTP + SSE API (`127.0.0.1:4730`):

- **Embedded Web UI (`web/`, `--features web`)** — Tufte-inspired light and dark themes, multi-run `uPlot` Canvas2D overlays, EMA smoothing, log-Y toggle, `sys.jsonl` telemetry panels, config/metric diff, SQL console, and side-by-side **Compare Media** with filename auto-pairing and a shared timeline scrubber.

  ![runs web UI side-by-side Compare Media view](docs/screenshots/web-media-compare.png)

- **Standalone TUI (`runs tui`, `--features tui`)** — Native Rust OpenTUI cockpit with 1:1 device-pixel Kitty charts (`ImageView`), Braille fallback, side-by-side live `VideoView` `.mp4` playback in Ghostty, contact sheets, config diff, and keyboard-first navigation (`Tab`/`Shift+Tab` views, `j`/`k` runs, `Space` overlay, `o`/`Enter` solo, `?` help).
- **OpenCode TUI plugin (`plugins/opencode`)** — Live `sidebar.content` metric chart widget plus an interactive `/runs` `session.panel` with Kitty pixel, quadrant-block, Braille, sparkline, and inline contact sheet views. Register its path in `~/.config/opencode/cli.json`.
- **CLI (`runs`)** — Scriptable, `--json`-native, works offline on local run folders without starting `runsd`.

## Sources, watchers, and remote viewing

Configure sources and watchers in `~/.config/runs/config.toml` (see [SPEC.md](SPEC.md) for the full schema):

- **Sources**: `local` (inotify), `modal` (`modal volume ls` with directory caching), `ssh` (OpenSSH `ControlMaster`), `s3` (AWS S3 and Tigris via `object_store` byte-range tailing), and external JSON-RPC stdio `plugin` adapters.
- **Watchers & sinks**: Built-in Rust detectors (`nan`, `stalled`, `finished`, `crashed`) plus custom executable script watchers (stdin JSON in, JSON alert out — no DSL). Alerts dispatch to `eventsd`, `ntfy`, or webhooks.
- **Private phone / laptop access over Tailscale**: `runsd` binds strictly to `127.0.0.1:4730`. To view it over HTTPS from other devices on your tailnet without adding auth boilerplate:

  ```sh
  tailscale serve --bg http://127.0.0.1:4730
  ```

## Workspace layout

| Path | Description |
| --- | --- |
| `crates/runs-core` | Run model, resume-aware JSONL parser, Parquet compaction, LTTB downsampling, config diff, SQLite WAL + FTS5 index, `ffmpeg` contact sheets |
| `crates/runs-sources` | `Source` trait and `local`, `modal`, `ssh`, `s3`/Tigris, and stdio `plugin` adapters |
| `crates/runs-daemon` | `runsd` Axum HTTP + SSE server, background sync, watchers, alert sinks, embedded `web/dist` |
| `crates/runs-tui` | Standalone Rust OpenTUI cockpit (`ImageView`, `VideoView`, `TestApp`) |
| `crates/runs-cli` | `runs` CLI binary |
| `web/` | Vite 6 + React 19 + Tailwind CSS 4 + `@ui-sdk/react` + `uPlot` + `nuqs` + `zod` Web UI |
| `plugins/opencode` | OpenCode V2 TUI sidebar widget and `/runs` panel plugin |
| `python/runs_log` | Zero-dependency Python writer for `config.json`, `meta.json`, `metrics.jsonl`, and `sys.jsonl` |
| `skill/runs/SKILL.md` | Agent skill teaching coding agents to query, diff, and inspect runs |

Run the full verification suite (Rust fmt/clippy/headless/tests, Python pytest, OpenCode `bun test`, Web biome/oxlint/tsc) with `./scripts/check`.

## License

[MIT](LICENSE)
