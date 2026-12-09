use crate::{Capabilities, DiscoveredFile, DiscoveredRun, RangeChunk, Source, is_run_marker_file};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use runs_core::model::RunStatus;
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub struct SshSource {
    name: String,
    host: String,
    remote_root: String,
    port: Option<u16>,
    user: Option<String>,
    max_depth: usize,
    socket_dir: PathBuf,
}

impl SshSource {
    pub fn new(
        name: String,
        host: String,
        remote_root: String,
        port: Option<u16>,
        user: Option<String>,
        max_depth: usize,
        socket_dir: PathBuf,
    ) -> Self {
        Self {
            name,
            host,
            remote_root,
            port,
            user,
            max_depth: max_depth.max(1),
            socket_dir,
        }
    }

    fn base_ssh_cmd(&self) -> Result<Command> {
        std::fs::create_dir_all(&self.socket_dir)?;
        let ctrl_path = self.socket_dir.join("ctrl-%C");
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=8",
            "-o",
            "ControlMaster=auto",
            "-o",
            "ControlPersist=120",
            "-o",
            &format!("ControlPath={}", ctrl_path.display()),
        ]);
        if let Some(p) = self.port {
            cmd.args(["-p", &p.to_string()]);
        }
        let target = match &self.user {
            Some(u) => format!("{u}@{}", self.host),
            None => self.host.clone(),
        };
        cmd.arg(target);
        Ok(cmd)
    }

    fn remote_file_expr(&self, run_relpath: &str, file_relpath: &str) -> String {
        let root = self.remote_root.trim_end_matches('/');
        if run_relpath == "." || run_relpath.is_empty() {
            format!("{root}/{file_relpath}")
        } else {
            format!("{root}/{run_relpath}/{file_relpath}")
        }
    }
}

#[async_trait]
impl Source for SshSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "ssh"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            live_watch: false,
            logs: true,
            stop: false,
        }
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRun>> {
        let root_escaped = shell_quote_preserving_tilde(&self.remote_root);
        let depth = self.max_depth + 1;
        // Single remote python3/posix probe: finds directories containing metrics.jsonl/parquet or config.json.
        let script = format!(
            r#"python3 -c '
import os, sys, json
root = os.path.expanduser({root_escaped})
if not os.path.isdir(root):
    sys.exit(0)
markers = {{"metrics.jsonl", "metrics.parquet", "config.json", "config.yaml", "config.yml", "config.toml"}}
runs = []
for cur, dirs, files in os.walk(root):
    rel = os.path.relpath(cur, root)
    depth = 0 if rel == "." else rel.count(os.sep) + 1
    dirs[:] = sorted(d for d in dirs if not d.startswith("."))
    if any(f in markers for f in files):
        flist = []
        for f in sorted(files):
            if f.startswith("."): continue
            p = os.path.join(cur, f)
            try:
                st = os.stat(p)
                flist.append({{"relpath": f, "size": st.st_size, "mtime": int(st.st_mtime)}})
            except OSError:
                pass
        status = "stopped"
        mp = os.path.join(cur, "meta.json")
        if os.path.isfile(mp):
            try:
                m = json.load(open(mp))
                if "status" in m:
                    status = str(m["status"])
                elif "pid" in m:
                    try:
                        os.kill(int(m["pid"]), 0)
                        status = "running"
                    except PermissionError:
                        status = "running"
                    except (ProcessLookupError, OSError, ValueError):
                        pass
            except Exception:
                pass
        runs.append({{"relpath": rel, "name": os.path.basename(cur), "status": status, "files": flist}})
        dirs[:] = []
    elif depth >= {depth}:
        dirs[:] = []
print(json.dumps(runs))
'"#
        );

        let mut cmd = self.base_ssh_cmd()?;
        cmd.arg(script);
        let out = cmd.output().await.context("running ssh discover")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("ssh discover on {} failed: {}", self.host, err.trim());
        }
        let raw = String::from_utf8_lossy(&out.stdout);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(serde::Deserialize)]
        struct RawRun {
            relpath: String,
            name: String,
            status: String,
            files: Vec<DiscoveredFile>,
        }
        let parsed: Vec<RawRun> =
            serde_json::from_str(trimmed).context("parsing ssh discover JSON")?;
        let mut runs = Vec::new();
        for r in parsed {
            if !r.files.iter().any(|f| is_run_marker_file(&f.relpath)) {
                continue;
            }
            runs.push(DiscoveredRun {
                relpath: r.relpath,
                name: r.name,
                status: RunStatus::parse(&r.status),
                external_url: None,
                files: r.files,
            });
        }
        Ok(runs)
    }

    async fn read_range(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk> {
        let remote =
            shell_quote_preserving_tilde(&self.remote_file_expr(run_relpath, file_relpath));
        // Emit header line "<size> <truncated>\n" followed by raw bytes from offset.
        let script = format!(
            r#"python3 -c '
import os, sys
p = os.path.expanduser({remote})
off = {offset}
sz = os.path.getsize(p)
trunc = 1 if sz < off else 0
start = 0 if trunc else off
sys.stdout.buffer.write(f"{{sz}} {{trunc}}\n".encode())
with open(p, "rb") as f:
    f.seek(start)
    sys.stdout.buffer.write(f.read())
'"#
        );
        let mut cmd = self.base_ssh_cmd()?;
        cmd.arg(script);
        let out = cmd.output().await.context("running ssh read_range")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("ssh read_range failed: {}", err.trim());
        }
        let buf = out.stdout;
        let Some(nl) = buf.iter().position(|&b| b == b'\n') else {
            bail!("malformed ssh read_range header");
        };
        let header = String::from_utf8_lossy(&buf[..nl]);
        let parts: Vec<&str> = header.split_whitespace().collect();
        let sz: u64 = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
        let truncated = parts.get(1).copied() == Some("1");
        let data = buf[(nl + 1)..].to_vec();
        Ok(RangeChunk {
            new_offset: if truncated {
                data.len() as u64
            } else {
                sz.max(offset + data.len() as u64)
            },
            data,
            truncated,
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
        let remote = shell_quote_preserving_tilde(&self.remote_file_expr(run_relpath, "train.log"));
        let script = format!(
            r#"python3 -c '
import os
p = os.path.expanduser({remote})
if os.path.isfile(p):
    lines = open(p, errors="replace").read().splitlines()
    print("\n".join(lines[-{tail}:]))
'"#
        );
        let mut cmd = self.base_ssh_cmd()?;
        cmd.arg(script);
        let out = cmd.output().await?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

fn shell_quote_preserving_tilde(s: &str) -> String {
    // Return a valid Python string literal safe inside single-quoted bash arg.
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\'', "");
    format!("\"{escaped}\"")
}
