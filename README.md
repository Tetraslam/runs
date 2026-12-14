# runs

[![CI](https://github.com/Tetraslam/runs/actions/workflows/ci.yml/badge.svg)](https://github.com/Tetraslam/runs/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Local-first, zero-SDK cockpit for ML and RL training runs, written in Rust. Point it at any directory with `metrics.jsonl`, `metrics.parquet`, or `config.json` across local disks, Modal volumes, SSH/Tailscale, AWS S3 / Tigris, or custom JSON-RPC plugins.

![runs tui Retina multi-run charts](docs/screenshots/tui-charts.png)

## Surfaces

One local daemon (`runsd` on `127.0.0.1:4730`) drives everything:

- **Terminal UI (`runs tui`)** — 1:1 Retina Kitty charts, Braille fallback, config diff, and live side-by-side `.mp4` rollout video playback inside Ghostty/Kitty/WezTerm:

  ![runs tui live side-by-side video playback](docs/screenshots/tui-video.png)

- **OpenCode plugin (`plugins/opencode`)** — `/runs` panel and opt-in sidebar chart (`/runs on`, off by default):

  <img alt="OpenCode sidebar Runs chart widget" src="docs/screenshots/opencode-sidebar.png" width="360">

- **CLI (`runs`)** — `--json` everywhere, works offline on local run directories, includes [`skill/runs/SKILL.md`](skill/runs/SKILL.md) for coding agents.
- **Web UI (`runs ui`)** — embedded in `runsd` with Tufte light/dark charts, GPU telemetry (`sys.jsonl`), diff, SQL, and synced side-by-side video.

  <details>
  <summary>Web UI screenshots</summary>

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/web-charts-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/web-charts-light.png">
    <img alt="runs web UI" src="docs/screenshots/web-charts-light.png">
  </picture>

  ![runs web UI Compare Media](docs/screenshots/web-media-compare.png)

  </details>

## Install

Prebuilt binaries for macOS (Apple Silicon) and Linux (`x86_64`, `aarch64`). Using `curl` avoids macOS Gatekeeper quarantine (`ffmpeg` optional, for video & contact sheets):

```sh
# macOS (Apple Silicon)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-aarch64-apple-darwin.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-aarch64-apple-darwin/runs runs-v0.1.0-aarch64-apple-darwin/runsd ~/.local/bin/

# Linux (x86_64)
curl -fsSL https://github.com/Tetraslam/runs/releases/download/v0.1.0/runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz | tar -xz
mkdir -p ~/.local/bin && install -m 755 runs-v0.1.0-x86_64-unknown-linux-gnu/runs runs-v0.1.0-x86_64-unknown-linux-gnu/runsd ~/.local/bin/

# Linux (aarch64; published from the release after v0.1.0)
TAG=$(curl -fsSL https://api.github.com/repos/Tetraslam/runs/releases/latest | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p')
curl -fsSL "https://github.com/Tetraslam/runs/releases/download/$TAG/runs-$TAG-aarch64-unknown-linux-gnu.tar.gz" | tar -xz
mkdir -p ~/.local/bin && install -m 755 "runs-$TAG-aarch64-unknown-linux-gnu/runs" "runs-$TAG-aarch64-unknown-linux-gnu/runsd" ~/.local/bin/
```

Update in place with `runs update` (`--check` to only look). It verifies the release's `SHA256SUMS`, swaps `runs` and `runsd` atomically (keeping `*.old` backups, rolling back on failure), and restarts a systemd or launchd `runsd` that runs the replaced binary.

```sh
runs init && runsd &
runs tui        # or `runs ui`
```

## CLI

```sh
runs ls --status running                        # list runs (`runs --json ...` for scripts/agents)
runs show ./path/to/run                         # metrics, config, artifacts (works offline too)
runs series run-a loss,reward --spark           # terminal sparklines (`--sys` for sys.jsonl GPU)
runs trend run-a -t 'loss<0.1'                  # improving/plateau/worsening per metric + ETAs
runs diff run-a:4800 run-b                      # config diff + step-matched metric deltas
runs media run-a rollout.mp4 --sheet            # cached ffmpeg contact sheet PNG
runs sql "SELECT id, last_step FROM runs LIMIT 10"
```

## Storage, contract & alerts

- **Zero-SDK files**: `metrics.jsonl` (or `metrics.parquet`), `config.json`/`.toml`/`.yaml`, optional `meta.json` & `sys.jsonl`, and any `.mp4`/`.png` artifacts. Optional zero-dep Python writer in [`python/runs_log`](python/runs_log).
- **Backends**: `local` (`inotify`/`FSEvents`), `modal` (Modal volumes), `ssh` (OpenSSH `ControlMaster`), `s3` (AWS S3 & Tigris byte-range tailing), and stdio JSON-RPC `plugin`.
- **Alerts & Tailscale**: built-in (`nan`, `stalled`, `finished`, `crashed`) + executable script watchers to `eventsd`, `ntfy`, or webhooks. Private HTTPS from your phone via `tailscale serve --bg http://127.0.0.1:4730`.

<details>
<summary>Build from source &amp; spec</summary>

```sh
git clone https://github.com/Tetraslam/runs.git && cd runs
(cd web && pnpm install && pnpm run build)
./scripts/fetch-opentui.sh
cargo build --release --bin runs --bin runsd    # add `--no-default-features` per crate for headless
```

Full architecture, config schema, and API contract: [SPEC.md](SPEC.md). License: [MIT](LICENSE).

</details>
