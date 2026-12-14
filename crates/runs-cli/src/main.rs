use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use futures_util::StreamExt;
use runs_core::config::{default_config_path, default_data_dir, starter_toml};
use runs_core::diff::compute_diff;
use runs_core::downsample::{lttb, sparkline};
use runs_core::load_local_run_dir;
use runs_core::media::generate_contact_sheet;
use runs_core::model::{
    AlertRecord, ArtifactKind, DiffReport, MetricPoint, RunDetail, RunRecord, SeriesPayload,
    SourceHealth, SqlResult, SseEvent, encode_opt_f64, safe_run_dir_name,
};
use runs_core::parquet_io::write_metrics_parquet;
use runs_core::trend::{
    Goal, TIME_COLUMNS, Target, TrendOptions, TrendReport, analyze, fmt_duration, fmt_steps,
    parse_goal,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod update;

#[derive(Parser)]
#[command(
    name = "runs",
    version,
    about = "Local-first cockpit for ML/RL training runs"
)]
struct Cli {
    /// Emit machine-readable JSON
    #[arg(long, global = true)]
    json: bool,

    /// Daemon URL (default: http://127.0.0.1:4730 or $RUNS_DAEMON)
    #[arg(
        long,
        global = true,
        env = "RUNS_DAEMON",
        default_value = "http://127.0.0.1:4730"
    )]
    daemon: String,

    /// Never talk to the daemon; read local directories directly
    #[arg(long, global = true)]
    offline: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write starter ~/.config/runs/config.toml
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Show configured sources and their health
    Sources,
    /// Trigger an immediate sync (one source or 'all')
    Sync {
        #[arg(default_value = "all")]
        source: String,
    },
    /// List runs across sources (or inside a local directory with --path)
    Ls {
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long, short)]
        q: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Optional local directory to scan offline
        #[arg(long)]
        path: Option<PathBuf>,
    },
    /// Inspect one run (metadata, config, latest metrics, artifacts, alerts)
    Show { run: String },
    /// Fetch downsampled metric series (optionally with terminal sparklines)
    Series {
        run: String,
        /// Comma-separated metric names (defaults to all)
        metrics: Option<String>,
        #[arg(long, default_value_t = 60)]
        points: usize,
        #[arg(long)]
        from: Option<f64>,
        #[arg(long)]
        to: Option<f64>,
        #[arg(long)]
        spark: bool,
        /// Read optional sys.jsonl hardware telemetry instead of metrics.jsonl
        #[arg(long)]
        sys: bool,
    },
    /// Recent trend per metric (improving / plateau / worsening / diverged), noise, best, and ETAs
    Trend {
        run: String,
        /// Comma-separated metric names (defaults to all)
        metrics: Option<String>,
        /// Fraction of the run's step span used for the recent-trend fit
        #[arg(long, default_value_t = 0.25)]
        window: f64,
        /// Target level to forecast, e.g. -t 'loss<0.1' -t 'reward>=200' (repeatable)
        #[arg(short = 't', long = "target")]
        targets: Vec<String>,
        /// Override the inferred goal direction, e.g. --goal kl=min (repeatable)
        #[arg(long = "goal")]
        goals: Vec<String>,
        /// Step budget for progress/ETA (otherwise read from config: total_steps, max_steps, ...)
        #[arg(long)]
        total: Option<f64>,
    },
    /// Compare config and metrics between two runs
    Diff {
        run_a: String,
        run_b: String,
        #[arg(long)]
        step: Option<f64>,
    },
    /// Show last N metric rows (or follow live with -f)
    Tail {
        run: String,
        #[arg(short, long, default_value_t = 10)]
        n: usize,
        #[arg(short, long)]
        follow: bool,
    },
    /// List or fetch media artifacts (use --sheet for ffmpeg contact sheets on videos)
    Media {
        run: String,
        artifact: Option<String>,
        #[arg(long)]
        sheet: bool,
    },
    /// Run a read-only SQL query over index.db (runs, configs, latest_metrics, artifacts, alerts)
    Sql { query: String },
    /// Compact a run's metrics.jsonl into ZSTD metrics.parquet
    Compact { run: String },
    /// Fetch logs from a run's compute backend
    Logs {
        run: String,
        #[arg(long, default_value_t = 100)]
        tail: usize,
    },
    /// Request stopping a live run on its compute backend
    Stop { run: String },
    /// Open the embedded Web UI in the default browser (or print URL with --no-open)
    Ui {
        #[arg(long)]
        no_open: bool,
    },
    /// Launch the interactive OpenTUI terminal cockpit (requires --features tui)
    Tui,
    /// List or acknowledge watcher alerts
    Alerts {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        ack: Option<i64>,
    },
    /// Update runs and runsd to the latest GitHub release (verified, atomic, restarts runsd)
    Update {
        /// Only report whether an update is available
        #[arg(long)]
        check: bool,
        /// Install a specific release tag instead of the latest (e.g. v0.2.0); allows downgrades
        #[arg(long, value_name = "TAG")]
        version: Option<String>,
        /// Do not restart a running runsd after installing
        #[arg(long)]
        no_restart: bool,
        /// Install even if the release publishes no SHA-256 checksum (older releases)
        #[arg(long)]
        allow_unverified: bool,
        /// Reinstall even if already on that version
        #[arg(long)]
        force: bool,
    },
}

fn is_local_dir(s: &str) -> bool {
    let p = Path::new(s);
    p.exists() && p.is_dir()
}

fn api_url(base: &str, path: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path)
}

async fn get_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
) -> Result<T> {
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("connecting to runsd at {url} (is runsd running?)"))?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!("runsd returned {status}: {text}");
    }
    serde_json::from_str(&text).with_context(|| format!("decoding JSON from {url}"))
}

async fn post_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    body: Option<Value>,
) -> Result<T> {
    let req = client.post(url);
    let req = if let Some(b) = body {
        req.json(&b)
    } else {
        req
    };
    let resp = req
        .send()
        .await
        .with_context(|| format!("connecting to runsd at {url} (is runsd running?)"))?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!("runsd returned {status}: {text}");
    }
    serde_json::from_str(&text).with_context(|| format!("decoding JSON from {url}"))
}

#[cfg(unix)]
fn reset_sigpipe() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    #[cfg(unix)]
    reset_sigpipe();
    let cli = Cli::parse();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .build()?;

    match cli.cmd {
        Cmd::Update {
            check,
            version,
            no_restart,
            allow_unverified,
            force,
        } => {
            update::run(update::Opts {
                check,
                version,
                no_restart,
                allow_unverified,
                force,
                json: cli.json,
                daemon: cli.daemon,
            })
            .await?;
        }

        Cmd::Init { force } => {
            let path = default_config_path();
            if path.exists() && !force {
                bail!(
                    "{} already exists (pass --force to overwrite)",
                    path.display()
                );
            }
            if let Some(p) = path.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(&path, starter_toml())?;
            if cli.json {
                println!("{}", json!({ "config": path.to_string_lossy() }));
            } else {
                println!("wrote {}", path.display());
            }
        }

        Cmd::Sources => {
            #[derive(serde::Deserialize)]
            struct Resp {
                sources: Vec<SourceHealth>,
            }
            let r: Resp = get_json(&client, &api_url(&cli.daemon, "/api/sources")).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&r.sources)?);
            } else if r.sources.is_empty() {
                println!("no sources configured");
            } else {
                println!(
                    "{:<18} {:<8} {:<6} {:<6} last_error",
                    "source", "kind", "ok", "runs"
                );
                for s in r.sources {
                    println!(
                        "{:<18} {:<8} {:<6} {:<6} {}",
                        s.name,
                        s.kind,
                        if s.ok { "ok" } else { "ERR" },
                        s.run_count,
                        s.last_error.unwrap_or_default()
                    );
                }
            }
        }

        Cmd::Sync { source } => {
            let url = api_url(
                &cli.daemon,
                &format!("/api/sources/{}/sync", urlencoding::encode(&source)),
            );
            let v: Value = post_json(&client, &url, None).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("synced {source}: {}", v);
            }
        }

        Cmd::Ls {
            source,
            status,
            q,
            limit,
            path,
        } => {
            let runs: Vec<RunRecord> = if let Some(dir) = path {
                scan_local_dir_runs(&dir)?
            } else {
                let mut params = vec![format!("limit={limit}")];
                if let Some(s) = source {
                    params.push(format!("source={}", urlencoding::encode(&s)));
                }
                if let Some(st) = status {
                    params.push(format!("status={}", urlencoding::encode(&st)));
                }
                if let Some(qq) = q {
                    params.push(format!("q={}", urlencoding::encode(&qq)));
                }
                let url = api_url(&cli.daemon, &format!("/api/runs?{}", params.join("&")));
                #[derive(serde::Deserialize)]
                struct Resp {
                    runs: Vec<RunRecord>,
                }
                let r: Resp = get_json(&client, &url).await?;
                r.runs
            };

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
            } else if runs.is_empty() {
                println!("no runs found");
            } else {
                println!(
                    "{:<32} {:<8} {:>9} {:>7}  metrics",
                    "id", "status", "step", "rows"
                );
                for r in runs {
                    let step_s = r
                        .last_step
                        .map(|v| format!("{v:.0}"))
                        .unwrap_or_else(|| "-".into());
                    let preview: Vec<String> = r
                        .latest_metrics
                        .iter()
                        .take(4)
                        .map(|(k, m)| format!("{k}={:.4}", m.last_val))
                        .collect();
                    println!(
                        "{:<32} {:<8} {:>9} {:>7}  {}",
                        truncate(&r.id, 32),
                        r.status,
                        step_s,
                        r.row_count,
                        preview.join(" ")
                    );
                }
            }
        }

        Cmd::Show { run } => {
            let detail: RunDetail = if cli.offline || is_local_dir(&run) {
                load_local_run_dir(Path::new(&run), None)?.0
            } else {
                let url = api_url(
                    &cli.daemon,
                    &format!("/api/runs/{}", urlencoding::encode(&run)),
                );
                get_json(&client, &url).await?
            };

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&detail)?);
            } else {
                let r = &detail.run;
                println!("{}  [{}]  {}", r.id, r.status, r.uri);
                if let Some(u) = &r.external_url {
                    println!("url: {u}");
                }
                println!(
                    "step_col: {}  last_step: {}  rows: {}  restarts: {}",
                    r.step_col,
                    r.last_step
                        .map(|s| format!("{s:.0}"))
                        .unwrap_or_else(|| "-".into()),
                    r.row_count,
                    r.restarts.len()
                );
                if !r.latest_metrics.is_empty() {
                    println!("\nmetrics ({}):", r.latest_metrics.len());
                    println!(
                        "  {:<24} {:>10} {:>10} {:>10} {:>5}",
                        "name", "last", "min", "max", "nan"
                    );
                    for (k, m) in &r.latest_metrics {
                        println!(
                            "  {:<24} {:>10.4} {:>10.4} {:>10.4} {:>5}",
                            truncate(k, 24),
                            m.last_val,
                            m.min_val,
                            m.max_val,
                            if m.has_nan { "YES" } else { "-" }
                        );
                    }
                }
                if !detail.config.is_empty() {
                    println!("\nconfig ({} keys):", detail.config.len());
                    for (k, v) in detail.config.iter().take(24) {
                        println!("  {k} = {v}");
                    }
                    if detail.config.len() > 24 {
                        println!(
                            "  ... ({} more; pass --json for all)",
                            detail.config.len() - 24
                        );
                    }
                }
                if !detail.artifacts.is_empty() {
                    println!("\nartifacts ({}):", detail.artifacts.len());
                    for a in detail.artifacts.iter().take(20) {
                        println!(
                            "  [{:<10}] {:<36} {:>9} B",
                            a.kind.as_str(),
                            a.relpath,
                            a.size
                        );
                    }
                    if detail.artifacts.len() > 20 {
                        println!("  ... ({} more)", detail.artifacts.len() - 20);
                    }
                }
                if !detail.alerts.is_empty() {
                    println!("\nalerts ({}):", detail.alerts.len());
                    for a in &detail.alerts {
                        println!(
                            "  #{} [{}] {} ({}) {}",
                            a.id,
                            a.severity.as_str(),
                            a.watcher,
                            if a.acked { "acked" } else { "open" },
                            a.message
                        );
                    }
                }
            }
        }

        Cmd::Series {
            run,
            metrics,
            points,
            from,
            to,
            spark,
            sys,
        } => {
            let payload: SeriesPayload = if cli.offline || is_local_dir(&run) {
                let (run_id, table) = if sys {
                    let t = runs_core::load_sys_metrics(Path::new(&run))?.unwrap_or_else(|| {
                        runs_core::jsonl::MetricTable {
                            step_col: "elapsed_s".into(),
                            rows: vec![],
                            restarts: vec![],
                            raw_line_count: 0,
                            summaries: BTreeMap::new(),
                        }
                    });
                    (run.clone(), t)
                } else {
                    let (detail, table) = load_local_run_dir(Path::new(&run), None)?;
                    (detail.run.id, table)
                };
                let wanted: Vec<String> = match &metrics {
                    Some(m) => m
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                    None => table.metric_names(),
                };
                let mut series = BTreeMap::new();
                for m in wanted {
                    let pts = lttb(&table.series(&m, from, to), points);
                    series.insert(
                        m,
                        pts.into_iter()
                            .map(|p| [Some(p.step), encode_opt_f64(p.value)])
                            .collect(),
                    );
                }
                SeriesPayload {
                    run_id,
                    step_col: table.step_col,
                    total_rows: table.rows.len(),
                    restarts: table.restarts,
                    series,
                }
            } else {
                let mut qs = vec![format!("points={points}")];
                if let Some(m) = &metrics {
                    qs.push(format!("metrics={}", urlencoding::encode(m)));
                }
                if let Some(f) = from {
                    qs.push(format!("from={f}"));
                }
                if let Some(t) = to {
                    qs.push(format!("to={t}"));
                }
                let ep = if sys { "sys" } else { "series" };
                let url = api_url(
                    &cli.daemon,
                    &format!(
                        "/api/runs/{}/{ep}?{}",
                        urlencoding::encode(&run),
                        qs.join("&")
                    ),
                );
                get_json(&client, &url).await?
            };

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                println!(
                    "{} ({} rows, step_col={})",
                    payload.run_id, payload.total_rows, payload.step_col
                );
                for (name, pairs) in &payload.series {
                    let pts: Vec<MetricPoint> = pairs
                        .iter()
                        .map(|p| MetricPoint {
                            step: p[0].unwrap_or(0.0),
                            value: p[1].unwrap_or(f64::NAN),
                        })
                        .collect();
                    let last = pts.last().map(|p| p.value).unwrap_or(f64::NAN);
                    let min = pts
                        .iter()
                        .map(|p| p.value)
                        .filter(|v| v.is_finite())
                        .fold(f64::INFINITY, f64::min);
                    let max = pts
                        .iter()
                        .map(|p| p.value)
                        .filter(|v| v.is_finite())
                        .fold(f64::NEG_INFINITY, f64::max);
                    if spark {
                        let line = sparkline(&pts, points.min(48));
                        println!(
                            "  {:<22} {:<48}  last={:.4} [{:.4}..{:.4}]",
                            truncate(name, 22),
                            line,
                            last,
                            min,
                            max
                        );
                    } else {
                        println!(
                            "  {:<22} n={} last={:.4} min={:.4} max={:.4}",
                            truncate(name, 22),
                            pts.len(),
                            last,
                            min,
                            max
                        );
                    }
                }
            }
        }

        Cmd::Trend {
            run,
            metrics,
            window,
            targets,
            goals,
            total,
        } => {
            if !(window > 0.0 && window <= 1.0) {
                bail!("--window must be in (0, 1]");
            }
            let mut opts = TrendOptions {
                window_frac: window,
                total_steps: total,
                ..Default::default()
            };
            for t in &targets {
                opts.targets.push(Target::parse(t)?);
            }
            for g in &goals {
                let (m, goal) = parse_goal(g)?;
                opts.goals.insert(m, goal);
            }
            let wanted: Option<Vec<String>> = metrics.as_ref().map(|m| {
                m.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            });
            // Wall-clock columns are always loaded so throughput and time ETAs work under a filter.
            let fetch: Option<Vec<String>> = wanted.as_ref().map(|w| {
                let mut v = w.clone();
                for t in TIME_COLUMNS {
                    if !v.iter().any(|x| x == t) {
                        v.push((*t).to_string());
                    }
                }
                v
            });

            let (detail, step_col, series) = if cli.offline || is_local_dir(&run) {
                let (detail, table) = load_local_run_dir(Path::new(&run), None)?;
                let names = fetch.unwrap_or_else(|| table.metric_names());
                let series: BTreeMap<String, Vec<MetricPoint>> = names
                    .into_iter()
                    .map(|m| {
                        let s = table.series(&m, None, None);
                        (m, s)
                    })
                    .collect();
                (detail, table.step_col, series)
            } else {
                fetch_trend_series(&client, &cli.daemon, &run, fetch.as_deref(), window).await?
            };

            let mut report = analyze(&detail.run.id, &step_col, &series, &detail.config, &opts);
            if let Some(w) = &wanted {
                report.metrics.retain(|m| w.contains(&m.metric));
            }
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_trend(&report, detail.run.status.as_str(), &opts);
            }
        }

        Cmd::Diff { run_a, run_b, step } => {
            let report: DiffReport =
                if cli.offline || (is_local_dir(&run_a) && is_local_dir(&run_b)) {
                    let (da, ta) = load_local_run_dir(Path::new(&run_a), None)?;
                    let (db, tb) = load_local_run_dir(Path::new(&run_b), None)?;
                    compute_diff(
                        &da.run.id, &da.config, &ta, &db.run.id, &db.config, &tb, step,
                    )
                } else {
                    let mut qs = format!(
                        "runs={},{}",
                        urlencoding::encode(&run_a),
                        urlencoding::encode(&run_b)
                    );
                    if let Some(s) = step {
                        qs.push_str(&format!("&step={s}"));
                    }
                    let url = api_url(&cli.daemon, &format!("/api/diff?{qs}"));
                    get_json(&client, &url).await?
                };

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("diff: {}  vs  {}", report.run_a, report.run_b);
                if !report.config_diffs.is_empty() {
                    println!("\nconfig differences ({}):", report.config_diffs.len());
                    for c in &report.config_diffs {
                        println!(
                            "  {:<32} {}  ->  {}",
                            c.key,
                            c.a.as_ref()
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.b.as_ref()
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into())
                        );
                    }
                } else {
                    println!("\nconfig: identical");
                }
                println!("\nmetrics:");
                println!("  {:<24} {:>10} {:>10} {:>10}", "metric", "A", "B", "delta");
                for m in &report.metric_diffs {
                    let fa = m
                        .val_a
                        .map(|v| format!("{v:.4}"))
                        .unwrap_or_else(|| "-".into());
                    let fb = m
                        .val_b
                        .map(|v| format!("{v:.4}"))
                        .unwrap_or_else(|| "-".into());
                    let fd = m
                        .delta
                        .map(|v| format!("{v:+.4}"))
                        .unwrap_or_else(|| "-".into());
                    println!(
                        "  {:<24} {:>10} {:>10} {:>10}",
                        truncate(&m.metric, 24),
                        fa,
                        fb,
                        fd
                    );
                }
            }
        }

        Cmd::Tail { run, n, follow } => {
            if cli.offline || is_local_dir(&run) {
                let (_, table) = load_local_run_dir(Path::new(&run), None)?;
                let start = table.rows.len().saturating_sub(n);
                for row in &table.rows[start..] {
                    if cli.json {
                        println!("{}", json!({ "step": row.step, "metrics": row.metrics }));
                    } else {
                        let kv: Vec<String> = row
                            .metrics
                            .iter()
                            .take(6)
                            .map(|(k, v)| format!("{k}={v:.4}"))
                            .collect();
                        println!("{}={:.0}  {}", table.step_col, row.step, kv.join(" "));
                    }
                }
            } else {
                let url = api_url(
                    &cli.daemon,
                    &format!("/api/runs/{}", urlencoding::encode(&run)),
                );
                let detail: RunDetail = get_json(&client, &url).await?;
                if cli.json {
                    println!("{}", serde_json::to_string(&detail.run.latest_metrics)?);
                } else {
                    println!(
                        "{} [{}] {}={:?} rows={}",
                        detail.run.id,
                        detail.run.status,
                        detail.run.step_col,
                        detail.run.last_step,
                        detail.run.row_count
                    );
                }
                if follow {
                    let sse_url = api_url(&cli.daemon, "/api/events");
                    let resp = client.get(&sse_url).send().await?;
                    let mut stream = resp.bytes_stream();
                    let mut buf = String::new();
                    while let Some(chunk) = stream.next().await {
                        let bytes = chunk?;
                        buf.push_str(&String::from_utf8_lossy(&bytes));
                        while let Some(idx) = buf.find('\n') {
                            let line = buf[..idx].trim().to_string();
                            buf.drain(..=idx);
                            if let Some(data) = line.strip_prefix("data:")
                                && let Ok(ev) = serde_json::from_str::<SseEvent>(data.trim())
                            {
                                let matches = match &ev {
                                    SseEvent::RunUpdated { run_id, .. }
                                    | SseEvent::MetricsAppended { run_id, .. } => {
                                        run_id == &detail.run.id
                                    }
                                    SseEvent::AlertFired { alert } => alert.run_id == detail.run.id,
                                    SseEvent::SourceSynced { .. } => false,
                                };
                                if matches {
                                    println!("{}", serde_json::to_string(&ev)?);
                                }
                            }
                        }
                    }
                }
            }
        }

        Cmd::Media {
            run,
            artifact,
            sheet,
        } => {
            if cli.offline || is_local_dir(&run) {
                let (detail, _) = load_local_run_dir(Path::new(&run), None)?;
                let base = PathBuf::from(&detail.run.relpath);
                let media: Vec<_> = detail
                    .artifacts
                    .iter()
                    .filter(|a| matches!(a.kind, ArtifactKind::Video | ArtifactKind::Image))
                    .collect();
                if let Some(name) = artifact {
                    let target = base.join(&name);
                    let out = if sheet {
                        let key = safe_run_dir_name(&target.to_string_lossy());
                        let s = default_data_dir()
                            .join("sheets")
                            .join(format!("{key}.sheet.jpg"));
                        generate_contact_sheet(&target, &s)?;
                        s
                    } else {
                        target
                    };
                    if cli.json {
                        println!("{}", json!({ "path": out.to_string_lossy() }));
                    } else {
                        println!("{}", out.display());
                    }
                } else if cli.json {
                    println!("{}", serde_json::to_string_pretty(&media)?);
                } else {
                    for m in media {
                        println!(
                            "[{}] {} ({} B)",
                            m.kind.as_str(),
                            base.join(&m.relpath).display(),
                            m.size
                        );
                    }
                }
            } else if let Some(name) = artifact {
                let qs = if sheet { "?sheet=1" } else { "" };
                let url = api_url(
                    &cli.daemon,
                    &format!(
                        "/api/runs/{}/artifacts/{}{}",
                        urlencoding::encode(&run),
                        name,
                        qs
                    ),
                );
                let resp = client.get(&url).send().await?;
                if !resp.status().is_success() {
                    bail!(
                        "artifact fetch failed: {} {}",
                        resp.status(),
                        resp.text().await?
                    );
                }
                let cached = resp
                    .headers()
                    .get("x-runs-cached-path")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let bytes = resp.bytes().await?;
                if cli.json {
                    println!("{}", json!({ "path": cached, "bytes": bytes.len() }));
                } else {
                    println!("{cached}");
                }
            } else {
                let url = api_url(
                    &cli.daemon,
                    &format!("/api/runs/{}", urlencoding::encode(&run)),
                );
                let detail: RunDetail = get_json(&client, &url).await?;
                let media: Vec<_> = detail
                    .artifacts
                    .into_iter()
                    .filter(|a| matches!(a.kind, ArtifactKind::Video | ArtifactKind::Image))
                    .collect();
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&media)?);
                } else {
                    for m in media {
                        println!("[{}] {} ({} B)", m.kind.as_str(), m.relpath, m.size);
                    }
                }
            }
        }

        Cmd::Sql { query } => {
            let url = api_url(&cli.daemon, "/api/sql");
            let res: SqlResult = post_json(&client, &url, Some(json!({ "query": query }))).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("{}", res.columns.join("\t"));
                for row in res.rows {
                    let cells: Vec<String> = row.into_iter().map(|v| v.to_string()).collect();
                    println!("{}", cells.join("\t"));
                }
            }
        }

        Cmd::Compact { run } => {
            if cli.offline || is_local_dir(&run) {
                let (detail, table) = load_local_run_dir(Path::new(&run), None)?;
                let pq = PathBuf::from(&detail.run.relpath).join("metrics.parquet");
                write_metrics_parquet(&table, &pq)?;
                if cli.json {
                    println!(
                        "{}",
                        json!({ "ok": true, "rows": table.rows.len(), "parquet": pq.to_string_lossy() })
                    );
                } else {
                    println!("compacted {} rows -> {}", table.rows.len(), pq.display());
                }
            } else {
                let url = api_url(
                    &cli.daemon,
                    &format!("/api/runs/{}/compact", urlencoding::encode(&run)),
                );
                let v: Value = post_json(&client, &url, None).await?;
                println!("{}", serde_json::to_string_pretty(&v)?);
            }
        }

        Cmd::Logs { run, tail } => {
            let url = api_url(
                &cli.daemon,
                &format!("/api/runs/{}/logs?tail={tail}", urlencoding::encode(&run)),
            );
            let v: Value = get_json(&client, &url).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "{}",
                    v.get("logs").and_then(|s| s.as_str()).unwrap_or_default()
                );
            }
        }

        Cmd::Stop { run } => {
            let url = api_url(
                &cli.daemon,
                &format!("/api/runs/{}/stop", urlencoding::encode(&run)),
            );
            let v: Value = post_json(&client, &url, None).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }

        Cmd::Ui { no_open } => {
            let url = cli.daemon.trim_end_matches('/').to_string();
            if cli.json {
                println!("{}", json!({ "url": url }));
            } else {
                println!("{url}");
                if !no_open {
                    let opener = if cfg!(target_os = "macos") {
                        "open"
                    } else {
                        "xdg-open"
                    };
                    let _ = std::process::Command::new(opener).arg(&url).spawn();
                }
            }
        }

        Cmd::Tui => {
            #[cfg(feature = "tui")]
            {
                runs_tui::run_tui(cli.daemon.clone())?;
            }
            #[cfg(not(feature = "tui"))]
            {
                bail!(
                    "runs was compiled without the `tui` feature (rebuild with `--features tui`)"
                );
            }
        }

        Cmd::Alerts { all, run, ack } => {
            if let Some(id) = ack {
                let url = api_url(&cli.daemon, &format!("/api/alerts/{id}/ack"));
                let v: Value = post_json(&client, &url, None).await?;
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            let mut qs = vec![format!("unacked={}", if all { 0 } else { 1 })];
            if let Some(r) = run {
                qs.push(format!("run_id={}", urlencoding::encode(&r)));
            }
            let url = api_url(&cli.daemon, &format!("/api/alerts?{}", qs.join("&")));
            #[derive(serde::Deserialize)]
            struct Resp {
                alerts: Vec<AlertRecord>,
            }
            let r: Resp = get_json(&client, &url).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&r.alerts)?);
            } else if r.alerts.is_empty() {
                println!("no alerts");
            } else {
                for a in r.alerts {
                    println!(
                        "#{} [{}] {} ({}) {}",
                        a.id,
                        a.severity.as_str(),
                        a.run_id,
                        a.watcher,
                        a.message
                    );
                }
            }
        }
    }

    Ok(())
}

fn decode_pairs(pairs: &[[Option<f64>; 2]]) -> Vec<MetricPoint> {
    pairs
        .iter()
        .filter_map(|p| {
            Some(MetricPoint {
                step: p[0]?,
                value: p[1].unwrap_or(f64::NAN),
            })
        })
        .collect()
}

/// Fetch series for trend analysis from runsd. The series endpoint caps at 5000 LTTB points, which
/// is exact for most runs; for longer runs the recent window is refetched at full resolution so the
/// slope/noise fit never runs on downsampled extremes.
async fn fetch_trend_series(
    client: &reqwest::Client,
    daemon: &str,
    run: &str,
    metrics: Option<&[String]>,
    window: f64,
) -> Result<(RunDetail, String, BTreeMap<String, Vec<MetricPoint>>)> {
    const MAX_POINTS: usize = 5000;
    let enc = urlencoding::encode(run);
    let detail: RunDetail = get_json(client, &api_url(daemon, &format!("/api/runs/{enc}"))).await?;
    let mfilter = metrics
        .map(|m| format!("&metrics={}", urlencoding::encode(&m.join(","))))
        .unwrap_or_default();
    let url = api_url(
        daemon,
        &format!("/api/runs/{enc}/series?points={MAX_POINTS}{mfilter}"),
    );
    let payload: SeriesPayload = get_json(client, &url).await?;
    let mut series: BTreeMap<String, Vec<MetricPoint>> = payload
        .series
        .iter()
        .map(|(k, v)| (k.clone(), decode_pairs(v)))
        .collect();

    if payload.total_rows > MAX_POINTS {
        let first = series
            .values()
            .filter_map(|s| s.first().map(|p| p.step))
            .fold(f64::INFINITY, f64::min);
        let last = series
            .values()
            .filter_map(|s| s.last().map(|p| p.step))
            .fold(f64::NEG_INFINITY, f64::max);
        if first.is_finite() && last > first {
            let cut = last - (last - first) * window;
            let url = api_url(
                daemon,
                &format!("/api/runs/{enc}/series?points={MAX_POINTS}&from={cut}{mfilter}"),
            );
            let recent: SeriesPayload = get_json(client, &url).await?;
            for (k, v) in &recent.series {
                let exact = decode_pairs(v);
                let s = series.entry(k.clone()).or_default();
                s.retain(|p| p.step < cut);
                s.extend(exact);
            }
        }
    }
    Ok((detail, payload.step_col, series))
}

/// Short human number: 4 significant-ish digits, scientific for very small/large magnitudes.
fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return format!("{v}");
    }
    let a = v.abs();
    if a != 0.0 && !(1e-3..1e5).contains(&a) {
        format!("{v:.3e}")
    } else {
        format!("{v:.4}")
    }
}

fn print_trend(report: &TrendReport, status: &str, opts: &TrendOptions) {
    let mut head = format!("{} [{status}]", report.run_id);
    if let Some(ls) = report.last_step {
        head.push_str(&format!("  {}={}", report.step_col, fmt_steps(ls)));
    }
    if let Some(p) = &report.progress {
        head.push_str(&format!(
            "/{} ({:.0}%, {})",
            fmt_steps(p.total_steps),
            p.frac * 100.0,
            p.source
        ));
    }
    if let Some(t) = &report.throughput {
        head.push_str(&format!("  {:.3} {}/s", t.steps_per_sec, report.step_col));
        if let Some(e) = t.elapsed_secs {
            head.push_str(&format!("  elapsed {}", fmt_duration(e)));
        }
    }
    if let Some(eta) = report.progress.as_ref().and_then(|p| p.eta_secs) {
        head.push_str(&format!("  eta {}", fmt_duration(eta)));
    }
    println!("{head}");
    if report.metrics.is_empty() {
        println!("no metrics");
        return;
    }
    println!(
        "trend over the last {:.0}% of {}s (linear fit; eta = extrapolation)",
        report.window_frac * 100.0,
        report.step_col
    );
    let w = report
        .metrics
        .iter()
        .map(|m| m.metric.chars().count())
        .max()
        .unwrap_or(6)
        .clamp(6, 24);
    for m in &report.metrics {
        let mut line = format!(
            "  {:<w$} {:<sw$} {:>10}  {:<11}",
            truncate(&m.metric, w),
            m.spark,
            fmt_num(m.last),
            m.state.as_str(),
            sw = opts.spark_width,
        );
        if let Some(c) = m.window_change {
            line.push_str(&format!(" Δ{}", fmt_num(c)));
            if let Some(pct) = m.window_change_pct {
                line.push_str(&format!(" ({pct:+.1}%)"));
            }
        }
        if let Some(n) = m.noise {
            line.push_str(&format!("  ±{}", fmt_num(n)));
        }
        if let (Some(b), Some(bs)) = (m.best, m.best_step) {
            line.push_str(&format!("  best {}@{}", fmt_num(b), fmt_steps(bs)));
        }
        if m.nan_count > 0 {
            line.push_str(&format!("  nan×{}", m.nan_count));
        }
        if let Some(t) = &m.target {
            let op = match t.goal {
                Goal::Min => "<=",
                Goal::Max => ">=",
            };
            let what = if t.reached {
                match t.first_reached_step {
                    Some(s) => format!("reached (first @{})", fmt_steps(s)),
                    None => "reached".into(),
                }
            } else if let Some(n) = t.eta_steps {
                let mut s = format!("~{} {}s", fmt_steps(n), report.step_col);
                if let Some(secs) = t.eta_secs {
                    s.push_str(&format!(" (~{})", fmt_duration(secs)));
                }
                s
            } else {
                "not on track".into()
            };
            line.push_str(&format!("  [{op}{}: {what}]", t.value));
        }
        println!("{}", line.trim_end());
    }
    let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for m in &report.metrics {
        groups
            .entry(m.state.as_str())
            .or_default()
            .push(m.metric.as_str());
    }
    let order = [
        "diverged",
        "worsening",
        "plateau",
        "improving",
        "rising",
        "falling",
        "insufficient",
    ];
    let parts: Vec<String> = order
        .iter()
        .filter_map(|k| {
            groups.get(k).map(|v| {
                if v.len() <= 4 {
                    format!("{k}: {}", v.join(", "))
                } else {
                    format!("{k}: {} metrics", v.len())
                }
            })
        })
        .collect();
    println!("summary: {}", parts.join(" | "));
}

fn scan_local_dir_runs(dir: &Path) -> Result<Vec<RunRecord>> {
    let mut out = Vec::new();
    if dir.join("metrics.jsonl").exists()
        || dir.join("metrics.parquet").exists()
        || dir.join("config.json").exists()
    {
        out.push(load_local_run_dir(dir, None)?.0.run);
        return Ok(out);
    }
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.is_dir()
            && (p.join("metrics.jsonl").exists()
                || p.join("metrics.parquet").exists()
                || p.join("config.json").exists())
            && let Ok((d, _)) = load_local_run_dir(&p, None)
        {
            out.push(d.run);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}
