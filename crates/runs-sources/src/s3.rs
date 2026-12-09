use crate::{Capabilities, DiscoveredFile, DiscoveredRun, RangeChunk, Source, is_run_marker_file};
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures_util::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as ObjPath;
use object_store::{ObjectStore, ObjectStoreExt};
use runs_core::model::RunStatus;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone)]
struct S3Params {
    bucket: String,
    endpoint: Option<String>,
    region: Option<String>,
    access_key_env: Option<String>,
    secret_key_env: Option<String>,
}

pub struct S3Source {
    name: String,
    prefix: String,
    params: Option<S3Params>,
    store: RwLock<Arc<dyn ObjectStore>>,
}

impl S3Source {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        bucket: String,
        prefix: String,
        endpoint: Option<String>,
        region: Option<String>,
        access_key_env: Option<String>,
        secret_key_env: Option<String>,
    ) -> Result<Self> {
        let params = S3Params {
            bucket,
            endpoint,
            region,
            access_key_env,
            secret_key_env,
        };
        let store = build_s3_store(&params)?;
        Ok(Self {
            name,
            prefix: prefix.trim_matches('/').to_string(),
            params: Some(params),
            store: RwLock::new(store),
        })
    }

    pub fn from_store(name: String, prefix: String, store: Arc<dyn ObjectStore>) -> Self {
        Self {
            name,
            prefix: prefix.trim_matches('/').to_string(),
            params: None,
            store: RwLock::new(store),
        }
    }

    async fn current_store(&self) -> Arc<dyn ObjectStore> {
        self.store.read().await.clone()
    }

    /// Rebuild the S3 client when short-lived credentials (e.g. `aws login` / SSO) expire.
    async fn maybe_refresh(&self, err: &anyhow::Error) -> bool {
        let msg = format!("{err:#}");
        let is_auth = msg.contains("403")
            || msg.contains("401")
            || msg.contains("ExpiredToken")
            || msg.contains("InvalidToken")
            || msg.contains("RequestExpired");
        if !is_auth {
            return false;
        }
        let Some(params) = self.params.clone() else {
            return false;
        };
        let rebuilt = tokio::task::spawn_blocking(move || build_s3_store(&params))
            .await
            .ok()
            .and_then(|r| r.ok());
        if let Some(new_store) = rebuilt {
            *self.store.write().await = new_store;
            tracing::info!(source = %self.name, "refreshed S3 credentials after auth error");
            true
        } else {
            false
        }
    }

    fn obj_path(&self, run_relpath: &str, file_relpath: &str) -> ObjPath {
        let mut parts = Vec::new();
        if !self.prefix.is_empty() {
            parts.push(self.prefix.as_str());
        }
        let r = run_relpath.trim_matches('/');
        if !r.is_empty() && r != "." {
            parts.push(r);
        }
        parts.push(file_relpath.trim_start_matches('/'));
        ObjPath::from(parts.join("/"))
    }

    async fn discover_with(&self, store: &Arc<dyn ObjectStore>) -> Result<Vec<DiscoveredRun>> {
        let list_prefix = if self.prefix.is_empty() {
            None
        } else {
            Some(ObjPath::from(self.prefix.clone()))
        };

        let mut grouped: BTreeMap<String, Vec<DiscoveredFile>> = BTreeMap::new();
        let mut stream = store.list(list_prefix.as_ref());
        while let Some(meta) = stream.try_next().await? {
            let full = meta.location.to_string();
            let rel = if self.prefix.is_empty() {
                full
            } else {
                full.strip_prefix(&format!("{}/", self.prefix))
                    .unwrap_or(&full)
                    .to_string()
            };
            let (run_dir, file_name) = match rel.rsplit_once('/') {
                Some((d, f)) => (d.to_string(), f.to_string()),
                None => (".".to_string(), rel),
            };
            grouped.entry(run_dir).or_default().push(DiscoveredFile {
                relpath: file_name,
                size: meta.size,
                mtime: Some(meta.last_modified.timestamp()),
            });
        }

        let mut runs = Vec::new();
        for (relpath, mut files) in grouped {
            if !files.iter().any(|f| is_run_marker_file(&f.relpath)) {
                continue;
            }
            files.sort_by(|a, b| a.relpath.cmp(&b.relpath));
            let name = Path::new(&relpath)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&relpath)
                .to_string();
            runs.push(DiscoveredRun {
                relpath,
                name,
                status: RunStatus::Stopped,
                external_url: None,
                files,
            });
        }
        Ok(runs)
    }

    async fn read_range_with(
        &self,
        store: &Arc<dyn ObjectStore>,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk> {
        let loc = self.obj_path(run_relpath, file_relpath);
        let head = store.head(&loc).await?;
        let len = head.size;
        if len == offset {
            return Ok(RangeChunk {
                data: Vec::new(),
                new_offset: offset,
                truncated: false,
            });
        }
        let (start, truncated) = if len < offset {
            (0, true)
        } else {
            (offset, false)
        };
        let bytes = store.get_range(&loc, start..len).await?;
        Ok(RangeChunk {
            new_offset: start + bytes.len() as u64,
            data: bytes.to_vec(),
            truncated,
        })
    }

    async fn fetch_artifact_with(
        &self,
        store: &Arc<dyn ObjectStore>,
        run_relpath: &str,
        file_relpath: &str,
        dest: &Path,
    ) -> Result<()> {
        let loc = self.obj_path(run_relpath, file_relpath);
        let bytes = store.get(&loc).await?.bytes().await?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(dest, &bytes).await?;
        Ok(())
    }
}

#[async_trait]
impl Source for S3Source {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "s3"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            live_watch: false,
            logs: false,
            stop: false,
        }
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRun>> {
        let store = self.current_store().await;
        match self.discover_with(&store).await {
            Ok(v) => Ok(v),
            Err(e) if self.maybe_refresh(&e).await => {
                let fresh = self.current_store().await;
                self.discover_with(&fresh).await
            }
            Err(e) => Err(e),
        }
    }

    async fn read_range(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk> {
        let store = self.current_store().await;
        match self
            .read_range_with(&store, run_relpath, file_relpath, offset)
            .await
        {
            Ok(v) => Ok(v),
            Err(e) if self.maybe_refresh(&e).await => {
                let fresh = self.current_store().await;
                self.read_range_with(&fresh, run_relpath, file_relpath, offset)
                    .await
            }
            Err(e) => Err(e),
        }
    }

    async fn fetch_artifact(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        dest: &Path,
    ) -> Result<()> {
        let store = self.current_store().await;
        match self
            .fetch_artifact_with(&store, run_relpath, file_relpath, dest)
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if self.maybe_refresh(&e).await => {
                let fresh = self.current_store().await;
                self.fetch_artifact_with(&fresh, run_relpath, file_relpath, dest)
                    .await
            }
            Err(e) => Err(e),
        }
    }
}

fn build_s3_store(params: &S3Params) -> Result<Arc<dyn ObjectStore>> {
    let mut builder = AmazonS3Builder::from_env().with_bucket_name(&params.bucket);

    let mut ak = params
        .access_key_env
        .as_deref()
        .and_then(|k| std::env::var(k).ok())
        .or_else(|| std::env::var("AWS_ACCESS_KEY_ID").ok());
    let mut sk = params
        .secret_key_env
        .as_deref()
        .and_then(|k| std::env::var(k).ok())
        .or_else(|| std::env::var("AWS_SECRET_ACCESS_KEY").ok());
    let mut token = std::env::var("AWS_SESSION_TOKEN").ok();
    let mut resolved_endpoint = params.endpoint.clone();

    let is_tigris = params
        .endpoint
        .as_deref()
        .is_some_and(|e| e.contains("t3.storage.dev") || e.contains("tigris"));
    if is_tigris
        && (ak.is_none() || sk.is_none())
        && let Some((t_ak, t_sk, t_ep)) = load_tigris_credentials()
    {
        if ak.is_none() {
            ak = Some(t_ak);
        }
        if sk.is_none() {
            sk = Some(t_sk);
        }
        if resolved_endpoint.is_none() {
            resolved_endpoint = t_ep;
        }
    } else if !is_tigris
        && resolved_endpoint.is_none()
        && (ak.is_none() || sk.is_none())
        && let Some((a_ak, a_sk, a_tok)) = load_aws_cli_credentials()
    {
        ak = Some(a_ak);
        sk = Some(a_sk);
        token = a_tok;
    }

    if let Some(ep) = &resolved_endpoint {
        builder = builder.with_endpoint(ep);
        if ep.starts_with("http://") {
            builder = builder.with_allow_http(true);
        }
    }
    if let Some(reg) = &params.region {
        builder = builder.with_region(reg);
    } else if resolved_endpoint.is_some() {
        builder = builder.with_region("auto");
    }

    if let Some(val) = ak {
        builder = builder.with_access_key_id(val);
    }
    if let Some(val) = sk {
        builder = builder.with_secret_access_key(val);
    }
    if let Some(val) = token {
        builder = builder.with_token(val);
    }

    let store = builder
        .build()
        .with_context(|| format!("building S3/Tigris client for bucket '{}'", params.bucket))?;
    Ok(Arc::new(store))
}

fn load_aws_cli_credentials() -> Option<(String, String, Option<String>)> {
    let out = std::process::Command::new("aws")
        .args(["configure", "export-credentials", "--format", "process"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let ak = val.get("AccessKeyId")?.as_str()?.to_string();
    let sk = val.get("SecretAccessKey")?.as_str()?.to_string();
    let tok = val
        .get("SessionToken")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    if ak.is_empty() || sk.is_empty() {
        return None;
    }
    Some((ak, sk, tok))
}

fn load_tigris_credentials() -> Option<(String, String, Option<String>)> {
    let path = runs_core::config::expand_tilde("~/.tigris/config.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let saved = val.get("credentials")?.get("saved")?;
    let ak = saved.get("accessKeyId")?.as_str()?.to_string();
    let sk = saved.get("secretAccessKey")?.as_str()?.to_string();
    let ep = saved
        .get("endpoint")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    if ak.is_empty() || sk.is_empty() {
        return None;
    }
    Some((ak, sk, ep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;

    #[tokio::test]
    async fn s3_adapter_discovers_and_reads_byte_ranges() {
        let mem = Arc::new(InMemory::new());
        let p = ObjPath::from("runs/exp1/metrics.jsonl");
        mem.put(&p, "{\"step\":1,\"loss\":0.9}\n".into())
            .await
            .unwrap();
        let src = S3Source::from_store("s3-test".into(), "runs".into(), mem.clone());

        let discovered = src.discover().await.unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].relpath, "exp1");

        let c1 = src.read_range("exp1", "metrics.jsonl", 0).await.unwrap();
        assert_eq!(c1.new_offset, 22);
        assert!(!c1.truncated);

        mem.put(
            &p,
            "{\"step\":1,\"loss\":0.9}\n{\"step\":2,\"loss\":0.5}\n".into(),
        )
        .await
        .unwrap();
        let c2 = src
            .read_range("exp1", "metrics.jsonl", c1.new_offset)
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(c2.data).unwrap(),
            "{\"step\":2,\"loss\":0.5}\n"
        );
        assert_eq!(c2.new_offset, 44);
    }
}
