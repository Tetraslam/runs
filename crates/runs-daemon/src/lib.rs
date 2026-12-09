pub mod api;
pub mod sync;
pub mod watchers;

use anyhow::Result;
use chrono::{DateTime, Utc};
use runs_core::config::{AppConfig, SourceConfig};
use runs_core::model::{SourceHealth, SseEvent, safe_run_dir_name};
use runs_core::store::Store;
use runs_sources::{Source, build_source};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{RwLock, broadcast};

pub struct RegisteredSource {
    pub config: SourceConfig,
    pub source: Arc<dyn Source>,
    pub health: RwLock<SourceHealth>,
    pub sync_lock: tokio::sync::Mutex<()>,
}

pub type StepClockMap = HashMap<String, (Option<f64>, DateTime<Utc>)>;

pub struct DaemonState {
    pub config: AppConfig,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub store: Mutex<Store>,
    pub sources: HashMap<String, Arc<RegisteredSource>>,
    pub events: broadcast::Sender<SseEvent>,
    pub http: reqwest::Client,
    pub watcher_debounce: Mutex<HashMap<(String, String), DateTime<Utc>>>,
    pub last_step_change: Mutex<StepClockMap>,
}

impl DaemonState {
    pub fn new(config: AppConfig) -> Result<Arc<Self>> {
        let data_dir = config.daemon.resolved_data_dir();
        let cache_dir = data_dir.join("cache");
        std::fs::create_dir_all(&cache_dir)?;

        let store = Store::open(&data_dir.join("index.db"))?;
        let mut sources = HashMap::new();
        for sc in &config.sources {
            match build_source(sc, &data_dir) {
                Ok(src) => {
                    let health = SourceHealth {
                        name: sc.name().to_string(),
                        kind: sc.kind().to_string(),
                        ok: true,
                        run_count: 0,
                        last_sync_at: None,
                        consecutive_failures: 0,
                        last_error: None,
                    };
                    sources.insert(
                        sc.name().to_string(),
                        Arc::new(RegisteredSource {
                            config: sc.clone(),
                            source: src,
                            health: RwLock::new(health),
                            sync_lock: tokio::sync::Mutex::new(()),
                        }),
                    );
                }
                Err(e) => {
                    tracing::error!(source = sc.name(), error = %e, "failed to initialize source");
                }
            }
        }

        let (events, _) = broadcast::channel(512);
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()?;

        Ok(Arc::new(Self {
            config,
            data_dir,
            cache_dir,
            store: Mutex::new(store),
            sources,
            events,
            http,
            watcher_debounce: Mutex::new(HashMap::new()),
            last_step_change: Mutex::new(HashMap::new()),
        }))
    }

    pub fn run_cache_dir(&self, run_id: &str) -> PathBuf {
        self.cache_dir.join(safe_run_dir_name(run_id))
    }

    pub fn emit(&self, ev: SseEvent) {
        let _ = self.events.send(ev);
    }

    pub async fn source_health_list(&self) -> Vec<SourceHealth> {
        let mut out = Vec::with_capacity(self.sources.len());
        for s in self.sources.values() {
            out.push(s.health.read().await.clone());
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}
