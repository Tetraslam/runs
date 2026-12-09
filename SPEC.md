# runs — Architecture & Specification

A local-first, zero-SDK, agent-native cockpit for ML and RL training runs across local machines, Modal, SSH/Tailscale nodes, S3/Tigris, and custom compute backends.

## Design principles

1. **Files are the contract.** No required logging SDK, no hosted service, no vendor lock-in. Any directory containing `metrics.jsonl`, `metrics.parquet`, or `config.json` is a valid run.
2. **Daemon owns state; UIs are thin clients.** One local Rust daemon (`runsd`, `127.0.0.1:4730`) handles discovery, incremental syncing, indexing, Parquet compaction, watchers, and alert dispatch. All future UIs (OpenTUI, OpenCode sidebar widget, web UI, `rune` desktop app) read the exact same frozen HTTP + SSE contract.
3. **Never interfere with training or desktop.** `runsd` runs read-only against remote/local run directories (except explicit `runs compact`), caps its memory/priority via systemd, never bulk-downloads checkpoints, and isolates per-source failures with circuit breakers and exponential backoff.
4. **Watchers are real code, never a DSL.** Universal detectors (`nan`, `stalled`, `finished`, `crashed`) are built into Rust. Custom logic is any executable script speaking JSON on `stdin`/`stdout`.
5. **Agent-first ergonomics.** Every CLI command supports `--json`, works offline on local directories without the daemon, and provides compact diffs, downsampled series, SQL over metadata, and auto-generated `ffmpeg` contact sheets for videos.

---

## 1. On-Disk Run Contract

A **run** is any directory containing at least one of:
- `metrics.jsonl` — append-only NDJSON, one object per logged step. Non-standard Python floats (`NaN`, `Infinity`, `-Infinity`) are accepted and flagged rather than failing to parse.
- `metrics.parquet` — columnar Parquet file (written directly or produced by `runs compact`).
- `config.json` (or `config.yaml` / `config.toml`) — hyperparameters / `tyro` dataclass snapshot.

Optional recognized files:
- `meta.json` — `{name, tags, notes, git_sha, git_dirty, argv, host, gpu, pid, started_at, ended_at, status}`
- `sys.jsonl` — optional system telemetry (`gpu_util`, `gpu_mem_mb`, `cpu_pct`, `ram_mb`).
- **Artifacts** (indexed as metadata only, fetched on demand):
  - Checkpoints: `*.pt`, `*.pth`, `*.safetensors`, `*.ckpt`, `*.onnx`, `*.gguf` (step inferred from digits in filename, e.g. `policy-4800.pt` -> `4800`).
  - Media: `*.mp4`, `*.webm`, `*.gif`, `*.png`, `*.jpg`, `*.jpeg`, `*.webp`, `*.wav`, `*.mp3`.
  - Evals / tables: `ratings.json`, `*eval*.json*`, `*.csv`, `*.parquet` (other than `metrics.parquet`).

### Canonical Identity
- **URI**: `<scheme>://<source-name>/<relpath>` (e.g. `local://athanor/mini2-clean`, `modal://rally-runs/mini2-league`, `ssh://homelab/exp-01`, `s3://bucket/runs/exp-01`).
- **ID**: `<source-name>/<relpath>` (e.g. `rally-runs/mini2-league`). CLI resolves exact ID, full URI, local filesystem path, or unique suffix (`mini2-clean`).

### Step Column, Deduplication, and Restarts
- Step column auto-detection priority: explicit config override -> `step` -> `update` -> `epoch` -> `iter` -> `global_step` -> implicit 0-based line index.
- **Last-write-wins per step**: if a resumed or preempted run re-emits earlier steps, the later line replaces the earlier step in derived views/Parquet while the raw `metrics.jsonl` remains untouched.
- **Restart markers**: whenever `step <= prev_step` in raw file order, a `RestartMarker { line_no, prev_step, next_step }` is recorded.

---

## 2. Source Adapter Boundary (`Source` trait)

Configured in `~/.config/runs/config.toml`:

```toml
[daemon]
bind = "127.0.0.1:4730"
# cache_dir defaults to ~/.local/share/runs

[[sources]]
name = "athanor"
kind = "local"
path = "~/Programming/athanor/out/rally/runs"

[[sources]]
name = "rally-modal"
kind = "modal"
volume = "rally-runs"
app = "rally"
poll_secs = 20

[[sources]]
name = "homelab"
kind = "ssh"
host = "homelab"
path = "~/runs"
poll_secs = 15

[[sources]]
name = "tigris"
kind = "s3"
bucket = "my-runs"
prefix = "runs/"
endpoint = "https://t3.storage.dev"
region = "auto"
poll_secs = 30

[[sources]]
name = "slurm"
kind = "plugin"
command = "runs-source-slurm"
args = ["--partition", "gpu"]
poll_secs = 30
```

### Trait Methods
1. `discover() -> Result<Vec<DiscoveredRun>>`: list runs, live status (`running | stopped | failed | unknown`), external URL, and file inventory (`relpath`, `size`, `mtime`).
2. `read_range(run_relpath, file_relpath, offset) -> Result<RangeChunk>`: incremental byte-range read starting at `offset` (local `seek`, SSH multiplexed `ControlMaster` + `tail -c`, S3/Tigris HTTP `Range` via `object_store`, Modal size/mtime check + volume fetch only when grown).
3. `fetch_artifact(run_relpath, file_relpath, dest) -> Result<()>`
4. Optional `logs(run_relpath, tail_lines) -> Result<String>` and `stop(run_relpath) -> Result<()>`.

### External Plugin Protocol (JSON-RPC over stdio)
Each request is one newline-terminated JSON object on `stdin`; response is one newline-terminated JSON object on `stdout`:
- Request: `{"id": 1, "method": "discover" | "read_range" | "fetch_artifact" | "logs" | "stop", "params": {...}}`
- Response: `{"id": 1, "result": ...}` or `{"id": 1, "error": "message"}`
- `read_range` returns `{"data_base64": "...", "new_offset": 1234, "truncated": false}`.

---

## 3. Local Daemon (`runsd`) & Storage

- Runs on `127.0.0.1:4730` as a single writer (`systemd/runsd.service`: `Nice=10`, `MemoryHigh=512M`, `MemoryMax=1G`).
- **SQLite (`index.db`, WAL + FTS5)**:
  - `runs` — metadata, URI, status, external URL, step column, last step, row count, restarts JSON, sync timestamps, last error.
  - `configs` — flattened dot-key hyperparameters (`run_id`, `key`, `val_text`, `val_num`) + `runs_fts` FTS5 index across run ID/name/source/config text.
  - `latest_metrics` — `(run_id, metric, last_step, last_val, min_val, max_val, ema_val, has_nan)` so list/sidebar queries never scan metric histories.
  - `artifacts` — `(run_id, relpath, kind, size, mtime, inferred_step, cached_path)`.
  - `alerts` — `(id, run_id, watcher, severity, dedupe_key, message, step, created_at, acked)`.
  - `sync_state` — `(run_id, relpath, remote_size, remote_mtime, local_offset)`.
- **Local Cache (`cache/<safe_run_id>/`)**:
  - `metrics.jsonl` — incrementally synced tail.
  - `metrics.parquet` — ZSTD-compressed compacted Parquet (deduped by step), readable by both `runsd` and `polars`.
  - `artifacts/` — on-demand downloaded files + cached `ffmpeg` contact sheets (`*.sheet.png`).

---

## 4. Watchers & Alert Sinks

### Built-in Rust Detectors
Configured globally or per source in `config.toml`:
- `nan = true` — alerts on any `NaN`/`Inf` metric value.
- `stalled_secs = 900` — alerts if a `running` run has no new steps for N seconds.
- `on_finish = true` — alerts on `running -> stopped`.
- `on_crash = true` — alerts on `running -> failed`.

### Custom Script Watchers
```toml
[[watchers]]
name = "spread-guard"
command = "~/.config/runs/watchers/check_rally.py"
source = "rally-modal"      # optional filter
timeout_secs = 5
debounce_secs = 30
allow_stop = false
```
Daemon writes one JSON object to script `stdin`:
```json
{
  "event": "metrics",
  "run": { "id": "...", "status": "running", "last_step": 1200, "config": {} },
  "new_rows": [{ "step": 1200, "spread": 2.4, "loss": 0.12 }],
  "latest": { "spread": { "last_val": 2.4, "min_val": 0.2, "max_val": 2.4 } }
}
```
Script emits zero or more JSON lines on `stdout`:
```json
{"alert": "spread blew up to 2.40", "severity": "crit", "dedupe_key": "spread", "stop": false}
```

### Alert Sinks
- `eventsd`: HTTP `POST http://127.0.0.1:4731/emit` with `{"topic": "runs.<event>", "source": "runsd", "data": {...}}` (wakes OpenCode native automations with zero polling).
- `ntfy`: shells out to `notify` CLI or direct HTTP POST to an ntfy topic URL.
- `webhook`: HTTP POST JSON to any URL.

---

## 5. Frozen HTTP + SSE Contract (`127.0.0.1:4730`)

All future UIs (OpenTUI, OpenCode sidebar plugin, Web UI, `rune`) consume this API:
- `GET /api/health`
- `GET /api/sources`
- `POST /api/sources/{name}/sync`
- `GET /api/runs?source=&status=&q=&limit=`
- `GET /api/runs/{id}` (URL-encoded ID)
- `GET /api/runs/{id}/series?metrics=loss,reward&points=200&from=&to=` (server-side LTTB downsampled `[[step, val], ...]`)
- `GET /api/diff?runs=id1,id2&step=`
- `GET /api/runs/{id}/artifacts/{*path}` (`?sheet=1` returns cached ffmpeg contact sheet PNG)
- `GET /api/runs/{id}/logs?tail=100`
- `POST /api/runs/{id}/stop`
- `GET /api/alerts?unacked=1`
- `POST /api/alerts/{id}/ack`
- `POST /api/sql` (`{"query": "SELECT ..."}`, read-only SQLite)
- `GET /api/events` (SSE stream: `run.updated`, `metrics.appended`, `alert.fired`, `source.synced`)

---

## 6. Deferred (Phase 2 — After Core is Proven)

- `crates/runs-tui` on OpenTUI (`opentui` Rust crate)
- OpenCode sidebar plugin (collapsible `▼ Runs` live sparkline with `←`/`→` cycling, consuming `/api/runs`, `/api/runs/{id}/series`, `/api/events`)
- Optional embedded Web UI / `rune` native app
