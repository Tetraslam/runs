use crate::{Capabilities, DiscoveredFile, DiscoveredRun, RangeChunk, Source, is_run_marker_file};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use runs_core::detect_local_status;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub struct LocalSource {
    name: String,
    root: PathBuf,
    max_depth: usize,
}

impl LocalSource {
    pub fn new(name: String, root: PathBuf, max_depth: usize) -> Self {
        Self {
            name,
            root,
            max_depth: max_depth.max(1),
        }
    }

    fn walk_dir(
        root: &Path,
        dir: &Path,
        depth: usize,
        max_depth: usize,
        out: &mut Vec<DiscoveredRun>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files = Vec::new();
        let mut subdirs = Vec::new();
        let mut has_marker = false;

        for entry in entries.flatten() {
            let path = entry.path();
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with('.') {
                continue;
            }
            if path.is_file() {
                if is_run_marker_file(&fname) {
                    has_marker = true;
                }
                let meta = entry.metadata().ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let mtime = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64);
                files.push(DiscoveredFile {
                    relpath: fname,
                    size,
                    mtime,
                });
            } else if path.is_dir() && depth < max_depth {
                subdirs.push(path);
            }
        }

        if has_marker {
            files.sort_by(|a, b| a.relpath.cmp(&b.relpath));
            let rel = dir
                .strip_prefix(root)
                .unwrap_or(dir)
                .to_string_lossy()
                .replace('\\', "/");
            let relpath = if rel.is_empty() { ".".to_string() } else { rel };
            let name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&relpath)
                .to_string();
            let status = detect_local_status(dir);
            out.push(DiscoveredRun {
                relpath,
                name,
                status,
                external_url: None,
                files,
            });
            return;
        }

        subdirs.sort();
        for sub in subdirs {
            Self::walk_dir(root, &sub, depth + 1, max_depth, out);
        }
    }

    fn resolve_path(&self, run_relpath: &str, file_relpath: &str) -> Result<PathBuf> {
        let base = if run_relpath == "." || run_relpath.is_empty() {
            self.root.clone()
        } else {
            self.root.join(run_relpath)
        };
        let target = base.join(file_relpath);
        // Prevent path traversal outside root.
        let canon_root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        if let Ok(canon_target) = std::fs::canonicalize(&target)
            && !canon_target.starts_with(&canon_root)
        {
            bail!("path escapes source root: {}", target.display());
        }
        Ok(target)
    }
}

#[async_trait]
impl Source for LocalSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "local"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            live_watch: true,
            logs: true,
            stop: true,
        }
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRun>> {
        let root = self.root.clone();
        let max_depth = self.max_depth;
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            if root.exists() {
                Self::walk_dir(&root, &root, 0, max_depth, &mut out);
            }
            out.sort_by(|a, b| a.relpath.cmp(&b.relpath));
            Ok(out)
        })
        .await?
    }

    async fn read_range(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        offset: u64,
    ) -> Result<RangeChunk> {
        let path = self.resolve_path(run_relpath, file_relpath)?;
        tokio::task::spawn_blocking(move || {
            let mut f = std::fs::File::open(&path)
                .with_context(|| format!("opening {}", path.display()))?;
            let len = f.metadata()?.len();
            let (start, truncated) = if len < offset {
                (0, true)
            } else {
                (offset, false)
            };
            f.seek(SeekFrom::Start(start))?;
            let mut data = Vec::with_capacity((len - start) as usize);
            f.read_to_end(&mut data)?;
            let new_offset = start + data.len() as u64;
            Ok(RangeChunk {
                data,
                new_offset,
                truncated,
            })
        })
        .await?
    }

    async fn fetch_artifact(
        &self,
        run_relpath: &str,
        file_relpath: &str,
        dest: &Path,
    ) -> Result<()> {
        let src = self.resolve_path(run_relpath, file_relpath)?;
        let dest = dest.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if let Some(p) = dest.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::copy(&src, &dest)
                .with_context(|| format!("copying {} -> {}", src.display(), dest.display()))?;
            Ok(())
        })
        .await?
    }

    async fn logs(&self, run_relpath: &str, tail: usize) -> Result<String> {
        for cand in ["train.log", "run.log", "stdout.log", "output.log"] {
            if let Ok(path) = self.resolve_path(run_relpath, cand)
                && path.exists()
            {
                let raw = tokio::fs::read_to_string(&path).await?;
                let lines: Vec<&str> = raw.lines().collect();
                let start = lines.len().saturating_sub(tail);
                return Ok(lines[start..].join("\n"));
            }
        }
        bail!("no log file found in local run '{run_relpath}'")
    }

    async fn stop(&self, run_relpath: &str) -> Result<()> {
        let meta = self.resolve_path(run_relpath, "meta.json")?;
        if !meta.exists() {
            bail!("no meta.json with pid found in '{run_relpath}'");
        }
        let raw = tokio::fs::read_to_string(&meta).await?;
        let val: serde_json::Value = serde_json::from_str(&raw)?;
        let Some(pid) = val.get("pid").and_then(|p| p.as_u64()) else {
            bail!("meta.json has no pid");
        };
        let status = tokio::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await?;
        if !status.success() {
            bail!("failed to send SIGTERM to pid {pid}");
        }
        Ok(())
    }

    fn local_root(&self) -> Option<PathBuf> {
        Some(self.root.clone())
    }
}
