pub mod config;
pub mod diff;
pub mod downsample;
pub mod jsonl;
pub mod media;
pub mod model;
pub mod parquet_io;
pub mod store;
pub mod trend;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use jsonl::{MetricTable, parse_and_flatten_config, parse_jsonl_file};
use model::{
    ArtifactKind, ArtifactRecord, RunDetail, RunRecord, RunStatus, infer_artifact_kind,
    infer_step_from_name,
};
use parquet_io::read_metrics_parquet;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// Load a local run directory directly without a daemon (offline CLI fallback).
pub fn load_local_run_dir(
    dir: &Path,
    step_col_override: Option<&str>,
) -> Result<(RunDetail, MetricTable)> {
    let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let name = canon
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("run")
        .to_string();

    let jsonl_path = canon.join("metrics.jsonl");
    let pq_path = canon.join("metrics.parquet");

    let table = if jsonl_path.exists() {
        parse_jsonl_file(&jsonl_path, step_col_override)?
    } else if pq_path.exists() {
        read_metrics_parquet(&pq_path, step_col_override)?
    } else {
        MetricTable::default()
    };

    let mut config = BTreeMap::new();
    for cand in ["config.json", "config.yaml", "config.yml", "config.toml"] {
        let p = canon.join(cand);
        if p.exists()
            && let Ok(bytes) = std::fs::read(&p)
            && let Ok(parsed) = parse_and_flatten_config(cand, &bytes)
        {
            config = parsed;
            break;
        }
    }

    let mut artifacts = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&canon) {
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let relpath = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            let kind = infer_artifact_kind(&relpath);
            let inferred_step = infer_step_from_name(&relpath);
            artifacts.push(ArtifactRecord {
                relpath,
                kind,
                size,
                mtime,
                inferred_step,
                cached_path: Some(path.to_string_lossy().into_owned()),
            });
        }
    }
    artifacts.sort_by(|a, b| a.relpath.cmp(&b.relpath));

    let status = detect_local_status(&canon);
    let updated_at: Option<DateTime<Utc>> = artifacts
        .iter()
        .filter(|a| a.kind == ArtifactKind::Metrics)
        .filter_map(|a| a.mtime)
        .max()
        .and_then(|ts| DateTime::from_timestamp(ts, 0));

    let run = RunRecord {
        id: format!("local/{name}"),
        source: "local".to_string(),
        name: name.clone(),
        relpath: canon.to_string_lossy().into_owned(),
        uri: format!("local://{}", canon.display()),
        status,
        external_url: None,
        step_col: table.step_col.clone(),
        last_step: table.last_step(),
        row_count: table.rows.len(),
        restarts: table.restarts.clone(),
        started_at: None,
        updated_at,
        last_sync_at: Some(Utc::now()),
        last_error: None,
        latest_metrics: table.summaries.clone(),
    };

    Ok((
        RunDetail {
            run,
            config,
            artifacts,
            alerts: Vec::new(),
        },
        table,
    ))
}

fn pid_is_alive(pid: u64) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new("/proc").join(pid.to_string()).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

pub fn detect_local_status(dir: &Path) -> RunStatus {
    let meta_path = dir.join("meta.json");
    if let Ok(raw) = std::fs::read_to_string(&meta_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(status) = val.get("status").and_then(|s| s.as_str()) {
            return RunStatus::parse(status);
        }
        if let Some(pid) = val.get("pid").and_then(|p| p.as_u64()) {
            if pid_is_alive(pid) {
                return RunStatus::Running;
            }
            return RunStatus::Stopped;
        }
    }
    RunStatus::Stopped
}

/// Load optional `sys.jsonl` hardware telemetry (indexed by `elapsed_s`).
pub fn load_sys_metrics(dir: &Path) -> Result<Option<MetricTable>> {
    let path = dir.join("sys.jsonl");
    if !path.exists() {
        return Ok(None);
    }
    let table = parse_jsonl_file(&path, Some("elapsed_s"))?;
    if table.rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(table))
}

/// Load metrics for a run from either its cached `metrics.jsonl` (preferred while live) or `metrics.parquet`.
pub fn load_cached_metrics(
    run_cache_dir: &Path,
    step_col_override: Option<&str>,
) -> Result<MetricTable> {
    let jsonl = run_cache_dir.join("metrics.jsonl");
    let pq = run_cache_dir.join("metrics.parquet");
    if jsonl.exists() && pq.exists() {
        let jm = std::fs::metadata(&jsonl).and_then(|m| m.modified()).ok();
        let pm = std::fs::metadata(&pq).and_then(|m| m.modified()).ok();
        if pm >= jm
            && let Ok(t) = read_metrics_parquet(&pq, step_col_override)
        {
            return Ok(t);
        }
        return parse_jsonl_file(&jsonl, step_col_override)
            .with_context(|| format!("reading {}", jsonl.display()));
    }
    if jsonl.exists() {
        return parse_jsonl_file(&jsonl, step_col_override);
    }
    if pq.exists() {
        return read_metrics_parquet(&pq, step_col_override);
    }
    Ok(MetricTable::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_current_pid_alive_and_zero_dead() {
        assert!(pid_is_alive(u64::from(std::process::id())));
        assert!(!pid_is_alive(0));
    }
}
