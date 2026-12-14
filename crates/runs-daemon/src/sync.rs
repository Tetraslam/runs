use crate::watchers;
use crate::{DaemonState, RegisteredSource};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use notify::{EventKind, RecursiveMode, Watcher};
use runs_core::jsonl::{parse_and_flatten_config, parse_jsonl_file};
use runs_core::model::{
    ArtifactKind, ArtifactRecord, RunRecord, RunStatus, SseEvent, infer_artifact_kind,
    infer_step_from_name,
};
use runs_core::parquet_io::write_metrics_parquet;
use runs_core::store::SyncState;
use runs_sources::DiscoveredRun;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const MAX_FAILURE_BACKOFF_SECS: u64 = 1800;

fn failure_backoff(base_poll: Duration, consecutive_failures: u32) -> Duration {
    if consecutive_failures == 0 {
        return base_poll;
    }
    let base_secs = base_poll.as_secs().max(1);
    let cap_secs = MAX_FAILURE_BACKOFF_SECS.max(base_secs);
    let mult = 2u64.saturating_pow(consecutive_failures.min(10));
    Duration::from_secs(base_secs.saturating_mul(mult).min(cap_secs))
}

fn should_warn_failure(consecutive_failures: u32, error_changed: bool) -> bool {
    consecutive_failures <= 3 || error_changed || consecutive_failures.is_multiple_of(10)
}

fn opt_f64_eq(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.to_bits() == y.to_bits(),
        (None, None) => true,
        _ => false,
    }
}

/// True when any persisted `runs` column (excluding `last_sync_at`) differs from `prev`,
/// respecting `Store::upsert_run`'s `COALESCE` semantics for optional columns.
fn run_metadata_changed(prev: &RunRecord, next: &RunRecord) -> bool {
    let eff_external_url = next.external_url.as_ref().or(prev.external_url.as_ref());
    let eff_last_step = next.last_step.or(prev.last_step);
    let eff_started_at = next.started_at.or(prev.started_at);
    let eff_updated_at = next.updated_at.or(prev.updated_at);

    prev.source != next.source
        || prev.name != next.name
        || prev.relpath != next.relpath
        || prev.uri != next.uri
        || prev.status != next.status
        || eff_external_url != prev.external_url.as_ref()
        || prev.step_col != next.step_col
        || !opt_f64_eq(eff_last_step, prev.last_step)
        || prev.row_count != next.row_count
        || prev.restarts != next.restarts
        || eff_started_at != prev.started_at
        || eff_updated_at != prev.updated_at
        || prev.last_error != next.last_error
        || prev.last_sync_at.is_none()
}

fn artifact_key(a: &ArtifactRecord) -> (&str, &'static str, u64, Option<i64>, Option<i64>) {
    (
        a.relpath.as_str(),
        a.kind.as_str(),
        a.size,
        a.mtime,
        a.inferred_step,
    )
}

/// True when discovered artifact metadata differs from what is already stored (ignoring local
/// daemon-managed `cached_path`).
fn artifacts_changed(existing: &[ArtifactRecord], incoming: &[ArtifactRecord]) -> bool {
    if existing.len() != incoming.len() {
        return true;
    }
    let mut a: Vec<_> = existing.iter().map(artifact_key).collect();
    let mut b: Vec<_> = incoming.iter().map(artifact_key).collect();
    a.sort_unstable();
    b.sort_unstable();
    a != b
}

pub fn spawn_sync_loops(state: Arc<DaemonState>) {
    for reg in state.sources.values().cloned() {
        let st = state.clone();
        tokio::spawn(async move {
            source_loop(st, reg).await;
        });
    }
}

async fn source_loop(state: Arc<DaemonState>, reg: Arc<RegisteredSource>) {
    let base_poll =
        Duration::from_secs(reg.config.poll_secs(state.config.daemon.default_poll_secs));

    // Optional inotify wake channel for local sources so new metric lines show up immediately.
    let (wake_tx, mut wake_rx) = mpsc::channel::<()>(8);
    let _watcher = reg.source.local_root().and_then(|root| {
        if !root.exists() {
            return None;
        }
        let tx = wake_tx.clone();
        let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res
                && matches!(ev.kind, EventKind::Modify(_) | EventKind::Create(_))
            {
                let _ = tx.try_send(());
            }
        })
        .ok()?;
        w.watch(&root, RecursiveMode::Recursive).ok()?;
        Some(w)
    });

    let mut consecutive_failures: u32 = 0;
    let mut last_error: Option<String> = None;

    loop {
        match sync_one_source(&state, &reg).await {
            Ok(count) => {
                consecutive_failures = 0;
                last_error = None;
                let mut h = reg.health.write().await;
                h.ok = true;
                h.run_count = count;
                h.last_sync_at = Some(Utc::now());
                h.consecutive_failures = 0;
                h.last_error = None;
                drop(h);
                state.emit(SseEvent::SourceSynced {
                    source: reg.config.name().to_string(),
                    run_count: count,
                    ok: true,
                });
            }
            Err(e) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                let err_chain = format!("{e:#}");
                let error_changed = last_error.as_deref() != Some(err_chain.as_str());
                last_error = Some(err_chain.clone());
                if should_warn_failure(consecutive_failures, error_changed) {
                    tracing::warn!(
                        source = reg.config.name(),
                        failures = consecutive_failures,
                        error = %err_chain,
                        "source sync failed"
                    );
                } else {
                    tracing::debug!(
                        source = reg.config.name(),
                        failures = consecutive_failures,
                        error = %err_chain,
                        "source sync still failing"
                    );
                }
                let mut h = reg.health.write().await;
                h.ok = false;
                h.consecutive_failures = consecutive_failures;
                h.last_error = Some(err_chain);
                drop(h);
                state.emit(SseEvent::SourceSynced {
                    source: reg.config.name().to_string(),
                    run_count: 0,
                    ok: false,
                });
            }
        }

        // Circuit breaker exponential backoff on failure, capped at 30 minutes.
        let wait = failure_backoff(base_poll, consecutive_failures);

        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            Some(()) = wake_rx.recv() => {
                // Debounce rapid bursts of local file writes.
                tokio::time::sleep(Duration::from_millis(200)).await;
                while wake_rx.try_recv().is_ok() {}
            }
        }
    }
}

pub async fn sync_all(state: &Arc<DaemonState>) -> Result<usize> {
    let mut total = 0;
    for reg in state.sources.values() {
        if let Ok(n) = sync_one_source(state, reg).await {
            total += n;
            let mut h = reg.health.write().await;
            h.ok = true;
            h.run_count = n;
            h.last_sync_at = Some(Utc::now());
            h.consecutive_failures = 0;
            h.last_error = None;
        }
    }
    Ok(total)
}

pub async fn sync_one_source(
    state: &Arc<DaemonState>,
    reg: &Arc<RegisteredSource>,
) -> Result<usize> {
    let _guard = reg.sync_lock.lock().await;
    let discovered = reg.source.discover().await?;
    let count = discovered.len();
    for dr in discovered {
        if let Err(e) = ingest_discovered_run(state, reg, dr).await {
            tracing::warn!(source = reg.config.name(), error = %e, "failed ingesting run");
        }
    }
    let mut h = reg.health.write().await;
    h.ok = true;
    h.run_count = count;
    h.last_sync_at = Some(Utc::now());
    h.consecutive_failures = 0;
    h.last_error = None;
    Ok(count)
}

async fn ingest_discovered_run(
    state: &Arc<DaemonState>,
    reg: &Arc<RegisteredSource>,
    dr: DiscoveredRun,
) -> Result<()> {
    let source_name = reg.config.name();
    let run_id = if dr.relpath == "." || dr.relpath.is_empty() {
        format!("{source_name}/{}", dr.name)
    } else {
        format!("{source_name}/{}", dr.relpath)
    };
    let uri = format!("{}://{}/{}", reg.source.kind(), source_name, dr.relpath);
    let cache_dir = state.run_cache_dir(&run_id);
    tokio::fs::create_dir_all(&cache_dir).await?;

    let prev_run = {
        let store = state.store.lock().unwrap();
        store.get_run(&run_id)?
    };
    let prev_status = prev_run.as_ref().map(|r| r.status);
    let prev_row_count = prev_run.as_ref().map(|r| r.row_count).unwrap_or(0);

    // 1. Sync config file if new or modified.
    for cfg_name in ["config.json", "config.yaml", "config.yml", "config.toml"] {
        if let Some(file) = dr.files.iter().find(|f| f.relpath == cfg_name) {
            let sync_st = {
                let store = state.store.lock().unwrap();
                store.get_sync_state(&run_id, cfg_name)?
            };
            let changed = sync_st
                .as_ref()
                .map(|s| s.remote_size != file.size || s.remote_mtime != file.mtime)
                .unwrap_or(true);
            if changed {
                let chunk = reg.source.read_range(&dr.relpath, cfg_name, 0).await?;
                tokio::fs::write(cache_dir.join(cfg_name), &chunk.data).await?;
                if let Ok(flat) = parse_and_flatten_config(cfg_name, &chunk.data) {
                    let store = state.store.lock().unwrap();
                    // Ensure run row exists before FK insert.
                    if store.get_run(&run_id)?.is_none() {
                        store.upsert_run(&RunRecord {
                            id: run_id.clone(),
                            source: source_name.to_string(),
                            name: dr.name.clone(),
                            relpath: dr.relpath.clone(),
                            uri: uri.clone(),
                            status: dr.status,
                            external_url: dr.external_url.clone(),
                            step_col: "step".to_string(),
                            last_step: None,
                            row_count: 0,
                            restarts: vec![],
                            started_at: None,
                            updated_at: None,
                            last_sync_at: Some(Utc::now()),
                            last_error: None,
                            latest_metrics: Default::default(),
                        })?;
                    }
                    store.replace_configs(&run_id, &flat)?;
                    store.set_sync_state(
                        &run_id,
                        cfg_name,
                        &SyncState {
                            remote_size: file.size,
                            remote_mtime: file.mtime,
                            local_offset: chunk.new_offset,
                        },
                    )?;
                }
            }
            break;
        }
    }

    // 2. Sync metrics.jsonl incrementally (or metrics.parquet if no jsonl).
    let mut metrics_changed = false;
    let jsonl_cache = cache_dir.join("metrics.jsonl");
    if let Some(mfile) = dr.files.iter().find(|f| f.relpath == "metrics.jsonl") {
        let sync_st = {
            let store = state.store.lock().unwrap();
            store.get_sync_state(&run_id, "metrics.jsonl")?
        };
        let local_offset = sync_st.as_ref().map(|s| s.local_offset).unwrap_or(0);
        let needs_fetch = !jsonl_cache.exists()
            || sync_st
                .as_ref()
                .map(|s| s.remote_size != mfile.size || s.remote_mtime != mfile.mtime)
                .unwrap_or(true);

        if needs_fetch {
            let chunk = reg
                .source
                .read_range(&dr.relpath, "metrics.jsonl", local_offset)
                .await
                .with_context(|| format!("reading metrics.jsonl for {run_id}"))?;
            if chunk.truncated || !jsonl_cache.exists() {
                tokio::fs::write(&jsonl_cache, &chunk.data).await?;
                metrics_changed = true;
            } else if !chunk.data.is_empty() {
                append_bytes(&jsonl_cache, &chunk.data)?;
                metrics_changed = true;
            }
            let store = state.store.lock().unwrap();
            store.set_sync_state(
                &run_id,
                "metrics.jsonl",
                &SyncState {
                    remote_size: mfile.size,
                    remote_mtime: mfile.mtime,
                    local_offset: chunk.new_offset,
                },
            )?;
        }
    } else if let Some(pfile) = dr.files.iter().find(|f| f.relpath == "metrics.parquet") {
        let pq_cache = cache_dir.join("metrics.parquet");
        let sync_st = {
            let store = state.store.lock().unwrap();
            store.get_sync_state(&run_id, "metrics.parquet")?
        };
        let needs_fetch = !pq_cache.exists()
            || sync_st
                .as_ref()
                .map(|s| s.remote_size != pfile.size || s.remote_mtime != pfile.mtime)
                .unwrap_or(true);
        if needs_fetch {
            reg.source
                .fetch_artifact(&dr.relpath, "metrics.parquet", &pq_cache)
                .await?;
            metrics_changed = true;
            let store = state.store.lock().unwrap();
            store.set_sync_state(
                &run_id,
                "metrics.parquet",
                &SyncState {
                    remote_size: pfile.size,
                    remote_mtime: pfile.mtime,
                    local_offset: pfile.size,
                },
            )?;
        }
    }

    // 2b. Sync optional sys.jsonl hardware telemetry incrementally.
    if let Some(sfile) = dr.files.iter().find(|f| f.relpath == "sys.jsonl") {
        let sys_cache = cache_dir.join("sys.jsonl");
        let sync_st = {
            let store = state.store.lock().unwrap();
            store.get_sync_state(&run_id, "sys.jsonl")?
        };
        let local_offset = sync_st.as_ref().map(|s| s.local_offset).unwrap_or(0);
        let needs_fetch = !sys_cache.exists()
            || sync_st
                .as_ref()
                .map(|s| s.remote_size != sfile.size || s.remote_mtime != sfile.mtime)
                .unwrap_or(true);
        if needs_fetch
            && let Ok(chunk) = reg
                .source
                .read_range(&dr.relpath, "sys.jsonl", local_offset)
                .await
        {
            if chunk.truncated || !sys_cache.exists() {
                let _ = tokio::fs::write(&sys_cache, &chunk.data).await;
            } else if !chunk.data.is_empty() {
                let _ = append_bytes(&sys_cache, &chunk.data);
            }
            let store = state.store.lock().unwrap();
            let _ = store.set_sync_state(
                &run_id,
                "sys.jsonl",
                &SyncState {
                    remote_size: sfile.size,
                    remote_mtime: sfile.mtime,
                    local_offset: chunk.new_offset,
                },
            );
        }
    }

    // 3. Recompute summaries if metrics changed or run is new.
    let table = if metrics_changed || prev_run.is_none() {
        Some(runs_core::load_cached_metrics(
            &cache_dir,
            reg.config.step_col(),
        )?)
    } else {
        None
    };

    let updated_at = dr
        .files
        .iter()
        .filter(|f| infer_artifact_kind(&f.relpath) == ArtifactKind::Metrics)
        .filter_map(|f| f.mtime)
        .max()
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .or_else(|| prev_run.as_ref().and_then(|r| r.updated_at));

    let (step_col, last_step, row_count, restarts, summaries) = if let Some(t) = &table {
        (
            t.step_col.clone(),
            t.last_step(),
            t.rows.len(),
            t.restarts.clone(),
            Some(&t.summaries),
        )
    } else if let Some(prev) = &prev_run {
        (
            prev.step_col.clone(),
            prev.last_step,
            prev.row_count,
            prev.restarts.clone(),
            None,
        )
    } else {
        ("step".to_string(), None, 0, vec![], None)
    };

    let mut record = RunRecord {
        id: run_id.clone(),
        source: source_name.to_string(),
        name: dr.name.clone(),
        relpath: dr.relpath.clone(),
        uri,
        status: dr.status,
        external_url: dr.external_url.clone(),
        step_col,
        last_step,
        row_count,
        restarts,
        started_at: prev_run.as_ref().and_then(|r| r.started_at),
        updated_at,
        last_sync_at: Some(Utc::now()),
        last_error: None,
        latest_metrics: summaries.cloned().unwrap_or_default(),
    };

    let artifacts: Vec<ArtifactRecord> = dr
        .files
        .iter()
        .map(|f| ArtifactRecord {
            relpath: f.relpath.clone(),
            kind: infer_artifact_kind(&f.relpath),
            size: f.size,
            mtime: f.mtime,
            inferred_step: infer_step_from_name(&f.relpath),
            cached_path: None,
        })
        .collect();

    let run_changed = prev_run
        .as_ref()
        .is_none_or(|prev| metrics_changed || run_metadata_changed(prev, &record));
    if !run_changed && let Some(prev) = &prev_run {
        record.last_sync_at = prev.last_sync_at;
    }

    {
        let store = state.store.lock().unwrap();
        if run_changed {
            store.upsert_run(&record)?;
        }
        if let Some(sums) = summaries {
            store.replace_latest_metrics(&run_id, sums)?;
        }
        let need_artifacts =
            prev_run.is_none() || artifacts_changed(&store.load_artifacts(&run_id)?, &artifacts);
        if need_artifacts {
            store.replace_artifacts(&run_id, &artifacts)?;
        }
        if prev_run.is_none() {
            store.rebuild_fts_for_run(&run_id)?;
        }
    }

    // 4. Auto-compact stopped runs to ZSTD Parquet in cache for fast reads & Polars interop.
    if state.config.daemon.auto_compact && dr.status == RunStatus::Stopped && jsonl_cache.exists() {
        let pq_path = cache_dir.join("metrics.parquet");
        let need_compact = !pq_path.exists()
            || std::fs::metadata(&jsonl_cache)
                .and_then(|m| m.modified())
                .ok()
                > std::fs::metadata(&pq_path).and_then(|m| m.modified()).ok();
        if need_compact {
            let t = if let Some(t) = &table {
                t.clone()
            } else {
                parse_jsonl_file(&jsonl_cache, reg.config.step_col())?
            };
            if !t.rows.is_empty()
                && let Err(e) = write_metrics_parquet(&t, &pq_path)
            {
                tracing::warn!(run = %run_id, error = %e, "auto-compact failed");
            }
        }
    }

    // 5. Emit SSE updates & run built-in + custom watchers.
    if prev_status != Some(dr.status) || metrics_changed {
        state.emit(SseEvent::RunUpdated {
            run_id: run_id.clone(),
            status: dr.status,
            last_step,
        });
    }
    let new_row_count = row_count.saturating_sub(prev_row_count);
    if metrics_changed && new_row_count > 0 {
        state.emit(SseEvent::MetricsAppended {
            run_id: run_id.clone(),
            new_rows: new_row_count,
            last_step,
        });
    }

    watchers::evaluate_watchers(
        state,
        reg,
        &record,
        prev_status,
        table.as_ref(),
        new_row_count,
    )
    .await;

    Ok(())
}

fn append_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    f.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_backoff_grows_exponentially_to_cap() {
        let base = Duration::from_secs(60);
        assert_eq!(failure_backoff(base, 0), Duration::from_secs(60));
        assert_eq!(failure_backoff(base, 1), Duration::from_secs(120));
        assert_eq!(failure_backoff(base, 2), Duration::from_secs(240));
        assert_eq!(failure_backoff(base, 3), Duration::from_secs(480));
        assert_eq!(failure_backoff(base, 4), Duration::from_secs(960));
        assert_eq!(failure_backoff(base, 5), Duration::from_secs(1800));
        assert_eq!(failure_backoff(base, 50), Duration::from_secs(1800));
        // Never polls faster than base_poll even if base_poll exceeds the default cap.
        assert_eq!(
            failure_backoff(Duration::from_secs(3600), 1),
            Duration::from_secs(3600)
        );
    }

    #[test]
    fn failure_warning_rate_limits_identical_repeats() {
        assert!(should_warn_failure(1, true));
        assert!(should_warn_failure(2, false));
        assert!(should_warn_failure(3, false));
        assert!(!should_warn_failure(4, false));
        assert!(should_warn_failure(4, true));
        assert!(!should_warn_failure(9, false));
        assert!(should_warn_failure(10, false));
        assert!(!should_warn_failure(11, false));
        assert!(should_warn_failure(20, false));
    }

    #[test]
    fn artifacts_changed_ignores_order_and_cached_path() {
        let existing = vec![
            ArtifactRecord {
                relpath: "b.pt".into(),
                kind: ArtifactKind::Checkpoint,
                size: 100,
                mtime: Some(10),
                inferred_step: Some(10),
                cached_path: Some("/tmp/cached/b.pt".into()),
            },
            ArtifactRecord {
                relpath: "a.json".into(),
                kind: ArtifactKind::Config,
                size: 20,
                mtime: Some(5),
                inferred_step: None,
                cached_path: None,
            },
        ];
        let incoming_same = vec![
            ArtifactRecord {
                relpath: "a.json".into(),
                kind: ArtifactKind::Config,
                size: 20,
                mtime: Some(5),
                inferred_step: None,
                cached_path: None,
            },
            ArtifactRecord {
                relpath: "b.pt".into(),
                kind: ArtifactKind::Checkpoint,
                size: 100,
                mtime: Some(10),
                inferred_step: Some(10),
                cached_path: None,
            },
        ];
        assert!(!artifacts_changed(&existing, &incoming_same));

        let mut incoming_diff = incoming_same;
        incoming_diff[1].size = 200;
        assert!(artifacts_changed(&existing, &incoming_diff));
    }
}
