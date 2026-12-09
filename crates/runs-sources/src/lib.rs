pub mod local;
pub mod modal;
pub mod plugin;
pub mod s3;
pub mod ssh;

use anyhow::Result;
use async_trait::async_trait;
use runs_core::config::SourceConfig;
use runs_core::model::RunStatus;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredFile {
    pub relpath: String,
    pub size: u64,
    pub mtime: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredRun {
    pub relpath: String,
    pub name: String,
    pub status: RunStatus,
    pub external_url: Option<String>,
    pub files: Vec<DiscoveredFile>,
}

#[derive(Debug, Clone)]
pub struct RangeChunk {
    pub data: Vec<u8>,
    pub new_offset: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Capabilities {
    pub live_watch: bool,
    pub logs: bool,
    pub stop: bool,
}

#[async_trait]
pub trait Source: Send + Sync {
    fn name(&self) -> &str;
    fn kind(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;

    async fn discover(&self) -> Result<Vec<DiscoveredRun>>;
    async fn read_range(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk>;
    async fn fetch_artifact(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        dest: &Path,
    ) -> Result<()>;

    async fn logs(&self, _run_relpath: &str, _tail: usize) -> Result<String> {
        anyhow::bail!(
            "source '{}' ({}) does not support logs",
            self.name(),
            self.kind()
        )
    }

    async fn stop(&self, _run_relpath: &str) -> Result<()> {
        anyhow::bail!(
            "source '{}' ({}) does not support stop",
            self.name(),
            self.kind()
        )
    }

    fn local_root(&self) -> Option<PathBuf> {
        None
    }
}

pub fn is_run_marker_file(filename: &str) -> bool {
    matches!(
        filename,
        "metrics.jsonl"
            | "metrics.parquet"
            | "config.json"
            | "config.yaml"
            | "config.yml"
            | "config.toml"
    )
}

pub fn build_source(cfg: &SourceConfig, data_dir: &Path) -> Result<Arc<dyn Source>> {
    match cfg {
        SourceConfig::Local {
            name,
            path,
            max_depth,
            ..
        } => Ok(Arc::new(local::LocalSource::new(
            name.clone(),
            runs_core::config::expand_tilde(path),
            *max_depth,
        ))),
        SourceConfig::Modal {
            name,
            volume,
            prefix,
            app,
            ..
        } => Ok(Arc::new(modal::ModalSource::new(
            name.clone(),
            volume.clone(),
            prefix.clone(),
            app.clone(),
        ))),
        SourceConfig::Ssh {
            name,
            host,
            path,
            port,
            user,
            max_depth,
            ..
        } => Ok(Arc::new(ssh::SshSource::new(
            name.clone(),
            host.clone(),
            path.clone(),
            *port,
            user.clone(),
            *max_depth,
            data_dir.join("ssh"),
        ))),
        SourceConfig::S3 {
            name,
            bucket,
            prefix,
            endpoint,
            region,
            access_key_env,
            secret_key_env,
            ..
        } => Ok(Arc::new(s3::S3Source::new(
            name.clone(),
            bucket.clone(),
            prefix.clone(),
            endpoint.clone(),
            region.clone(),
            access_key_env.clone(),
            secret_key_env.clone(),
        )?)),
        SourceConfig::Plugin {
            name,
            command,
            args,
            ..
        } => Ok(Arc::new(plugin::PluginSource::new(
            name.clone(),
            runs_core::config::expand_tilde(command)
                .to_string_lossy()
                .into_owned(),
            args.clone(),
        ))),
    }
}
