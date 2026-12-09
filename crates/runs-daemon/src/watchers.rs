use crate::{DaemonState, RegisteredSource};
use chrono::Utc;
use runs_core::config::{AlertSinkConfig, CustomWatcherConfig, expand_tilde};
use runs_core::jsonl::MetricTable;
use runs_core::model::{AlertRecord, RunRecord, RunStatus, Severity, SseEvent};
use serde::Deserialize;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Deserialize)]
struct WatcherAction {
    alert: String,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    dedupe_key: Option<String>,
    #[serde(default)]
    stop: bool,
}

pub async fn evaluate_watchers(
    state: &Arc<DaemonState>,
    reg: &Arc<RegisteredSource>,
    run: &RunRecord,
    prev_status: Option<RunStatus>,
    table: Option<&MetricTable>,
    new_row_count: usize,
) {
    let bw = &state.config.builtin_watchers;
    let now = Utc::now();

    // Track last step change for stall detection.
    let stalled_secs = {
        let mut tracker = state.last_step_change.lock().unwrap();
        let entry = tracker
            .entry(run.id.clone())
            .or_insert((run.last_step, now));
        if entry.0 != run.last_step {
            *entry = (run.last_step, now);
            0
        } else {
            (now - entry.1).num_seconds().max(0) as u64
        }
    };

    // 1. Built-in: NaN/Inf detector
    if bw.nan
        && let Some(t) = table
    {
        for (metric, sum) in &t.summaries {
            if sum.has_nan {
                fire_alert(
                    state,
                    &run.id,
                    "builtin:nan",
                    Severity::Crit,
                    &format!("nan:{metric}"),
                    &format!("non-finite (NaN/Inf) value in '{metric}' on {}", run.id),
                    Some(sum.last_step),
                    300,
                )
                .await;
            }
        }
    }

    // 2. Built-in: finished / crashed status transitions
    if let Some(prev) = prev_status {
        if prev == RunStatus::Running && run.status == RunStatus::Stopped && bw.on_finish {
            fire_alert(
                state,
                &run.id,
                "builtin:finished",
                Severity::Info,
                "finished",
                &format!(
                    "run {} finished at {} {}",
                    run.id,
                    run.step_col,
                    run.last_step
                        .map(|s| format!("{s:.0}"))
                        .unwrap_or_else(|| "?".into())
                ),
                run.last_step,
                300,
            )
            .await;
        } else if prev == RunStatus::Running && run.status == RunStatus::Failed && bw.on_crash {
            fire_alert(
                state,
                &run.id,
                "builtin:crashed",
                Severity::Crit,
                "crashed",
                &format!("run {} crashed/failed", run.id),
                run.last_step,
                300,
            )
            .await;
        }
    }

    // 3. Built-in: stalled detector
    if bw.stalled_secs > 0 && run.status == RunStatus::Running && stalled_secs >= bw.stalled_secs {
        fire_alert(
            state,
            &run.id,
            "builtin:stalled",
            Severity::Warn,
            "stalled",
            &format!(
                "run {} stalled: no new steps for {}s (stuck at {:?})",
                run.id, stalled_secs, run.last_step
            ),
            run.last_step,
            bw.stalled_secs as i64,
        )
        .await;
    }

    // 4. Custom executable watchers
    let status_changed = prev_status.is_some() && prev_status != Some(run.status);
    if !status_changed && new_row_count == 0 {
        return;
    }

    let event_kind = if status_changed { "status" } else { "metrics" };
    for w in &state.config.watchers {
        if let Some(src_filter) = &w.source
            && src_filter != &run.source
        {
            continue;
        }
        // Debounce per (watcher, run_id).
        {
            let mut db = state.watcher_debounce.lock().unwrap();
            let key = (w.name.clone(), run.id.clone());
            if let Some(&last) = db.get(&key)
                && (now - last).num_seconds() < w.debounce_secs as i64
                && !status_changed
            {
                continue;
            }
            db.insert(key, now);
        }

        let payload = build_watcher_payload(state, run, event_kind, table, new_row_count);
        run_custom_watcher(state, reg, w, run, &payload).await;
    }
}

fn build_watcher_payload(
    state: &Arc<DaemonState>,
    run: &RunRecord,
    event_kind: &str,
    table: Option<&MetricTable>,
    new_row_count: usize,
) -> Value {
    let config = {
        let store = state.store.lock().unwrap();
        store.load_config(&run.id).unwrap_or_default()
    };
    let new_rows: Vec<Value> = if let Some(t) = table {
        let take = new_row_count.clamp(1, 50);
        let start = t.rows.len().saturating_sub(take);
        t.rows[start..]
            .iter()
            .map(|r| {
                let mut m = serde_json::Map::new();
                m.insert(run.step_col.clone(), json!(r.step));
                for (k, &v) in &r.metrics {
                    m.insert(
                        k.clone(),
                        if v.is_finite() { json!(v) } else { json!(null) },
                    );
                }
                Value::Object(m)
            })
            .collect()
    } else {
        Vec::new()
    };

    json!({
        "event": event_kind,
        "run": {
            "id": run.id,
            "source": run.source,
            "name": run.name,
            "uri": run.uri,
            "status": run.status,
            "step_col": run.step_col,
            "last_step": run.last_step,
            "row_count": run.row_count,
            "config": config,
        },
        "new_rows": new_rows,
        "latest": run.latest_metrics,
    })
}

async fn run_custom_watcher(
    state: &Arc<DaemonState>,
    reg: &Arc<RegisteredSource>,
    w: &CustomWatcherConfig,
    run: &RunRecord,
    payload: &Value,
) {
    let cmd_path = expand_tilde(&w.command);
    let mut child = match Command::new(&cmd_path)
        .args(&w.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(watcher = %w.name, error = %e, "failed to spawn custom watcher");
            return;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        if let Ok(bytes) = serde_json::to_vec(payload) {
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.write_all(b"\n").await;
        }
        let _ = stdin.shutdown().await;
    }

    let Some(stdout) = child.stdout.take() else {
        return;
    };
    let mut lines = BufReader::new(stdout).lines();
    let timeout = std::time::Duration::from_secs(w.timeout_secs.max(1));

    let read_res = tokio::time::timeout(timeout, async {
        let mut actions = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Ok(act) = serde_json::from_str::<WatcherAction>(t) {
                actions.push(act);
            }
        }
        let _ = child.wait().await;
        actions
    })
    .await;

    let Ok(actions) = read_res else {
        tracing::warn!(watcher = %w.name, run = %run.id, "custom watcher timed out");
        let _ = child.kill().await;
        return;
    };

    for act in actions {
        let sev = act
            .severity
            .as_deref()
            .map(Severity::parse)
            .unwrap_or(Severity::Warn);
        let dedupe = act.dedupe_key.unwrap_or_else(|| w.name.clone());
        fire_alert(
            state,
            &run.id,
            &w.name,
            sev,
            &dedupe,
            &act.alert,
            run.last_step,
            w.debounce_secs.max(30) as i64,
        )
        .await;

        if act.stop && w.allow_stop {
            tracing::warn!(watcher = %w.name, run = %run.id, "watcher requested run stop");
            if let Err(e) = reg.source.stop(&run.relpath).await {
                tracing::error!(run = %run.id, error = %e, "watcher stop failed");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn fire_alert(
    state: &Arc<DaemonState>,
    run_id: &str,
    watcher: &str,
    severity: Severity,
    dedupe_key: &str,
    message: &str,
    step: Option<f64>,
    dedupe_window_secs: i64,
) {
    let inserted = {
        let store = state.store.lock().unwrap();
        store
            .insert_alert_deduped(
                run_id,
                watcher,
                severity,
                dedupe_key,
                message,
                step,
                dedupe_window_secs,
            )
            .ok()
            .flatten()
    };

    let Some(alert) = inserted else {
        return;
    };

    state.emit(SseEvent::AlertFired {
        alert: alert.clone(),
    });
    dispatch_sinks(state, &alert).await;
}

async fn dispatch_sinks(state: &Arc<DaemonState>, alert: &AlertRecord) {
    for sink in &state.config.sinks {
        match sink {
            AlertSinkConfig::Eventsd { url } => {
                let topic = match alert.watcher.as_str() {
                    "builtin:finished" => "runs.finished",
                    "builtin:crashed" => "runs.crashed",
                    "builtin:stalled" => "runs.stalled",
                    "builtin:nan" => "runs.nan",
                    _ => "runs.alert",
                };
                let body = json!({
                    "topic": topic,
                    "source": "runsd",
                    "data": alert,
                });
                if let Err(e) = state.http.post(url).json(&body).send().await {
                    tracing::warn!(url = %url, error = %e, "eventsd sink failed");
                }
            }
            AlertSinkConfig::Ntfy { url, command } => {
                if let Some(u) = url {
                    let _ = state
                        .http
                        .post(u)
                        .header(
                            "Title",
                            format!("runs: {} ({})", alert.run_id, alert.watcher),
                        )
                        .body(alert.message.clone())
                        .send()
                        .await;
                } else {
                    let _ = Command::new(command)
                        .args([&format!("runs: {}", alert.run_id), &alert.message])
                        .status()
                        .await;
                }
            }
            AlertSinkConfig::Webhook { url } => {
                if let Err(e) = state.http.post(url).json(alert).send().await {
                    tracing::warn!(url = %url, error = %e, "webhook sink failed");
                }
            }
        }
    }
}
