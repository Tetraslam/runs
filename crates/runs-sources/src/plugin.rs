use crate::{Capabilities, DiscoveredRun, RangeChunk, Source};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// External compute-backend plugin speaking newline-delimited JSON-RPC over stdin/stdout.
pub struct PluginSource {
    name: String,
    command: String,
    args: Vec<String>,
}

#[derive(Serialize)]
struct RpcRequest<'a> {
    id: u64,
    method: &'a str,
    params: Value,
}

#[derive(Deserialize)]
struct RpcResponse {
    result: Option<Value>,
    error: Option<String>,
}

impl PluginSource {
    pub fn new(name: String, command: String, args: Vec<String>) -> Self {
        Self {
            name,
            command,
            args,
        }
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut child = Command::new(&self.command)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("spawning plugin source '{}'", self.command))?;

        let req = serde_json::to_string(&RpcRequest {
            id: 1,
            method,
            params,
        })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(req.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.shutdown().await?;
        }

        let stdout = child.stdout.take().context("plugin missing stdout")?;
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            reader.read_line(&mut line),
        )
        .await
        .context("plugin RPC timed out")??;

        let _ = child.wait().await;

        let resp: RpcResponse = serde_json::from_str(line.trim()).with_context(|| {
            format!(
                "invalid JSON-RPC response from '{}': {}",
                self.command,
                line.trim()
            )
        })?;
        if let Some(err) = resp.error {
            bail!("plugin '{}' error on {method}: {err}", self.name);
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }
}

#[async_trait]
impl Source for PluginSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "plugin"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            live_watch: false,
            logs: true,
            stop: true,
        }
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRun>> {
        let val = self.call("discover", json!({})).await?;
        let runs: Vec<DiscoveredRun> = serde_json::from_value(val)?;
        Ok(runs)
    }

    async fn read_range(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk> {
        let val = self
            .call(
                "read_range",
                json!({ "run": run_relpath, "file": file_relpath, "offset": offset }),
            )
            .await?;
        #[derive(Deserialize)]
        struct Resp {
            data_base64: String,
            new_offset: u64,
            #[serde(default)]
            truncated: bool,
        }
        let r: Resp = serde_json::from_value(val)?;
        let data = base64::engine::general_purpose::STANDARD.decode(&r.data_base64)?;
        Ok(RangeChunk {
            data,
            new_offset: r.new_offset,
            truncated: r.truncated,
        })
    }

    async fn fetch_artifact(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        dest: &Path,
    ) -> Result<()> {
        let chunk = self.read_range(run_relpath, file_relpath, 0).await?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(dest, &chunk.data).await?;
        Ok(())
    }

    async fn logs(&self, run_relpath: &str, tail: usize) -> Result<String> {
        let val = self
            .call("logs", json!({ "run": run_relpath, "tail": tail }))
            .await?;
        Ok(val.as_str().unwrap_or_default().to_string())
    }

    async fn stop(&self, run_relpath: &str) -> Result<()> {
        let _ = self.call("stop", json!({ "run": run_relpath })).await?;
        Ok(())
    }
}
