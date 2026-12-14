---
name: runs
description: Inspect, compare, monitor, and log ML/RL training runs with the `runs` CLI and `runsd` daemon. Use when checking training metrics, comparing two runs' configs or curves, inspecting rollout videos via contact sheets, querying run history with SQL, managing alerts/watchers, or logging metrics from Python without an SDK.
---

# runs

Local-first, zero-SDK cockpit for ML and RL training runs across local directories, Modal volumes, SSH/Tailscale hosts, S3/Tigris buckets, and JSON-RPC plugins. Files are the contract (`metrics.jsonl`, `metrics.parquet`, `config.json`, `meta.json`, `sys.jsonl`, and any `.mp4`/`.png` artifacts).

Daemon listens on `http://127.0.0.1:4730` by default (override with `--daemon` or `RUNS_DAEMON`). Most read commands also work offline directly on a local run directory path (`runs show ./path/to/run`).

## Core commands

Pass `--json` before the subcommand (`runs --json ...`) for machine-readable output.

```sh
# List runs (filter by source, status, or FTS query)
runs ls
runs ls --source athanor --status running
runs ls --query "mini2"

# Inspect a run's latest metrics, config, artifacts, and alerts
runs show <run-id-or-local-dir>

# Downsampled metric curves (add --spark for terminal sparklines, --sys for sys.jsonl GPU telemetry)
runs series <run-id> loss,reward --points 80 --spark
runs series <run-id> --sys --spark

# Is it still learning? Per-metric state (improving / plateau / worsening / diverged / rising / falling)
# from a linear fit over the last 25% of steps, with noise, best value, steps/s, progress vs the config's
# step budget (total_steps, max_steps, ...), and extrapolated ETAs to target levels.
runs trend <run-id> -t 'loss<0.1' -t 'reward>=200'
runs trend <run-id> loss,kl --window 0.1 --goal kl=min --total 50000

# Compare config differences and metric deltas between two runs (optional :step pin)
runs diff <run-a> <run-b>
runs diff mini2-league:4800 mini2-clean

# Tail live metrics
runs tail <run-id> -n 20 -f

# Inspect media artifacts (use --sheet to generate a cached ffmpeg contact sheet for .mp4 files)
runs media <run-id>
runs media <run-id> watch-2000-self.mp4 --sheet

# Read-only SQL over index.db (tables: runs, configs, latest_metrics, artifacts, alerts)
runs sql "SELECT id, status, last_step FROM runs ORDER BY updated_at DESC LIMIT 10"

# Force sync, check alerts, compact metrics.jsonl -> ZSTD Parquet, or open UIs
runs sync
runs alerts
runs alerts --ack <alert-id>
runs compact <run-id>
runs tui
runs ui

# Update runs + runsd from GitHub releases (checksum-verified, atomic, restarts runsd)
runs update --check
runs update                      # --version v0.2.0 to pin, --no-restart to leave runsd alone
```

## Agent workflows

- **Diagnose a training run**: start with `runs show <id>` and `runs series <id> --spark` (plus `--sys` if checking GPU utilization or memory).
- **Decide whether to keep a run going**: `runs trend <id>` ends with a one-line `summary:` grouping metrics by state; a plateaued eval metric or a `worsening`/`diverged` loss is the signal to stop or intervene. Add `-t 'metric<level>'` for an ETA.
- **Inspect rollout videos without playing them**: run `runs media <id> <file.mp4> --sheet` to get a cached PNG contact sheet path, then read the PNG image directly.
- **Compare two experiments**: use `runs diff <run-a> <run-b>` to see every config key that changed alongside metric deltas at matching steps.
- **Watch for regressions**: configure built-in (`nan`, `stalled`, `finished`, `crashed`) or custom executable script watchers in `~/.config/runs/config.toml` that emit to `eventsd`, `ntfy`, or webhooks.
- **Zero-dep Python logging**: copy or import `python/runs_log` (`RunWriter`) to write `config.json`, `meta.json`, `metrics.jsonl`, and background `nvidia-smi` `sys.jsonl` with no external dependencies.
