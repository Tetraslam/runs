use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Stopped,
    Failed,
    Unknown,
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "stopped" | "done" | "completed" => Self::Stopped,
            "failed" | "crashed" | "error" => Self::Failed,
            _ => Self::Unknown,
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Checkpoint,
    Video,
    Image,
    Audio,
    Eval,
    Config,
    Metrics,
    Other,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Checkpoint => "checkpoint",
            Self::Video => "video",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Eval => "eval",
            Self::Config => "config",
            Self::Metrics => "metrics",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "checkpoint" => Self::Checkpoint,
            "video" => Self::Video,
            "image" => Self::Image,
            "audio" => Self::Audio,
            "eval" => Self::Eval,
            "config" => Self::Config,
            "metrics" => Self::Metrics,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warn,
    Crit,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Crit => "crit",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "crit" | "critical" | "error" => Self::Crit,
            "warn" | "warning" => Self::Warn,
            _ => Self::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestartMarker {
    pub line_no: usize,
    pub prev_step: f64,
    pub next_step: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    pub step: f64,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSummary {
    pub metric: String,
    pub last_step: f64,
    pub last_val: f64,
    pub min_val: f64,
    pub max_val: f64,
    pub ema_val: f64,
    pub has_nan: bool,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub relpath: String,
    pub kind: ArtifactKind,
    pub size: u64,
    pub mtime: Option<i64>,
    pub inferred_step: Option<i64>,
    pub cached_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRecord {
    pub id: i64,
    pub run_id: String,
    pub watcher: String,
    pub severity: Severity,
    pub dedupe_key: String,
    pub message: String,
    pub step: Option<f64>,
    pub created_at: DateTime<Utc>,
    pub acked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub source: String,
    pub name: String,
    pub relpath: String,
    pub uri: String,
    pub status: RunStatus,
    pub external_url: Option<String>,
    pub step_col: String,
    pub last_step: Option<f64>,
    pub row_count: usize,
    pub restarts: Vec<RestartMarker>,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub latest_metrics: BTreeMap<String, MetricSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunDetail {
    pub run: RunRecord,
    pub config: BTreeMap<String, serde_json::Value>,
    pub artifacts: Vec<ArtifactRecord>,
    pub alerts: Vec<AlertRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeriesPayload {
    pub run_id: String,
    pub step_col: String,
    pub total_rows: usize,
    pub restarts: Vec<RestartMarker>,
    pub series: BTreeMap<String, Vec<[Option<f64>; 2]>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigDiffRow {
    pub key: String,
    pub a: Option<serde_json::Value>,
    pub b: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricDiffRow {
    pub metric: String,
    pub step_a: Option<f64>,
    pub val_a: Option<f64>,
    pub step_b: Option<f64>,
    pub val_b: Option<f64>,
    pub delta: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    pub run_a: String,
    pub run_b: String,
    pub target_step: Option<f64>,
    pub config_diffs: Vec<ConfigDiffRow>,
    pub metric_diffs: Vec<MetricDiffRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceHealth {
    pub name: String,
    pub kind: String,
    pub ok: bool,
    pub run_count: usize,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SseEvent {
    RunUpdated {
        run_id: String,
        status: RunStatus,
        last_step: Option<f64>,
    },
    MetricsAppended {
        run_id: String,
        new_rows: usize,
        last_step: Option<f64>,
    },
    AlertFired {
        alert: AlertRecord,
    },
    SourceSynced {
        source: String,
        run_count: usize,
        ok: bool,
    },
}

/// Stable, filesystem-safe directory name for a run's local cache.
pub fn safe_run_dir_name(run_id: &str) -> String {
    let mut slug: String = run_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if slug.len() > 48 {
        slug.truncate(48);
    }
    let hash = Sha256::digest(run_id.as_bytes());
    let short_hex = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3]
    );
    format!("{slug}-{short_hex}")
}

pub fn infer_artifact_kind(relpath: &str) -> ArtifactKind {
    let lower = relpath.to_ascii_lowercase();
    let file_name = Path::new(&lower)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    if file_name == "metrics.jsonl" || file_name == "metrics.parquet" || file_name == "sys.jsonl" {
        return ArtifactKind::Metrics;
    }
    if file_name == "config.json"
        || file_name == "config.yaml"
        || file_name == "config.yml"
        || file_name == "config.toml"
        || file_name == "meta.json"
    {
        return ArtifactKind::Config;
    }
    if file_name.ends_with(".pt")
        || file_name.ends_with(".pth")
        || file_name.ends_with(".safetensors")
        || file_name.ends_with(".ckpt")
        || file_name.ends_with(".onnx")
        || file_name.ends_with(".gguf")
    {
        return ArtifactKind::Checkpoint;
    }
    if file_name.ends_with(".mp4")
        || file_name.ends_with(".webm")
        || file_name.ends_with(".mov")
        || file_name.ends_with(".gif")
    {
        return ArtifactKind::Video;
    }
    if file_name.ends_with(".png")
        || file_name.ends_with(".jpg")
        || file_name.ends_with(".jpeg")
        || file_name.ends_with(".webp")
    {
        return ArtifactKind::Image;
    }
    if file_name.ends_with(".wav") || file_name.ends_with(".mp3") || file_name.ends_with(".ogg") {
        return ArtifactKind::Audio;
    }
    if file_name == "ratings.json"
        || file_name.contains("eval")
        || file_name.ends_with(".csv")
        || file_name.ends_with(".parquet")
    {
        return ArtifactKind::Eval;
    }
    ArtifactKind::Other
}

/// Extract a trailing or embedded step integer from checkpoint/media names like `policy-4800.pt` or `watch-2000-self.mp4`.
pub fn infer_step_from_name(relpath: &str) -> Option<i64> {
    let stem = Path::new(relpath).file_stem()?.to_str()?;
    let mut best: Option<i64> = None;
    for part in stem.split(['-', '_', '.']) {
        if !part.is_empty()
            && part.chars().all(|c| c.is_ascii_digit())
            && let Ok(v) = part.parse::<i64>()
        {
            best = Some(v);
        }
    }
    best
}

pub fn encode_opt_f64(v: f64) -> Option<f64> {
    if v.is_finite() { Some(v) } else { None }
}
