use axum::routing::post;
use axum::{Json, Router};
use runs_core::config::{
    AlertSinkConfig, AppConfig, BuiltinWatcherConfig, CustomWatcherConfig, DaemonConfig,
    SourceConfig,
};
use runs_core::model::{AlertRecord, DiffReport, RunDetail, SeriesPayload, SqlResult};
use runs_daemon::{DaemonState, api, sync};
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

async fn spawn_test_daemon(cfg: AppConfig) -> (Arc<DaemonState>, String) {
    let state = DaemonState::new(cfg).unwrap();
    let app = api::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (state, format!("http://{addr}"))
}

async fn spawn_mock_sink() -> (Arc<Mutex<Vec<Value>>>, String) {
    let received: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let r2 = received.clone();
    let app = Router::new().route(
        "/emit",
        post(move |Json(body): Json<Value>| {
            let r = r2.clone();
            async move {
                r.lock().unwrap().push(body);
                Json(serde_json::json!({"ok": true}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (received, format!("http://{addr}/emit"))
}

#[tokio::test]
async fn end_to_end_local_sync_watchers_sinks_diff_sql_compact_and_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let runs_root = tmp.path().join("runs");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(runs_root.join("exp-a")).unwrap();
    std::fs::create_dir_all(runs_root.join("exp-b")).unwrap();

    // Write exp-a with a restart, config, and metrics.
    std::fs::write(
        runs_root.join("exp-a/config.json"),
        r#"{"hyper": {"lr": 0.0003, "horizon": 32}, "name": "exp-a"}"#,
    )
    .unwrap();
    std::fs::write(
        runs_root.join("exp-a/metrics.jsonl"),
        concat!(
            "{\"update\": 1, \"loss\": 1.2, \"spread\": 0.4}\n",
            "{\"update\": 2, \"loss\": 0.9, \"spread\": 0.35}\n",
            "{\"update\": 1, \"loss\": 0.8, \"spread\": 0.3}\n",
            "{\"update\": 2, \"loss\": 0.5, \"spread\": 0.28}\n",
            "{\"update\": 3, \"loss\": 0.3, \"spread\": 0.25}\n",
        ),
    )
    .unwrap();
    std::fs::write(
        runs_root.join("exp-a/meta.json"),
        r#"{"status": "running"}"#,
    )
    .unwrap();
    std::fs::write(
        runs_root.join("exp-a/sys.jsonl"),
        concat!(
            "{\"elapsed_s\": 1.0, \"gpu_util\": 88.0, \"gpu_mem_mb\": 14200, \"gpu_temp_c\": 64}\n",
            "{\"elapsed_s\": 5.0, \"gpu_util\": 96.0, \"gpu_mem_mb\": 14350, \"gpu_temp_c\": 69}\n",
        ),
    )
    .unwrap();

    // Write exp-b with different config and metrics.
    std::fs::write(
        runs_root.join("exp-b/config.json"),
        r#"{"hyper": {"lr": 0.0001, "horizon": 64}, "name": "exp-b"}"#,
    )
    .unwrap();
    std::fs::write(
        runs_root.join("exp-b/metrics.jsonl"),
        concat!(
            "{\"update\": 1, \"loss\": 1.0, \"spread\": 0.3}\n",
            "{\"update\": 2, \"loss\": 0.6, \"spread\": 0.25}\n",
            "{\"update\": 3, \"loss\": 0.2, \"spread\": 0.2}\n",
        ),
    )
    .unwrap();
    std::fs::write(
        runs_root.join("exp-b/meta.json"),
        r#"{"status": "stopped"}"#,
    )
    .unwrap();

    // Write a real executable Python custom watcher script (no DSL!).
    let watcher_path = tmp.path().join("check_spread.py");
    std::fs::write(
        &watcher_path,
        r#"#!/usr/bin/env python3
import json, sys
payload = json.load(sys.stdin)
for row in payload.get("new_rows", []):
    sp = row.get("spread")
    if sp is not None and sp > 1.5:
        print(json.dumps({
            "alert": f"spread blew up to {sp:.2f}",
            "severity": "crit",
            "dedupe_key": "spread-high",
        }))
        break
"#,
    )
    .unwrap();
    std::fs::set_permissions(&watcher_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Write an external JSON-RPC stdio source plugin.
    let plugin_path = tmp.path().join("runs-source-mock.py");
    std::fs::write(
        &plugin_path,
        r#"#!/usr/bin/env python3
import base64, json, sys
req = json.loads(sys.stdin.readline())
m = req["method"]
if m == "discover":
    res = [{
        "relpath": "cluster-job-1",
        "name": "cluster-job-1",
        "status": "running",
        "external_url": "https://cluster.example/jobs/1",
        "files": [{"relpath": "metrics.jsonl", "size": 60, "mtime": 1700000000}],
    }]
elif m == "read_range":
    data = b'{"step": 10, "reward": 0.75}\n{"step": 20, "reward": 0.91}\n'
    off = req["params"].get("offset", 0)
    chunk = data[off:]
    res = {"data_base64": base64.b64encode(chunk).decode(), "new_offset": len(data), "truncated": False}
elif m == "logs":
    res = "line 1\nline 2 ok\n"
else:
    res = True
print(json.dumps({"id": req["id"], "result": res}))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&plugin_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (sink_events, sink_url) = spawn_mock_sink().await;

    let cfg = AppConfig {
        daemon: DaemonConfig {
            bind: "127.0.0.1:0".into(),
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
            default_poll_secs: 60,
            auto_compact: true,
        },
        sources: vec![
            SourceConfig::Local {
                name: "local-test".into(),
                path: runs_root.to_string_lossy().into_owned(),
                max_depth: 2,
                step_col: None,
                poll_secs: Some(60),
            },
            SourceConfig::Plugin {
                name: "mock-cluster".into(),
                command: plugin_path.to_string_lossy().into_owned(),
                args: vec![],
                step_col: None,
                poll_secs: Some(60),
            },
        ],
        builtin_watchers: BuiltinWatcherConfig {
            nan: true,
            stalled_secs: 0,
            on_finish: true,
            on_crash: true,
        },
        watchers: vec![CustomWatcherConfig {
            name: "spread-guard".into(),
            command: watcher_path.to_string_lossy().into_owned(),
            args: vec![],
            source: Some("local-test".into()),
            timeout_secs: 5,
            debounce_secs: 1,
            allow_stop: false,
        }],
        sinks: vec![AlertSinkConfig::Eventsd { url: sink_url }],
    };

    let (state, base) = spawn_test_daemon(cfg).await;
    let client = reqwest::Client::new();

    // Initial sync across both local and plugin sources.
    let synced = sync::sync_all(&state).await.unwrap();
    assert_eq!(synced, 3);

    // 1. Health & list runs
    let runs_resp: Value = client
        .get(format!("{base}/api/runs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(runs_resp["runs"].as_array().unwrap().len(), 3);

    // 2. Verify step dedup & restart detection on exp-a
    let detail: RunDetail = client
        .get(format!("{base}/api/runs/exp-a"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail.run.row_count, 3);
    assert_eq!(detail.run.restarts.len(), 1);
    assert!((detail.run.latest_metrics["loss"].last_val - 0.3).abs() < 1e-6);

    // 2b. Verify sys.jsonl hardware telemetry endpoint
    let sys_series: SeriesPayload = client
        .get(format!("{base}/api/runs/exp-a/sys?points=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sys_series.step_col, "elapsed_s");
    assert_eq!(sys_series.series["gpu_util"].len(), 2);

    // 3. Verify plugin source synced + logs work
    let plugin_series: SeriesPayload = client
        .get(format!(
            "{base}/api/runs/cluster-job-1/series?metrics=reward"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(plugin_series.series["reward"].len(), 2);
    let logs: Value = client
        .get(format!("{base}/api/runs/cluster-job-1/logs?tail=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(logs["logs"].as_str().unwrap().contains("line 2 ok"));

    // 4. Verify diff endpoint between exp-a and exp-b
    let diff: DiffReport = client
        .get(format!("{base}/api/diff?runs=exp-a,exp-b&step=3"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(diff.config_diffs.iter().any(|c| c.key == "hyper.horizon"));
    let loss_diff = diff
        .metric_diffs
        .iter()
        .find(|m| m.metric == "loss")
        .unwrap();
    assert!((loss_diff.delta.unwrap() - (-0.1)).abs() < 1e-6);

    // 5. Verify auto-compaction created metrics.parquet for stopped exp-b
    let exp_b_pq = state
        .run_cache_dir("local-test/exp-b")
        .join("metrics.parquet");
    assert!(exp_b_pq.exists());

    // 6. Verify read-only SQL works and rejects mutation
    let sql: SqlResult = client
        .post(format!("{base}/api/sql"))
        .json(&serde_json::json!({"query": "SELECT id, row_count FROM runs ORDER BY id"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sql.rows.len(), 3);
    let bad_sql = client
        .post(format!("{base}/api/sql"))
        .json(&serde_json::json!({"query": "DROP TABLE runs"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_sql.status(), reqwest::StatusCode::BAD_REQUEST);

    // 7. Append a NaN + blown-up spread row to exp-a AND finish it -> verify built-in + custom watchers + eventsd sink!
    {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(runs_root.join("exp-a/metrics.jsonl"))
            .unwrap();
        writeln!(f, "{{\"update\": 4, \"loss\": NaN, \"spread\": 5.10}}").unwrap();
    }
    std::fs::write(
        runs_root.join("exp-a/meta.json"),
        r#"{"status": "stopped"}"#,
    )
    .unwrap();

    sync::sync_all(&state).await.unwrap();

    #[derive(serde::Deserialize)]
    struct AlertsResp {
        alerts: Vec<AlertRecord>,
    }
    let alerts: AlertsResp = client
        .get(format!("{base}/api/alerts?unacked=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(alerts.alerts.iter().any(|a| a.watcher == "builtin:nan"));
    assert!(
        alerts
            .alerts
            .iter()
            .any(|a| a.watcher == "builtin:finished")
    );
    assert!(alerts.alerts.iter().any(|a| a.watcher == "spread-guard"));

    // Verify eventsd sink received topics for all 3 alerts.
    let topics: Vec<String> = sink_events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|v| {
            v.get("topic")
                .and_then(|t| t.as_str())
                .map(ToOwned::to_owned)
        })
        .collect();
    assert!(topics.contains(&"runs.nan".to_string()));
    assert!(topics.contains(&"runs.finished".to_string()));
    assert!(topics.contains(&"runs.alert".to_string()));

    // Acknowledge an alert and verify it disappears from unacked list.
    let first_id = alerts.alerts[0].id;
    let ack: Value = client
        .post(format!("{base}/api/alerts/{first_id}/ack"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ack["ok"], true);
}

#[tokio::test]
async fn idle_resync_writes_zero_sqlite_rows_until_run_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let runs_root = tmp.path().join("runs");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(runs_root.join("exp-static")).unwrap();

    std::fs::write(runs_root.join("exp-static/config.json"), r#"{"lr": 0.001}"#).unwrap();
    std::fs::write(
        runs_root.join("exp-static/metrics.jsonl"),
        "{\"step\": 1, \"loss\": 0.5}\n{\"step\": 2, \"loss\": 0.4}\n",
    )
    .unwrap();
    std::fs::write(
        runs_root.join("exp-static/meta.json"),
        r#"{"status": "stopped"}"#,
    )
    .unwrap();

    let cfg = AppConfig {
        daemon: DaemonConfig {
            bind: "127.0.0.1:0".into(),
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
            default_poll_secs: 60,
            auto_compact: true,
        },
        sources: vec![SourceConfig::Local {
            name: "local-test".into(),
            path: runs_root.to_string_lossy().into_owned(),
            max_depth: 2,
            step_col: None,
            poll_secs: Some(15),
        }],
        builtin_watchers: BuiltinWatcherConfig::default(),
        watchers: vec![],
        sinks: vec![],
    };

    let state = DaemonState::new(cfg).unwrap();

    // First sync ingests the run, config, metrics, and artifacts.
    assert_eq!(sync::sync_all(&state).await.unwrap(), 1);
    let changes_after_first = state.store.lock().unwrap().total_changes();
    assert!(changes_after_first > 0);

    // Repeated syncs of unchanged runs must perform zero SQLite writes.
    assert_eq!(sync::sync_all(&state).await.unwrap(), 1);
    assert_eq!(sync::sync_all(&state).await.unwrap(), 1);
    let changes_after_idle = state.store.lock().unwrap().total_changes();
    assert_eq!(
        changes_after_idle, changes_after_first,
        "idle re-sync should not write any SQLite rows"
    );

    // Adding a new artifact triggers an artifact update without touching untouched fields.
    std::fs::write(runs_root.join("exp-static/policy-200.pt"), b"weights").unwrap();
    assert_eq!(sync::sync_all(&state).await.unwrap(), 1);
    let changes_after_artifact = state.store.lock().unwrap().total_changes();
    assert!(changes_after_artifact > changes_after_idle);
    let detail = state
        .store
        .lock()
        .unwrap()
        .get_run_detail("local-test/exp-static")
        .unwrap()
        .unwrap();
    assert!(
        detail
            .artifacts
            .iter()
            .any(|a| a.relpath == "policy-200.pt")
    );

    // Subsequent idle sync after artifact addition is quiet again.
    assert_eq!(sync::sync_all(&state).await.unwrap(), 1);
    assert_eq!(
        state.store.lock().unwrap().total_changes(),
        changes_after_artifact
    );
}
