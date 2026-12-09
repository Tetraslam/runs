# runs

[![CI](https://github.com/Tetraslam/runs/actions/workflows/ci.yml/badge.svg)](https://github.com/Tetraslam/runs/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Local-first, zero-SDK cockpit for ML and RL training runs — written in Rust. Point it at any directory with `metrics.jsonl`, `metrics.parquet`, or `config.json` across local disks, Modal volumes, SSH/Tailscale nodes, S3/Tigris buckets, or custom plugins.

![runs tui displaying 1:1 Retina multi-run overlay charts in Ghostty](docs/screenshots/tui-charts.png)

## Interfaces

One local daemon (`runsd` on `127.0.0.1:4730`) powers four surfaces:

- **Terminal cockpit (`runs tui`)** — 1:1 Retina Kitty charts (`ImageView`) with Braille fallback, full keyboard navigation (`Tab`/`Shift+Tab` views, `j`/`k` runs, `Space` overlay, `o`/`Enter` solo, `h`/`l` metrics, `e` EMA, `L` log-Y, `z` zoom), and live side-by-side `.mp4` rollout playback (`VideoView`, auto-paired across runs, `c` for `ffmpeg` contact sheets):

  ![runs tui playing side-by-side robot rollout videos inside Ghostty](docs/screenshots/tui-video.png)

- **OpenCode plugin (`plugins/opencode`)** — live `/runs` (`alt+r`) panel and opt-in sidebar chart widget (`/runs on`, off by default) right inside [OpenCode](https://opencode.ai):

  <img alt="OpenCode sidebar Runs widget rendering a live Kitty pixel chart" src="docs/screenshots/opencode-sidebar.png" width="380">

- **Agent-first CLI (`runs`)** — `--json` everywhere, offline local-folder support (`runs show ./path/to/run`), LTTB sparklines, config/metric diffs, `ffmpeg` contact sheets, SQL over `index.db`, and a ready-to-use agent skill ([`skill/runs/SKILL.md`](skill/runs/SKILL.md)).

- **Embedded Web UI (`runs ui`)** — compiled straight into `runsd`. Tufte light/dark themes, multi-run `uPlot` overlays, `sys.jsonl` GPU telemetry, diff, SQL console, and synchronized side-by-side video comparison.

  <details>
  <summary>Web UI screenshots (light/dark charts + side-by-side media)</summary>

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/web-charts-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/web-charts-light.png">
    <img alt="runs web UI comparing two RL training runs" src="docs/screenshots/web-charts-light.png">
  </picture>

  ![runs web UI side-by-side Compare Media view](docs/screenshots/web-media-compare.png)

  </details>

## Supported storage & zero-SDK contract

No cloud account or training-loop SDK. Drop `metrics.jsonl` (or `metrics.parquet`), `config.json`/`.toml`/`.yaml`, optional `meta.json`, optional `sys.jsonl` (GPU telemetry), and any `.mp4`/`.png` artifacts into a run directory. (Need a tiny zero-dep Python writer? See [`python/runs_log`](python/runs_log).)

| Backend | How it syncs |
| --- | --- |
| **Local disk** (`local`) | Live-tailed via `inotify` / `FSEvents` |
| **Modal volumes** (`modal`) | Directory-cached `modal volume ls` + byte-range downloads |
| **SSH / Tailscale** (`ssh`) | Multiplexed OpenSSH `ControlMaster` |
| **AWS S3 & Tigris** (`s3`) | `object_store` byte-range tailing (supports custom endpoints like `https://t3.storage.dev`) |
| **Custom plugins** (`plugin`) | Any executable speaking JSON-RPC over stdio |

```toml
[[sources]]
name = "local"
kind = "local"
path = "~/experiments/runs"

[[sources]]
name = "modal"
kind = "modal"
volume = "my-runs"

[[sources]]
name = "gpu-box"
kind = "ssh"
host = "gpu-node"
path = "/data/runs"

[[sources]]
name = "bucket"
kind = "s3"
bucket = "my-runs"
prefix = "experiments/"
```

## Install & quickstart

Prebuilt binaries for **macOS (Apple Silicon)** and **Linux (x86_64)** (`curl` avoids macOS Gatekeeper browser quarantine; if downloaded via a browser, run `xattr -d com.apple.quarantine runs runsd`):

```sh
# macOS (Apple Silicon)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-aarch64-apple-darwin.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-aarch64-apple-darwin/runs runs-v0.1.0-aarch64-apple-darwin/runsd ~/.local/bin/

# Linux (x86_64)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-x86_64-unknown-linux-gnu/runs runs-v0.1.0-x86_64-unknown-linux-gnu/runsd ~/.local/bin/
```

Install `ffmpeg` (`brew install ffmpeg` on macOS) for video contact sheets and live TUI video playback.

```sh
runs init                                              # write starter config.toml
runsd                                                  # start daemon on 127.0.0.1:4730
runs tui                                               # open terminal cockpit (or `runs ui` for web)
```

## CLI cheatsheet

```sh
runs ls --status running                               # list/filter runs (add `--json` before subcommand)
runs show mini2-clean                                  # latest metrics, config, artifacts, alerts
runs series mini2-clean hits_per_point,faults --spark  # downsampled curves + sparklines (`--sys` for GPU)
runs diff mini2-league:4800 mini2-clean                # config diff + step-matched metric deltas
runs media mini2-clean watch-2000-self.mp4 --sheet     # generate cached ffmpeg contact sheet PNG
runs sql "SELECT id, last_step FROM runs ORDER BY updated_at DESC LIMIT 10"
```

## Watchers, alerts & remote access

- **Watchers**: built-in `nan`, `stalled`, `finished`, and `crashed` detectors plus executable script watchers (stdin JSON in, alert JSON out — no DSL), dispatching to `eventsd`, `ntfy`, or webhooks.
- **Phone / laptop access**: `runsd` binds to `127.0.0.1:4730`; expose privately over HTTPS on your tailnet with `tailscale serve --bg http://127.0.0.1:4730`.

<details>
<summary>Build from source &amp; architecture</summary>

Requires Rust (edition 2024) and Node 22 + `pnpm` for the embedded Web UI:

```sh
git clone https://github.com/Tetraslam/runs.git && cd runs
(cd web && pnpm install && pnpm run build)
./scripts/fetch-opentui.sh
cargo build --release --bin runs --bin runsd
```

For headless servers (`--no-default-features` skips Web UI and OpenTUI):

```sh
cargo build --release -p runs-daemon --no-default-features
cargo build --release -p runs-cli --no-default-features
```

See [SPEC.md](SPEC.md) for the HTTP/SSE API, plugin protocol, and workspace layout. Run `./scripts/check` for the full verification suite.

</details>

## License

[MIT](LICENSE)
