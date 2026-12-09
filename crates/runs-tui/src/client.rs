use futures_util::StreamExt;
use opentui::prelude::AppProxy;
use runs_core::model::{
    AlertRecord, DiffReport, RunDetail, RunRecord, SeriesPayload, SourceHealth, SseEvent,
};
use serde::Deserialize;
use std::path::PathBuf;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum NetCmd {
    RefreshAll,
    FetchSeries(String),
    FetchDetail(String),
    FetchDiff(String, String),
    FetchMedia {
        slot: usize,
        run_id: String,
        relpath: String,
        sheet: bool,
    },
    SyncAll,
    AckAlert(i64),
}

#[derive(Debug, Clone)]
pub enum UiMsg {
    Snapshot {
        runs: Vec<RunRecord>,
        sources: Vec<SourceHealth>,
        alerts: Vec<AlertRecord>,
        online: bool,
    },
    Series(SeriesPayload),
    Detail(Box<RunDetail>),
    Diff(DiffReport),
    MediaReady {
        slot: usize,
        run_id: String,
        relpath: String,
        sheet: bool,
        cached_path: Option<PathBuf>,
        bytes: Vec<u8>,
    },
    StatusNote(String),
    Sse(SseEvent),
}

pub fn spawn_worker(daemon_url: String, proxy: AppProxy) -> mpsc::UnboundedSender<NetCmd> {
    let (tx, mut rx) = mpsc::unbounded_channel::<NetCmd>();
    let base = daemon_url.trim_end_matches('/').to_string();

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime for runs-tui");

        rt.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client");

            // Background SSE subscriber pushing live updates into the UI thread.
            {
                let sse_base = base.clone();
                let sse_proxy = proxy.clone();
                let sse_client = reqwest::Client::new();
                tokio::spawn(async move {
                    let mut backoff = 1u64;
                    loop {
                        let url = format!("{sse_base}/api/events");
                        match sse_client.get(&url).send().await {
                            Ok(resp) if resp.status().is_success() => {
                                backoff = 1;
                                let mut stream = resp.bytes_stream();
                                let mut buf = String::new();
                                while let Some(Ok(chunk)) = stream.next().await {
                                    buf.push_str(&String::from_utf8_lossy(&chunk));
                                    while let Some(nl) = buf.find('\n') {
                                        let line = buf[..nl].trim().to_string();
                                        buf.drain(..=nl);
                                        if let Some(raw) = line.strip_prefix("data:")
                                            && let Ok(ev) =
                                                serde_json::from_str::<SseEvent>(raw.trim())
                                            && sse_proxy.send(UiMsg::Sse(ev)).is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
                        backoff = (backoff * 2).min(10);
                    }
                });
            }

            // Handle commands from the UI thread concurrently.
            while let Some(cmd) = rx.recv().await {
                let c = client.clone();
                let b = base.clone();
                let p = proxy.clone();
                tokio::spawn(async move {
                    handle_cmd(&c, &b, &p, cmd).await;
                });
            }
        });
    });

    tx
}

async fn handle_cmd(client: &reqwest::Client, base: &str, proxy: &AppProxy, cmd: NetCmd) {
    match cmd {
        NetCmd::RefreshAll => {
            #[derive(Deserialize)]
            struct RunsResp {
                runs: Vec<RunRecord>,
            }
            #[derive(Deserialize)]
            struct SrcResp {
                sources: Vec<SourceHealth>,
            }
            #[derive(Deserialize)]
            struct AlertsResp {
                alerts: Vec<AlertRecord>,
            }
            let r_fut = async {
                client
                    .get(format!("{base}/api/runs?limit=300"))
                    .send()
                    .await?
                    .json::<RunsResp>()
                    .await
            };
            let s_fut = async {
                client
                    .get(format!("{base}/api/sources"))
                    .send()
                    .await?
                    .json::<SrcResp>()
                    .await
            };
            let a_fut = async {
                client
                    .get(format!("{base}/api/alerts?unacked=0"))
                    .send()
                    .await?
                    .json::<AlertsResp>()
                    .await
            };
            let (r, s, a) = tokio::join!(r_fut, s_fut, a_fut);
            let online = r.is_ok();
            let _ = proxy.send(UiMsg::Snapshot {
                runs: r.map(|v| v.runs).unwrap_or_default(),
                sources: s.map(|v| v.sources).unwrap_or_default(),
                alerts: a.map(|v| v.alerts).unwrap_or_default(),
                online,
            });
        }
        NetCmd::FetchSeries(id) => {
            let url = format!(
                "{base}/api/runs/{}/series?points=320",
                urlencoding::encode(&id)
            );
            if let Ok(resp) = client.get(&url).send().await
                && let Ok(payload) = resp.json::<SeriesPayload>().await
            {
                let _ = proxy.send(UiMsg::Series(payload));
            }
        }
        NetCmd::FetchDetail(id) => {
            let url = format!("{base}/api/runs/{}", urlencoding::encode(&id));
            if let Ok(resp) = client.get(&url).send().await
                && let Ok(detail) = resp.json::<RunDetail>().await
            {
                let _ = proxy.send(UiMsg::Detail(Box::new(detail)));
            }
        }
        NetCmd::FetchDiff(a, b) => {
            let url = format!(
                "{base}/api/diff?runs={},{}",
                urlencoding::encode(&a),
                urlencoding::encode(&b)
            );
            if let Ok(resp) = client.get(&url).send().await
                && let Ok(rep) = resp.json::<DiffReport>().await
            {
                let _ = proxy.send(UiMsg::Diff(rep));
            }
        }
        NetCmd::FetchMedia {
            slot,
            run_id,
            relpath,
            sheet,
        } => {
            let qs = if sheet { "?sheet=1" } else { "" };
            let url = format!(
                "{base}/api/runs/{}/artifacts/{relpath}{qs}",
                urlencoding::encode(&run_id)
            );
            if let Ok(resp) = client.get(&url).send().await
                && resp.status().is_success()
            {
                let cached_path = resp
                    .headers()
                    .get("x-runs-cached-path")
                    .and_then(|v| v.to_str().ok())
                    .map(PathBuf::from);
                if let Ok(bytes) = resp.bytes().await {
                    let _ = proxy.send(UiMsg::MediaReady {
                        slot,
                        run_id,
                        relpath,
                        sheet,
                        cached_path,
                        bytes: bytes.to_vec(),
                    });
                }
            }
        }
        NetCmd::SyncAll => {
            let _ = proxy.send(UiMsg::StatusNote("syncing sources...".into()));
            let res = client
                .post(format!("{base}/api/sources/all/sync"))
                .send()
                .await;
            match res {
                Ok(r) if r.status().is_success() => {
                    let _ = proxy.send(UiMsg::StatusNote("synced all sources".into()));
                }
                _ => {
                    let _ = proxy.send(UiMsg::StatusNote("sync failed".into()));
                }
            }
        }
        NetCmd::AckAlert(id) => {
            let _ = client
                .post(format!("{base}/api/alerts/{id}/ack"))
                .send()
                .await;
        }
    }
}
