use crate::{Capabilities, DiscoveredFile, DiscoveredRun, RangeChunk, Source, is_run_marker_file};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::NaiveDateTime;
use runs_core::model::RunStatus;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::Mutex;

type DirCacheMap = HashMap<String, (String, String, Vec<ModalVolEntry>)>;

pub struct ModalSource {
    name: String,
    volume: String,
    prefix: String,
    app: Option<String>,
    modal_bin: PathBuf,
    /// Cache directory listings keyed by (created_modified, size) from top-level ls so steady-state
    /// polling only makes 1 `modal volume ls` call instead of N+1.
    dir_cache: Mutex<DirCacheMap>,
}

#[derive(Debug, Clone, Deserialize)]
struct ModalVolEntry {
    filename: String,
    #[serde(rename = "type")]
    entry_type: String,
    #[serde(default)]
    created_modified: String,
    #[serde(default)]
    size: String,
}

#[derive(Debug, Deserialize)]
struct ModalAppEntry {
    #[serde(default)]
    app_id: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    tasks: serde_json::Value,
}

impl ModalSource {
    pub fn new(name: String, volume: String, prefix: String, app: Option<String>) -> Self {
        Self {
            name,
            volume,
            prefix: prefix.trim_matches('/').to_string(),
            app,
            modal_bin: resolve_modal_bin(),
            dir_cache: Mutex::new(HashMap::new()),
        }
    }

    async fn volume_ls(&self, path: &str) -> Result<Vec<ModalVolEntry>> {
        let mut backoff_ms = 1500u64;
        for attempt in 0..4 {
            let mut cmd = Command::new(&self.modal_bin);
            cmd.args(["volume", "ls", &self.volume]);
            if !path.is_empty() {
                cmd.arg(path);
            }
            cmd.arg("--json");
            let out = cmd
                .output()
                .await
                .with_context(|| format!("running `{} volume ls`", self.modal_bin.display()))?;
            if out.status.success() {
                let entries: Vec<ModalVolEntry> = serde_json::from_slice(&out.stdout)
                    .context("parsing `modal volume ls --json`")?;
                return Ok(entries);
            }
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("rate limit") && attempt < 3 {
                tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
                backoff_ms *= 2;
                continue;
            }
            bail!("modal volume ls failed: {}", err.trim());
        }
        bail!("modal volume ls exceeded retries")
    }

    async fn active_app(&self) -> Option<(String, String)> {
        let wanted = self.app.as_deref()?;
        let out = Command::new(&self.modal_bin)
            .args(["app", "list", "--json"])
            .output()
            .await
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let apps: Vec<ModalAppEntry> = serde_json::from_slice(&out.stdout).ok()?;
        for a in apps {
            let tasks_active = match &a.tasks {
                serde_json::Value::String(s) => s.parse::<u64>().unwrap_or(0) > 0,
                serde_json::Value::Number(n) => n.as_u64().unwrap_or(0) > 0,
                _ => false,
            };
            if a.description == wanted && a.state.contains("ephemeral") && tasks_active {
                let url = format!("https://modal.com/apps/{}", a.app_id);
                return Some((a.app_id, url));
            }
        }
        None
    }

    fn remote_path(&self, run_relpath: &str, file_relpath: &str) -> String {
        let base = if self.prefix.is_empty() {
            run_relpath.trim_matches('/').to_string()
        } else if run_relpath == "." || run_relpath.is_empty() {
            self.prefix.clone()
        } else {
            format!("{}/{}", self.prefix, run_relpath.trim_matches('/'))
        };
        if base.is_empty() {
            file_relpath.to_string()
        } else {
            format!("{base}/{file_relpath}")
        }
    }
}

#[async_trait]
impl Source for ModalSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "modal"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            live_watch: false,
            logs: self.app.is_some(),
            stop: self.app.is_some(),
        }
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRun>> {
        let top = self.volume_ls(&self.prefix).await?;
        let active = self.active_app().await;

        let mut dirs: Vec<ModalVolEntry> =
            top.into_iter().filter(|e| e.entry_type == "dir").collect();
        dirs.sort_by(|a, b| a.filename.cmp(&b.filename));

        // Fetch directory listings sequentially with caching & gentle pacing to respect Modal's
        // VolumeListFiles rate limit.
        let mut runs = Vec::new();
        let mut fetched_any = false;
        for d_entry in &dirs {
            let dir = &d_entry.filename;
            let cached = {
                let cache = self.dir_cache.lock().await;
                cache.get(dir).and_then(|(mt, sz, entries)| {
                    if mt == &d_entry.created_modified && sz == &d_entry.size {
                        Some(entries.clone())
                    } else {
                        None
                    }
                })
            };

            let entries = if let Some(c) = cached {
                c
            } else {
                if fetched_any {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                }
                fetched_any = true;
                match self.volume_ls(dir).await {
                    Ok(e) => {
                        let mut cache = self.dir_cache.lock().await;
                        cache.insert(
                            dir.clone(),
                            (
                                d_entry.created_modified.clone(),
                                d_entry.size.clone(),
                                e.clone(),
                            ),
                        );
                        e
                    }
                    Err(err) => {
                        tracing::warn!(volume = %self.volume, dir = %dir, error = %err, "modal dir ls failed");
                        continue;
                    }
                }
            };

            let mut files = Vec::new();
            let mut has_marker = false;
            let mut newest_mtime: Option<i64> = None;

            for e in entries {
                if e.entry_type != "file" {
                    continue;
                }
                let rel = e
                    .filename
                    .strip_prefix(&format!("{dir}/"))
                    .unwrap_or(&e.filename)
                    .to_string();
                if is_run_marker_file(&rel) {
                    has_marker = true;
                }
                let mtime = parse_modal_time(&e.created_modified);
                if let Some(mt) = mtime {
                    newest_mtime = Some(newest_mtime.map_or(mt, |cur| cur.max(mt)));
                }
                files.push(DiscoveredFile {
                    relpath: rel,
                    size: parse_human_size(&e.size),
                    mtime,
                });
            }

            if !has_marker {
                continue;
            }
            files.sort_by(|a, b| a.relpath.cmp(&b.relpath));
            let relpath = if self.prefix.is_empty() {
                dir.clone()
            } else {
                dir.strip_prefix(&format!("{}/", self.prefix))
                    .unwrap_or(dir)
                    .to_string()
            };
            let name = Path::new(&relpath)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&relpath)
                .to_string();

            runs.push((
                newest_mtime.unwrap_or(0),
                DiscoveredRun {
                    relpath,
                    name,
                    status: RunStatus::Stopped,
                    external_url: None,
                    files,
                },
            ));
        }

        // If the configured Modal app is currently live, mark the most recently updated run as Running.
        if let Some((_app_id, url)) = active
            && let Some((_, most_recent)) = runs.iter_mut().max_by_key(|(mt, _)| *mt)
        {
            most_recent.status = RunStatus::Running;
            most_recent.external_url = Some(url);
        }

        Ok(runs.into_iter().map(|(_, r)| r).collect())
    }

    async fn read_range(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk> {
        let tmp = tempfile::tempdir()?;
        let local_file = tmp.path().join(
            Path::new(file_relpath)
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new("file")),
        );
        self.fetch_artifact(run_relpath, file_relpath, &local_file)
            .await?;
        let all = tokio::fs::read(&local_file).await?;
        let len = all.len() as u64;
        if len < offset {
            Ok(RangeChunk {
                data: all,
                new_offset: len,
                truncated: true,
            })
        } else {
            Ok(RangeChunk {
                data: all[(offset as usize)..].to_vec(),
                new_offset: len,
                truncated: false,
            })
        }
    }

    async fn fetch_artifact(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        dest: &Path,
    ) -> Result<()> {
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let remote = self.remote_path(run_relpath, file_relpath);
        let out = Command::new(&self.modal_bin)
            .args(["volume", "get", "--force", &self.volume, &remote])
            .arg(dest)
            .output()
            .await
            .with_context(|| format!("running `{} volume get`", self.modal_bin.display()))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("modal volume get {} failed: {}", remote, err.trim());
        }
        Ok(())
    }

    async fn logs(&self, _run_relpath: &str, tail: usize) -> Result<String> {
        let Some((app_id, _)) = self.active_app().await else {
            bail!("no active modal app for source '{}'", self.name);
        };
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(12),
            Command::new(&self.modal_bin)
                .args(["app", "logs", &app_id])
                .output(),
        )
        .await;
        match out {
            Ok(Ok(o)) => {
                let text = String::from_utf8_lossy(&o.stdout);
                let lines: Vec<&str> = text.lines().collect();
                let start = lines.len().saturating_sub(tail);
                Ok(lines[start..].join("\n"))
            }
            Ok(Err(e)) => bail!("modal app logs failed: {e}"),
            Err(_) => bail!("modal app logs timed out (stream did not close)"),
        }
    }

    async fn stop(&self, _run_relpath: &str) -> Result<()> {
        let Some((app_id, _)) = self.active_app().await else {
            bail!("no active modal app for source '{}'", self.name);
        };
        let status = Command::new(&self.modal_bin)
            .args(["app", "stop", &app_id])
            .status()
            .await?;
        if !status.success() {
            bail!("modal app stop {app_id} failed");
        }
        Ok(())
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_modal_bin() -> PathBuf {
    let path_env = std::env::var_os("PATH");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    resolve_modal_bin_in(path_env.as_deref(), home.as_deref())
}

fn resolve_modal_bin_in(path_env: Option<&std::ffi::OsStr>, home: Option<&Path>) -> PathBuf {
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join("modal");
            if is_executable_file(&candidate) {
                return candidate;
            }
        }
    }
    let mut fallbacks = Vec::new();
    if let Some(h) = home {
        fallbacks.push(h.join(".local/bin/modal"));
        fallbacks.push(h.join(".local/share/uv/tools/modal/bin/modal"));
    }
    fallbacks.push(PathBuf::from("/opt/homebrew/bin/modal"));
    fallbacks.push(PathBuf::from("/usr/local/bin/modal"));
    for candidate in fallbacks {
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    PathBuf::from("modal")
}

fn parse_human_size(s: &str) -> u64 {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.is_empty() {
        return 0;
    }
    let num: f64 = parts[0].parse().unwrap_or(0.0);
    let mult = match parts.get(1).copied().unwrap_or("B") {
        "B" => 1.0,
        "KiB" | "KB" => 1024.0,
        "MiB" | "MB" => 1024.0 * 1024.0,
        "GiB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (num * mult).round() as u64
}

fn parse_modal_time(s: &str) -> Option<i64> {
    // Format: "2026-12-08 17:37 PST" -> take first 16 chars "YYYY-MM-DD HH:MM"
    let prefix = s.get(..16)?;
    let dt = NaiveDateTime::parse_from_str(prefix, "%Y-%m-%d %H:%M").ok()?;
    Some(dt.and_utc().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modal_sizes_and_times() {
        assert_eq!(parse_human_size("129 B"), 129);
        assert_eq!(parse_human_size("1.0 KiB"), 1024);
        assert!(parse_human_size("1.4 MiB") > 1_400_000);
        assert!(parse_modal_time("2026-12-08 17:37 PST").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn resolves_modal_from_local_bin_when_absent_from_path() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let empty_path_dir = tmp.path().join("sysbin");
        let local_bin = tmp.path().join(".local/bin");
        std::fs::create_dir_all(&empty_path_dir).unwrap();
        std::fs::create_dir_all(&local_bin).unwrap();
        let modal_path = local_bin.join("modal");
        std::fs::write(&modal_path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&modal_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let resolved = resolve_modal_bin_in(Some(empty_path_dir.as_os_str()), Some(tmp.path()));
        assert_eq!(resolved, modal_path);
    }
}
