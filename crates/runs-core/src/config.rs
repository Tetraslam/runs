use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    #[serde(default)]
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
    #[serde(default)]
    pub builtin_watchers: BuiltinWatcherConfig,
    #[serde(default)]
    pub watchers: Vec<CustomWatcherConfig>,
    #[serde(default)]
    pub sinks: Vec<AlertSinkConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default)]
    pub data_dir: Option<String>,
    #[serde(default = "default_poll_secs")]
    pub default_poll_secs: u64,
    #[serde(default = "default_true")]
    pub auto_compact: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            data_dir: None,
            default_poll_secs: default_poll_secs(),
            auto_compact: true,
        }
    }
}

impl DaemonConfig {
    pub fn resolved_data_dir(&self) -> PathBuf {
        if let Some(d) = &self.data_dir {
            expand_tilde(d)
        } else {
            default_data_dir()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SourceConfig {
    Local {
        name: String,
        path: String,
        #[serde(default = "default_max_depth")]
        max_depth: usize,
        #[serde(default)]
        step_col: Option<String>,
        #[serde(default)]
        poll_secs: Option<u64>,
    },
    Modal {
        name: String,
        volume: String,
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        step_col: Option<String>,
        #[serde(default)]
        poll_secs: Option<u64>,
    },
    Ssh {
        name: String,
        host: String,
        path: String,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        user: Option<String>,
        #[serde(default = "default_max_depth")]
        max_depth: usize,
        #[serde(default)]
        step_col: Option<String>,
        #[serde(default)]
        poll_secs: Option<u64>,
    },
    S3 {
        name: String,
        bucket: String,
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        endpoint: Option<String>,
        #[serde(default)]
        region: Option<String>,
        #[serde(default)]
        access_key_env: Option<String>,
        #[serde(default)]
        secret_key_env: Option<String>,
        #[serde(default)]
        step_col: Option<String>,
        #[serde(default)]
        poll_secs: Option<u64>,
    },
    Plugin {
        name: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        step_col: Option<String>,
        #[serde(default)]
        poll_secs: Option<u64>,
    },
}

impl SourceConfig {
    pub fn name(&self) -> &str {
        match self {
            Self::Local { name, .. }
            | Self::Modal { name, .. }
            | Self::Ssh { name, .. }
            | Self::S3 { name, .. }
            | Self::Plugin { name, .. } => name,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::Modal { .. } => "modal",
            Self::Ssh { .. } => "ssh",
            Self::S3 { .. } => "s3",
            Self::Plugin { .. } => "plugin",
        }
    }

    pub fn poll_secs(&self, fallback: u64) -> u64 {
        let p = match self {
            Self::Local { poll_secs, .. }
            | Self::Modal { poll_secs, .. }
            | Self::Ssh { poll_secs, .. }
            | Self::S3 { poll_secs, .. }
            | Self::Plugin { poll_secs, .. } => *poll_secs,
        };
        p.unwrap_or(fallback).max(2)
    }

    pub fn step_col(&self) -> Option<&str> {
        match self {
            Self::Local { step_col, .. }
            | Self::Modal { step_col, .. }
            | Self::Ssh { step_col, .. }
            | Self::S3 { step_col, .. }
            | Self::Plugin { step_col, .. } => step_col.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltinWatcherConfig {
    #[serde(default = "default_true")]
    pub nan: bool,
    #[serde(default = "default_stalled_secs")]
    pub stalled_secs: u64,
    #[serde(default = "default_true")]
    pub on_finish: bool,
    #[serde(default = "default_true")]
    pub on_crash: bool,
}

impl Default for BuiltinWatcherConfig {
    fn default() -> Self {
        Self {
            nan: true,
            stalled_secs: default_stalled_secs(),
            on_finish: true,
            on_crash: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomWatcherConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default = "default_watcher_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_watcher_debounce")]
    pub debounce_secs: u64,
    #[serde(default)]
    pub allow_stop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AlertSinkConfig {
    Eventsd {
        #[serde(default = "default_eventsd_url")]
        url: String,
    },
    Ntfy {
        #[serde(default)]
        url: Option<String>,
        #[serde(default = "default_notify_cmd")]
        command: String,
    },
    Webhook {
        url: String,
    },
}

fn default_bind() -> String {
    "127.0.0.1:4730".to_string()
}

fn default_poll_secs() -> u64 {
    20
}

fn default_max_depth() -> usize {
    3
}

fn default_true() -> bool {
    true
}

fn default_stalled_secs() -> u64 {
    900
}

fn default_watcher_timeout() -> u64 {
    5
}

fn default_watcher_debounce() -> u64 {
    30
}

fn default_eventsd_url() -> String {
    "http://127.0.0.1:4731/emit".to_string()
}

fn default_notify_cmd() -> String {
    "notify".to_string()
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if path == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    PathBuf::from(path)
}

pub fn default_config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("runs")
        .join("config.toml")
}

pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("runs")
}

impl AppConfig {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        toml::from_str(&raw).with_context(|| format!("parsing config {}", path.display()))
    }
}

pub fn starter_toml() -> &'static str {
    r#"[daemon]
bind = "127.0.0.1:4730"
default_poll_secs = 20
auto_compact = true

[builtin_watchers]
nan = true
stalled_secs = 900
on_finish = true
on_crash = true

# Local run directory (live-tailed via inotify)
# [[sources]]
# name = "local"
# kind = "local"
# path = "~/Programming/athanor/out/rally/runs"

# Modal volume + live app status
# [[sources]]
# name = "rally-modal"
# kind = "modal"
# volume = "rally-runs"
# app = "rally"
# poll_secs = 20

# SSH / Tailscale node
# [[sources]]
# name = "homelab"
# kind = "ssh"
# host = "homelab"
# path = "~/runs"
# poll_secs = 15

# S3 or Tigris bucket
# [[sources]]
# name = "tigris"
# kind = "s3"
# bucket = "my-runs"
# prefix = "runs/"
# endpoint = "https://t3.storage.dev"
# region = "auto"
# poll_secs = 30

# Alert sinks (uncomment what you run)
# [[sinks]]
# kind = "eventsd"
# url = "http://127.0.0.1:4731/emit"

# [[sinks]]
# kind = "ntfy"
# command = "notify"
"#
}
