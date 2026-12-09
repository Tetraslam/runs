# runs

[![CI](https://github.com/Tetraslam/runs/actions/workflows/ci.yml/badge.svg)](https://github.com/Tetraslam/runs/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Local-first, zero-SDK, agent-native cockpit for ML and RL training runs — written in Rust. Tails local disks, Modal volumes, SSH/Tailscale nodes, S3/Tigris buckets, and custom JSON-RPC plugins into one local daemon with a native terminal UI, live in-terminal video playback, an OpenCode plugin, a `--json` CLI, and an embedded Web UI.

![runs tui displaying 1:1 Retina multi-run overlay charts in Ghostty](docs/screenshots/tui-charts.png)

## Native terminal UI (`runs tui`)

Built in Rust on [OpenTUI](https://opentui.com) with 1:1 device-pixel Kitty graphics (`ImageView`), Braille fallback, and full keyboard navigation (`Tab`/`Shift+Tab` views, `j`/`k` runs, `Space` multi-run overlay, `o`/`Enter` solo, `h`/`l` metrics, `e` EMA smoothing, `L` log-Y, `z` zoom, `?` help).

And it plays side-by-side rollout videos live inside your terminal (`VideoView`, auto-paired across runs by filename suffix, with `c` to switch to `ffmpeg` contact sheets and `Space` to play/pause both in lockstep):

![runs tui playing side-by-side robot rollout videos inside Ghostty](docs/screenshots/tui-video.png)

## OpenCode plugin (`plugins/opencode`)

Live metric charts right inside [OpenCode](https://opencode.ai) — register `plugins/opencode` in `~/.config/opencode/cli.json` to get the interactive `/runs` (`alt+r`) session panel plus an opt-in sidebar widget (`/runs on`, off by default so it stays out of your way until you want it):

<img alt="OpenCode sidebar Runs widget rendering a live Kitty pixel chart" src="docs/screenshots/opencode-sidebar.png" width="420">

## Agent-first CLI (`runs`)

Every command supports `--json` before the subcommand (`runs --json ...`), and read commands work offline directly on local directories (`runs show ./path/to/run`):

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

An agent skill for OpenCode, Claude Code, and Codex lives at [`skill/runs/SKILL.md`](skill/runs/SKILL.md). Symlink it into `~/.claude/skills/runs` or `~/.agents/skills/runs` so coding agents can query runs, diff configs, and inspect rollout contact sheets directly.

## Embedded Web UI (`runs ui`)

Compiled directly into `runsd` (`--features web`, default on; disable with `--no-default-features` for headless servers). Tufte-inspired light and dark themes, multi-run `uPlot` Canvas2D overlays, `sys.jsonl` hardware telemetry, config/metric diff, SQL console, and synchronized side-by-side video comparison:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/web-charts-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/web-charts-light.png">
  <img alt="runs web UI comparing two RL training runs" src="docs/screenshots/web-charts-light.png">
</picture>

<details>
<summary>Side-by-side Compare Media view in the Web UI</summary>

![runs web UI side-by-side Compare Media view](docs/screenshots/web-media-compare.png)

</details>

## Files are the contract

No cloud account, no training-loop SDK, no vendor lock-in. Any directory containing `metrics.jsonl`, `metrics.parquet`, or `config.json` is a run:

| File | Role |
| --- | --- |
| `metrics.jsonl` | Append-only step metrics (tolerates Python `NaN`/`Infinity`, resume deduplication, restart markers) |
| `metrics.parquet` | Optional ZSTD-compacted metric table (`runs compact <id>`) |
| `config.json` / `.toml` / `.yaml` | Hyperparameters and config flattened for search and `runs diff` |
| `meta.json` | Optional run status (`running`, `stopped`, `failed`, `finished`), PID, timestamps, external URL |
| `sys.jsonl` | Optional hardware telemetry (`elapsed_s`, `gpu_util`, `gpu_mem_mb`, `gpu_temp_c`) |
| `*.mp4`, `*.png`, `*.gif`, ... | Rollout videos and media artifacts; videos auto-generate cached `ffmpeg` contact sheets on demand |

If you want a zero-dependency Python helper that writes these files (plus background `nvidia-smi` telemetry), see [`python/runs_log`](python/runs_log).

## Install and quickstart

### Prebuilt binaries (macOS Apple Silicon and Linux x86_64)

Download the release tarball with `curl` (avoids macOS Gatekeeper browser quarantine; if downloaded via a browser on macOS, run `xattr -d com.apple.quarantine runs runsd`):

```sh
# macOS (Apple Silicon)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-aarch64-apple-darwin.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-aarch64-apple-darwin/runs runs-v0.1.0-aarch64-apple-darwin/runsd ~/.local/bin/

# Linux (x86_64)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-x86_64-unknown-linux-gnu/runs runs-v0.1.0-x86_64-unknown-linux-gnu/runsd ~/.local/bin/
```

Install `ffmpeg` (`brew install ffmpeg` on macOS) if you use video contact sheets or live `VideoView` playback in `runs tui`.

### Build from source

Requires Rust (edition 2024) and Node 22 + `pnpm` (for the embedded Web UI):

```sh
git clone https://github.com/Tetraslam/runs.git
cd runs

(cd web && pnpm install && pnpm run build)
./scripts/fetch-opentui.sh
cargo build --release --bin runs --bin runsd
```

For headless servers with no UI dependencies:

```sh
cargo build --release -p runs-daemon --no-default-features
cargo build --release -p runs-cli --no-default-features
```

### Start

```sh
runs init    # writes starter config (Linux: ~/.config/runs/config.toml, macOS: ~/Library/Application Support/runs/config.toml)
runsd        # local HTTP + SSE daemon on 127.0.0.1:4730
runs tui     # launch standalone OpenTUI cockpit
runs ui      # open embedded Web UI in browser
```

## Sources, watchers, and remote viewing

Configure sources and watchers in `config.toml` (see [SPEC.md](SPEC.md) for the full schema):

- **Sources**: `local` (`inotify` / `FSEvents`), `modal` (`modal volume ls` with directory caching), `ssh` (OpenSSH `ControlMaster`), `s3` (AWS S3 and Tigris via `object_store` byte-range tailing), and external JSON-RPC stdio `plugin` adapters.
- **Watchers & sinks**: Built-in Rust detectors (`nan`, `stalled`, `finished`, `crashed`) plus custom executable script watchers (stdin JSON in, JSON alert out — no DSL). Alerts dispatch to `eventsd`, `ntfy`, or webhooks.
- **Private phone / laptop access over Tailscale**: `runsd` binds strictly to `127.0.0.1:4730`. To view the Web UI over HTTPS from other devices on your tailnet without adding auth boilerplate:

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

Run the full verification suite with `./scripts/check`.

## License

[MIT](LICENSE)
