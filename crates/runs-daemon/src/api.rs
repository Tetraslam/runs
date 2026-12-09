use crate::DaemonState;
use crate::sync;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use runs_core::diff::compute_diff;
use runs_core::downsample::lttb;
use runs_core::media::generate_contact_sheet;
use runs_core::model::{RunStatus, SeriesPayload, encode_opt_f64};
use runs_core::parquet_io::write_metrics_parquet;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tower_http::cors::CorsLayer;

pub fn build_router(state: Arc<DaemonState>) -> Router {
    build_router_with_ui(state, true)
}

pub fn build_router_with_ui(state: Arc<DaemonState>, serve_ui: bool) -> Router {
    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/sources", get(list_sources))
        .route("/api/sources/{name}/sync", post(trigger_sync))
        .route("/api/runs", get(list_runs))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs/{id}/series", get(get_series))
        .route("/api/runs/{id}/sys", get(get_sys_series))
        .route("/api/runs/{id}/artifacts/{*path}", get(get_artifact))
        .route("/api/runs/{id}/logs", get(get_logs))
        .route("/api/runs/{id}/stop", post(stop_run))
        .route("/api/runs/{id}/compact", post(compact_run))
        .route("/api/diff", get(diff_runs))
        .route("/api/alerts", get(list_alerts))
        .route("/api/alerts/{id}/ack", post(ack_alert))
        .route("/api/sql", post(run_sql))
        .route("/api/events", get(sse_events))
        .layer(CorsLayer::permissive())
        .with_state(state);

    #[cfg(feature = "web")]
    if serve_ui {
        return router.fallback(serve_web_asset);
    }

    let _ = serve_ui;
    router
}

#[cfg(feature = "web")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../web/dist"]
struct WebAssets;

#[cfg(feature = "web")]
async fn serve_web_asset(uri: axum::http::Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
    let path = if raw.is_empty() { "index.html" } else { raw };

    let asset = WebAssets::get(path).or_else(|| {
        // SPA fallback for client-side routes, never swallow /api/*
        if raw.starts_with("api/") {
            None
        } else {
            WebAssets::get("index.html")
        }
    });

    match asset {
        Some(content) => {
            let mime = mime_guess::from_path(if WebAssets::get(path).is_some() {
                path
            } else {
                "index.html"
            })
            .first_or_octet_stream()
            .to_string();
            let cache = if path.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, cache.to_string()),
                ],
                content.data.into_owned(),
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn api_err(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({ "error": msg.into() }))).into_response()
}

fn decode_id(raw: &str) -> String {
    urlencoding::decode(raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.to_string())
}

async fn health(State(state): State<Arc<DaemonState>>) -> Json<Value> {
    let sources = state.source_health_list().await;
    let run_count = {
        let store = state.store.lock().unwrap();
        store
            .list_runs(None, None, None, 1000)
            .map(|v| v.len())
            .unwrap_or(0)
    };
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "sources": sources.len(),
        "runs": run_count,
    }))
}

async fn list_sources(State(state): State<Arc<DaemonState>>) -> Json<Value> {
    let sources = state.source_health_list().await;
    Json(json!({ "sources": sources }))
}

async fn trigger_sync(State(state): State<Arc<DaemonState>>, Path(name): Path<String>) -> Response {
    if name == "all" {
        match sync::sync_all(&state).await {
            Ok(n) => return Json(json!({ "ok": true, "runs": n })).into_response(),
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        }
    }
    let Some(reg) = state.sources.get(&name).cloned() else {
        return api_err(StatusCode::NOT_FOUND, format!("unknown source '{name}'"));
    };
    match sync::sync_one_source(&state, &reg).await {
        Ok(n) => Json(json!({ "ok": true, "source": name, "runs": n })).into_response(),
        Err(e) => api_err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct ListRunsQuery {
    source: Option<String>,
    status: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

async fn list_runs(
    State(state): State<Arc<DaemonState>>,
    Query(q): Query<ListRunsQuery>,
) -> Response {
    let status = q.status.as_deref().map(RunStatus::parse);
    let store = state.store.lock().unwrap();
    match store.list_runs(
        q.source.as_deref(),
        status,
        q.q.as_deref(),
        q.limit.unwrap_or(200),
    ) {
        Ok(runs) => Json(json!({ "runs": runs })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn get_run(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let decoded = decode_id(&id);
    let store = state.store.lock().unwrap();
    let resolved = match store.resolve_run_id(&decoded) {
        Ok(r) => r,
        Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
    };
    match store.get_run_detail(&resolved) {
        Ok(Some(detail)) => Json(detail).into_response(),
        Ok(None) => api_err(StatusCode::NOT_FOUND, "run not found"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct SeriesQuery {
    metrics: Option<String>,
    points: Option<usize>,
    from: Option<f64>,
    to: Option<f64>,
}

async fn get_series(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Query(q): Query<SeriesQuery>,
) -> Response {
    let decoded = decode_id(&id);
    let (resolved, step_col_override) = {
        let store = state.store.lock().unwrap();
        let resolved = match store.resolve_run_id(&decoded) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        let step_override = store.get_run(&resolved).ok().flatten().and_then(|r| {
            state
                .sources
                .get(&r.source)
                .and_then(|s| s.config.step_col().map(ToOwned::to_owned))
        });
        (resolved, step_override)
    };

    let cache_dir = state.run_cache_dir(&resolved);
    let table = match runs_core::load_cached_metrics(&cache_dir, step_col_override.as_deref()) {
        Ok(t) => t,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };

    let wanted: Vec<String> = match &q.metrics {
        Some(list) if !list.trim().is_empty() => list
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => table.metric_names(),
    };
    let max_points = q.points.unwrap_or(200).clamp(10, 5000);

    let mut series = BTreeMap::new();
    for m in wanted {
        let pts = table.series(&m, q.from, q.to);
        let down = lttb(&pts, max_points);
        let pairs: Vec<[Option<f64>; 2]> = down
            .into_iter()
            .map(|p| [Some(p.step), encode_opt_f64(p.value)])
            .collect();
        series.insert(m, pairs);
    }

    Json(SeriesPayload {
        run_id: resolved,
        step_col: table.step_col,
        total_rows: table.rows.len(),
        restarts: table.restarts,
        series,
    })
    .into_response()
}

async fn get_sys_series(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Query(q): Query<SeriesQuery>,
) -> Response {
    let decoded = decode_id(&id);
    let resolved = {
        let store = state.store.lock().unwrap();
        match store.resolve_run_id(&decoded) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        }
    };
    let cache_dir = state.run_cache_dir(&resolved);
    let table = match runs_core::load_sys_metrics(&cache_dir) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return Json(SeriesPayload {
                run_id: resolved,
                step_col: "elapsed_s".into(),
                total_rows: 0,
                restarts: vec![],
                series: BTreeMap::new(),
            })
            .into_response();
        }
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let max_points = q.points.unwrap_or(200).clamp(10, 5000);
    let mut series = BTreeMap::new();
    for m in table.metric_names() {
        let pts = table.series(&m, q.from, q.to);
        let down = lttb(&pts, max_points);
        let pairs: Vec<[Option<f64>; 2]> = down
            .into_iter()
            .map(|p| [Some(p.step), encode_opt_f64(p.value)])
            .collect();
        series.insert(m, pairs);
    }
    Json(SeriesPayload {
        run_id: resolved,
        step_col: table.step_col,
        total_rows: table.rows.len(),
        restarts: table.restarts,
        series,
    })
    .into_response()
}

#[derive(Deserialize)]
struct ArtifactQuery {
    sheet: Option<u8>,
}

async fn get_artifact(
    State(state): State<Arc<DaemonState>>,
    Path((id, relpath)): Path<(String, String)>,
    Query(q): Query<ArtifactQuery>,
) -> Response {
    let decoded = decode_id(&id);
    let run = {
        let store = state.store.lock().unwrap();
        let resolved = match store.resolve_run_id(&decoded) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        match store.get_run(&resolved) {
            Ok(Some(r)) => r,
            _ => return api_err(StatusCode::NOT_FOUND, "run not found"),
        }
    };

    let Some(reg) = state.sources.get(&run.source).cloned() else {
        return api_err(StatusCode::NOT_FOUND, "source not registered");
    };

    let dest = state
        .run_cache_dir(&run.id)
        .join("artifacts")
        .join(&relpath);
    if !dest.exists() {
        if let Err(e) = reg
            .source
            .fetch_artifact(&run.relpath, &relpath, &dest)
            .await
        {
            return api_err(StatusCode::BAD_GATEWAY, format!("{e:#}"));
        }
        let store = state.store.lock().unwrap();
        let _ = store.set_artifact_cached(&run.id, &relpath, &dest.to_string_lossy());
    }

    let serve_path = if q.sheet.unwrap_or(0) == 1 {
        let sheet_path = dest.with_extension("sheet.jpg");
        if !sheet_path.exists()
            && let Err(e) = generate_contact_sheet(&dest, &sheet_path)
        {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
        }
        sheet_path
    } else {
        dest
    };

    let bytes = match tokio::fs::read(&serve_path).await {
        Ok(b) => b,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let mime = guess_mime(&serve_path);
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (
                header::HeaderName::from_static("x-runs-cached-path"),
                serve_path.to_string_lossy().into_owned(),
            ),
        ],
        bytes,
    )
        .into_response()
}

fn guess_mime(path: &std::path::Path) -> String {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("json" | "jsonl") => "application/json",
        Some("txt" | "log" | "csv") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
    .to_string()
}

#[derive(Deserialize)]
struct LogsQuery {
    tail: Option<usize>,
}

async fn get_logs(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Query(q): Query<LogsQuery>,
) -> Response {
    let decoded = decode_id(&id);
    let run = {
        let store = state.store.lock().unwrap();
        let resolved = match store.resolve_run_id(&decoded) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        match store.get_run(&resolved) {
            Ok(Some(r)) => r,
            _ => return api_err(StatusCode::NOT_FOUND, "run not found"),
        }
    };
    let Some(reg) = state.sources.get(&run.source).cloned() else {
        return api_err(StatusCode::NOT_FOUND, "source not registered");
    };
    match reg.source.logs(&run.relpath, q.tail.unwrap_or(100)).await {
        Ok(text) => Json(json!({ "run_id": run.id, "logs": text })).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn stop_run(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let decoded = decode_id(&id);
    let run = {
        let store = state.store.lock().unwrap();
        let resolved = match store.resolve_run_id(&decoded) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        match store.get_run(&resolved) {
            Ok(Some(r)) => r,
            _ => return api_err(StatusCode::NOT_FOUND, "run not found"),
        }
    };
    let Some(reg) = state.sources.get(&run.source).cloned() else {
        return api_err(StatusCode::NOT_FOUND, "source not registered");
    };
    match reg.source.stop(&run.relpath).await {
        Ok(()) => Json(json!({ "ok": true, "run_id": run.id })).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn compact_run(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let decoded = decode_id(&id);
    let (resolved, step_override) = {
        let store = state.store.lock().unwrap();
        let resolved = match store.resolve_run_id(&decoded) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        let step_override = store.get_run(&resolved).ok().flatten().and_then(|r| {
            state
                .sources
                .get(&r.source)
                .and_then(|s| s.config.step_col().map(ToOwned::to_owned))
        });
        (resolved, step_override)
    };
    let cache_dir = state.run_cache_dir(&resolved);
    let table = match runs_core::load_cached_metrics(&cache_dir, step_override.as_deref()) {
        Ok(t) => t,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let pq = cache_dir.join("metrics.parquet");
    if let Err(e) = write_metrics_parquet(&table, &pq) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    Json(json!({
        "ok": true,
        "run_id": resolved,
        "rows": table.rows.len(),
        "parquet": pq.to_string_lossy(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct DiffQuery {
    runs: String,
    step: Option<f64>,
}

async fn diff_runs(State(state): State<Arc<DaemonState>>, Query(q): Query<DiffQuery>) -> Response {
    let parts: Vec<&str> = q
        .runs
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 2 {
        return api_err(StatusCode::BAD_REQUEST, "expected ?runs=runA,runB");
    }
    let (id_a, cfg_a, id_b, cfg_b) = {
        let store = state.store.lock().unwrap();
        let a = match store.resolve_run_id(parts[0]) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        let b = match store.resolve_run_id(parts[1]) {
            Ok(r) => r,
            Err(e) => return api_err(StatusCode::NOT_FOUND, format!("{e}")),
        };
        let ca = store.load_config(&a).unwrap_or_default();
        let cb = store.load_config(&b).unwrap_or_default();
        (a, ca, b, cb)
    };
    let ta = match runs_core::load_cached_metrics(&state.run_cache_dir(&id_a), None) {
        Ok(t) => t,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let tb = match runs_core::load_cached_metrics(&state.run_cache_dir(&id_b), None) {
        Ok(t) => t,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let report = compute_diff(&id_a, &cfg_a, &ta, &id_b, &cfg_b, &tb, q.step);
    Json(report).into_response()
}

#[derive(Deserialize)]
struct AlertsQuery {
    unacked: Option<u8>,
    run_id: Option<String>,
}

async fn list_alerts(
    State(state): State<Arc<DaemonState>>,
    Query(q): Query<AlertsQuery>,
) -> Response {
    let store = state.store.lock().unwrap();
    let unacked_only = q.unacked.unwrap_or(1) != 0;
    match store.list_alerts(unacked_only, q.run_id.as_deref()) {
        Ok(alerts) => Json(json!({ "alerts": alerts })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn ack_alert(State(state): State<Arc<DaemonState>>, Path(id): Path<i64>) -> Response {
    let store = state.store.lock().unwrap();
    match store.ack_alert(id) {
        Ok(changed) => Json(json!({ "ok": changed, "id": id })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct SqlBody {
    query: String,
}

async fn run_sql(State(state): State<Arc<DaemonState>>, Json(body): Json<SqlBody>) -> Response {
    let store = state.store.lock().unwrap();
    match store.query_readonly_sql(&body.query) {
        Ok(res) => Json(res).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn sse_events(
    State(state): State<Arc<DaemonState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(ev) => {
            let json = serde_json::to_string(&ev).unwrap_or_default();
            Some(Ok(Event::default().data(json)))
        }
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
