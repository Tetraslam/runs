//! `runs update`: replace `runs` and `runsd` with a GitHub release build.
//!
//! Safety properties:
//! - the tarball is verified against the release's published SHA-256 before
//!   anything is extracted (refused when the release has no checksums unless
//!   `--allow-unverified`);
//! - the new binaries are staged in a temp dir inside the install dir (same
//!   filesystem, so `rename` is atomic) and must report the expected version;
//! - both binaries are backed up to `<name>.old` before the swap, and if the
//!   second rename fails the first one is rolled back, so the install is never
//!   left half-updated.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const REPO: &str = "Tetraslam/runs";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const BINARIES: [&str; 2] = ["runs", "runsd"];

/// `rename(from, to)`, injectable so tests can simulate a failed swap.
pub type Rename = dyn Fn(&Path, &Path) -> io::Result<()>;

/// Overrides the GitHub API base (`https://api.github.com/repos/Tetraslam/runs`).
/// Accepts `http(s)://` or `file://` (a directory laid out as
/// `releases/latest` and `releases/tags/<tag>` JSON files). Used for testing
/// against a fake release; not part of the documented interface.
const API_ENV: &str = "RUNS_UPDATE_API";

pub struct Opts {
    pub check: bool,
    pub version: Option<String>,
    pub no_restart: bool,
    pub allow_unverified: bool,
    pub force: bool,
    pub json: bool,
    pub daemon: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    UpToDate,
    Upgrade,
    Downgrade,
    Reinstall,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub current: String,
    pub latest: String,
    pub tag: String,
    pub newer: bool,
    pub action: Option<Action>,
    pub updated: bool,
    pub target: Option<String>,
    pub asset: Option<String>,
    pub release_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_from_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub backups: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart: Option<RestartReport>,
}

#[derive(Debug, Serialize)]
pub struct RestartReport {
    /// `systemd-user`, `systemd-system`, `launchd`, `unmanaged`, `not-running`, or `skipped`.
    pub manager: String,
    pub restarted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    pub message: String,
}

// ---------------------------------------------------------------------------
// Pure helpers (unit tested)
// ---------------------------------------------------------------------------

/// Target triple of this build, matching the release asset suffix.
pub fn current_target() -> Option<&'static str> {
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    let musl = cfg!(target_env = "musl");
    target_for(arch, os, musl)
}

pub fn target_for(arch: &str, os: &str, musl: bool) -> Option<&'static str> {
    Some(match (arch, os, musl) {
        ("x86_64", "linux", false) => "x86_64-unknown-linux-gnu",
        ("x86_64", "linux", true) => "x86_64-unknown-linux-musl",
        ("aarch64", "linux", false) => "aarch64-unknown-linux-gnu",
        ("aarch64", "linux", true) => "aarch64-unknown-linux-musl",
        ("aarch64", "macos", _) => "aarch64-apple-darwin",
        ("x86_64", "macos", _) => "x86_64-apple-darwin",
        _ => return None,
    })
}

/// `0.2.0`, `v0.2.0` -> `v0.2.0`.
pub fn normalize_tag(tag: &str) -> String {
    format!("v{}", tag.trim().trim_start_matches('v'))
}

pub fn parse_version(tag: &str) -> Result<Version> {
    Version::parse(tag.trim().trim_start_matches('v'))
        .with_context(|| format!("release tag {tag:?} is not a semver version"))
}

pub fn decide(current: &Version, target: &Version, pinned: bool, force: bool) -> Action {
    use std::cmp::Ordering::*;
    match target.cmp(current) {
        Greater => Action::Upgrade,
        Equal if force => Action::Reinstall,
        Equal => Action::UpToDate,
        // A latest release older than us (a dev build) is not a downgrade
        // unless the user pinned that version or forced it.
        Less if pinned || force => Action::Downgrade,
        Less => Action::UpToDate,
    }
}

pub fn asset_name(tag: &str, target: &str) -> String {
    format!("runs-{tag}-{target}.tar.gz")
}

pub fn select_asset<'a>(assets: &'a [Asset], tag: &str, target: &str) -> Option<&'a Asset> {
    let exact = asset_name(tag, target);
    let suffix = format!("-{target}.tar.gz");
    assets.iter().find(|a| a.name == exact).or_else(|| {
        assets
            .iter()
            .find(|a| a.name.starts_with("runs-") && a.name.ends_with(&suffix))
    })
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse `sha256sum`/`shasum -a 256` output: `<hex>  <name>` or `<hex> *<name>`.
pub fn parse_checksums(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((hex, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let name = rest.trim_start().trim_start_matches('*');
        let name = name.rsplit('/').next().unwrap_or(name);
        if is_sha256_hex(hex) && !name.is_empty() {
            out.insert(name.to_string(), hex.to_ascii_lowercase());
        }
    }
    out
}

/// Expected hash for `asset` from a checksum file. A per-asset `.sha256` may
/// also be a bare hex digest.
pub fn expected_checksum(text: &str, asset: &str) -> Option<String> {
    if let Some(h) = parse_checksums(text).remove(asset) {
        return Some(h);
    }
    let trimmed = text.trim();
    is_sha256_hex(trimmed).then(|| trimmed.to_ascii_lowercase())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn verify_checksum(bytes: &[u8], expected: &str) -> Result<String> {
    let got = sha256_hex(bytes);
    if !got.eq_ignore_ascii_case(expected.trim()) {
        bail!(
            "checksum mismatch: expected {}, got {got}; refusing to install (the download is corrupt or was tampered with)",
            expected.trim()
        );
    }
    Ok(got)
}

pub fn build_from_source(tag: &str, dir: &Path) -> String {
    format!(
        "git clone --branch {tag} https://github.com/{REPO}.git && cd runs && (cd web && pnpm install && pnpm run build) && ./scripts/fetch-opentui.sh && cargo build --release --bin runs --bin runsd && install -m 755 target/release/runs target/release/runsd {}/",
        dir.display()
    )
}

/// Extract `runs` and `runsd` from a release tarball into `dest` (mode 0755).
/// Entry paths are never used as output paths, so a malicious archive cannot
/// write outside `dest`.
pub fn extract(tarball: &[u8], dest: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(tarball);
    let mut archive = tar::Archive::new(gz);
    let mut found = BTreeMap::new();
    for entry in archive.entries().context("reading release archive")? {
        let mut entry = entry.context("reading release archive")?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        if path.components().count() > 2 {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !BINARIES.contains(&name) || found.contains_key(name) {
            continue;
        }
        let out = dest.join(name);
        let mut f = fs::File::create(&out)?;
        io::copy(&mut entry, &mut f)?;
        f.sync_all()?;
        set_executable(&out)?;
        found.insert(name.to_string(), out);
    }
    for b in BINARIES {
        if !found.contains_key(b) {
            bail!("release archive does not contain a `{b}` binary");
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable(p: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_executable(_: &Path) -> io::Result<()> {
    Ok(())
}

pub struct Swap {
    pub staged: PathBuf,
    pub target: PathBuf,
}

fn backup_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// Atomically replace every `target` with its `staged` file.
///
/// Each existing target is first hard-linked (or copied) to `<target>.old`, so
/// the live path is never missing. The swaps are then plain `rename`s. If any
/// rename fails, every already-swapped target is restored from its backup
/// (or removed, if it did not exist before) and the error is returned.
/// `rename` is injectable for tests.
pub fn swap_all(swaps: &[Swap], rename: &Rename) -> Result<Vec<PathBuf>> {
    let mut had_original = Vec::with_capacity(swaps.len());
    let mut backups = Vec::new();
    for s in swaps {
        let backup = backup_path(&s.target);
        if s.target.exists() {
            match fs::remove_file(&backup) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("removing {}", backup.display())),
            }
            if fs::hard_link(&s.target, &backup).is_err() {
                fs::copy(&s.target, &backup).with_context(|| {
                    format!("backing up {} to {}", s.target.display(), backup.display())
                })?;
            }
            backups.push(backup);
            had_original.push(true);
        } else {
            had_original.push(false);
        }
    }

    for (i, s) in swaps.iter().enumerate() {
        if let Err(e) = rename(&s.staged, &s.target) {
            let mut rollback_errors = Vec::new();
            for (j, done) in swaps[..i].iter().enumerate().rev() {
                let r = if had_original[j] {
                    fs::rename(backup_path(&done.target), &done.target)
                } else {
                    fs::remove_file(&done.target)
                };
                if let Err(re) = r {
                    rollback_errors.push(format!("{}: {re}", done.target.display()));
                }
            }
            if rollback_errors.is_empty() {
                return Err(anyhow::Error::new(e).context(format!(
                    "replacing {} failed; rolled back, the previous install is intact",
                    s.target.display()
                )));
            }
            bail!(
                "replacing {} failed ({e}) and rollback also failed ({}); restore manually from the .old backups next to it",
                s.target.display(),
                rollback_errors.join("; ")
            );
        }
    }
    Ok(backups)
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

fn api_base() -> String {
    std::env::var(API_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("https://api.github.com/repos/{REPO}"))
}

fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!(
            "runs/",
            env!("CARGO_PKG_VERSION"),
            " (self-update)"
        ))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?)
}

/// GET a URL (`http(s)://` or `file://`). `Ok(None)` means not found.
async fn fetch(client: &reqwest::Client, url: &str, api: bool) -> Result<Option<Vec<u8>>> {
    if let Some(path) = url.strip_prefix("file://") {
        return match fs::read(path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {path}")),
        };
    }
    let mut req = client.get(url);
    if api {
        req = req
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Ok(token) = std::env::var("GITHUB_TOKEN")
            && !token.is_empty()
        {
            req = req.bearer_auth(token);
        }
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("fetching {url}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if api
        && (status == reqwest::StatusCode::FORBIDDEN
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS)
    {
        bail!("GitHub API returned {status} for {url} (rate limited? set GITHUB_TOKEN and retry)");
    }
    if !status.is_success() {
        bail!("{url} returned {status}");
    }
    Ok(Some(resp.bytes().await?.to_vec()))
}

async fn fetch_release(client: &reqwest::Client, tag: Option<&str>) -> Result<Release> {
    let base = api_base();
    let base = base.trim_end_matches('/');
    let url = match tag {
        Some(t) => format!("{base}/releases/tags/{t}"),
        None => format!("{base}/releases/latest"),
    };
    let Some(body) = fetch(client, &url, true).await? else {
        match tag {
            Some(t) => bail!("no release tagged {t} in {REPO}"),
            None => bail!("{REPO} has no published releases"),
        }
    };
    serde_json::from_slice(&body).with_context(|| format!("decoding release JSON from {url}"))
}

async fn fetch_checksum(
    client: &reqwest::Client,
    release: &Release,
    asset: &Asset,
) -> Result<Option<String>> {
    let sidecar = format!("{}.sha256", asset.name);
    for name in ["SHA256SUMS", sidecar.as_str()] {
        let Some(a) = release.assets.iter().find(|a| a.name == name) else {
            continue;
        };
        let Some(body) = fetch(client, &a.browser_download_url, false).await? else {
            continue;
        };
        let text = String::from_utf8_lossy(&body);
        if let Some(h) = expected_checksum(&text, &asset.name) {
            return Ok(Some(h));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Install location, sanity checks, daemon restart
// ---------------------------------------------------------------------------

fn install_location() -> Result<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe()
        .context("locating the running runs binary")?
        .canonicalize()
        .context("resolving the running runs binary")?;
    let dir = exe
        .parent()
        .context("runs binary has no parent directory")?
        .to_path_buf();
    let s = exe.to_string_lossy();
    if (s.starts_with("/usr/") && !s.starts_with("/usr/local/")) || s.contains("/Cellar/") {
        bail!(
            "runs at {} is managed by a package manager; update it there instead",
            exe.display()
        );
    }
    Ok((exe, dir))
}

fn permission_hint(dir: &Path) -> String {
    format!(
        "cannot write to {} (permission denied). re-run as the owner of that directory (e.g. `sudo runs update`), or reinstall into a user-writable directory such as ~/.local/bin",
        dir.display()
    )
}

async fn report_version(bin: &Path, name: &str) -> Result<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(bin).arg("--version").output(),
    )
    .await
    .with_context(|| format!("new {name} --version timed out"))?
    .with_context(|| format!("running new {name} --version (wrong architecture or libc?)"))?;
    if !out.status.success() {
        bail!(
            "new {name} --version exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(s.strip_prefix(&format!("{name} "))
        .unwrap_or(&s)
        .to_string())
}

fn run_quiet(cmd: &str, args: &[&str]) -> Option<std::process::Output> {
    Command::new(cmd).args(args).output().ok()
}

fn systemd_scope_active(user: bool) -> bool {
    let mut args = vec!["is-active", "--quiet", "runsd.service"];
    if user {
        args.insert(0, "--user");
    }
    run_quiet("systemctl", &args).is_some_and(|o| o.status.success())
}

fn systemd_exec_path(user: bool) -> Option<String> {
    let mut args = vec!["show", "runsd.service", "-p", "ExecStart", "--value"];
    if user {
        args.insert(0, "--user");
    }
    let out = run_quiet("systemctl", &args)?;
    parse_exec_start(&String::from_utf8_lossy(&out.stdout))
}

/// Binary path from `systemctl show -p ExecStart --value` (`{ path=/x/runsd ; argv[]=... }`).
pub fn parse_exec_start(s: &str) -> Option<String> {
    let rest = s.split("path=").nth(1)?;
    let p = rest.split([' ', ';']).next()?.trim();
    (!p.is_empty()).then(|| p.to_string())
}

/// Binary path from `launchctl print` output (`program = /x/runsd`).
pub fn parse_launchd_program(s: &str) -> Option<String> {
    s.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(" = ")?;
        (k == "program").then(|| v.trim().to_string())
    })
}

fn launchd_label() -> Option<String> {
    let out = run_quiet("launchctl", &["list"])?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2))
        .find(|label| label.contains("runsd"))
        .map(str::to_string)
}

fn same_file(a: &str, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => Path::new(a) == b,
    }
}

async fn daemon_version(daemon: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let url = format!("{}/api/health", daemon.trim_end_matches('/'));
    let v: serde_json::Value = client.get(url).send().await.ok()?.json().await.ok()?;
    v.get("version")?.as_str().map(str::to_string)
}

async fn wait_for_daemon(daemon: &str, want: &str) -> Option<String> {
    let mut last = None;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        last = daemon_version(daemon).await;
        if last.as_deref() == Some(want) {
            break;
        }
    }
    last
}

fn restart_report(manager: &str, restarted: bool, message: String) -> RestartReport {
    RestartReport {
        manager: manager.into(),
        restarted,
        daemon_version: None,
        message,
    }
}

/// Restart the service manager's runsd, but only if it runs the binary we
/// just replaced; a unit pointing elsewhere is left alone.
async fn restart_daemon(daemon: &str, new_runsd: &Path, version: &str) -> RestartReport {
    if cfg!(target_os = "linux") {
        for user in [true, false] {
            if !systemd_scope_active(user) {
                continue;
            }
            let (manager, flag, cmd) = if user {
                (
                    "systemd-user",
                    "--user",
                    "systemctl --user restart runsd.service",
                )
            } else {
                (
                    "systemd-system",
                    "--system",
                    "sudo systemctl restart runsd.service",
                )
            };
            if let Some(exec) = systemd_exec_path(user)
                && !same_file(&exec, new_runsd)
            {
                return restart_report(
                    manager,
                    false,
                    format!(
                        "runsd.service ({manager}) runs {exec}, not the updated {}; left it alone",
                        new_runsd.display()
                    ),
                );
            }
            let ok = run_quiet(
                "systemctl",
                &[flag, "--no-ask-password", "restart", "runsd.service"],
            )
            .is_some_and(|o| o.status.success());
            if !ok {
                return restart_report(
                    manager,
                    false,
                    format!("could not restart runsd.service; run: {cmd}"),
                );
            }
            let running = wait_for_daemon(daemon, version).await;
            let mut r = restart_report(
                manager,
                true,
                format!("restarted runsd.service ({manager})"),
            );
            if running.as_deref() != Some(version) {
                r.message = format!(
                    "{}, but {daemon} reports {}",
                    r.message,
                    running
                        .as_deref()
                        .unwrap_or("no version (not answering yet)")
                );
            }
            r.daemon_version = running;
            return r;
        }
    }

    if cfg!(target_os = "macos")
        && let Some(label) = launchd_label()
    {
        let uid = run_quiet("id", &["-u"])
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let service = format!("gui/{uid}/{label}");
        if let Some(program) = run_quiet("launchctl", &["print", &service])
            .and_then(|o| parse_launchd_program(&String::from_utf8_lossy(&o.stdout)))
            && !same_file(&program, new_runsd)
        {
            return restart_report(
                "launchd",
                false,
                format!(
                    "{label} runs {program}, not the updated {}; left it alone",
                    new_runsd.display()
                ),
            );
        }
        let ok = run_quiet("launchctl", &["kickstart", "-k", &service])
            .is_some_and(|o| o.status.success());
        if !ok {
            return restart_report(
                "launchd",
                false,
                format!("could not restart {label}; run: launchctl kickstart -k {service}"),
            );
        }
        let mut r = restart_report("launchd", true, format!("restarted {label} (launchd)"));
        r.daemon_version = wait_for_daemon(daemon, version).await;
        return r;
    }

    match daemon_version(daemon).await {
        Some(v) => {
            let mut r = restart_report(
                "unmanaged",
                false,
                format!(
                    "runsd {v} is running at {daemon} outside systemd/launchd; restart it so {} takes over",
                    new_runsd.display()
                ),
            );
            r.daemon_version = Some(v);
            r
        }
        None => restart_report(
            "not-running",
            false,
            "runsd is not running; nothing to restart".into(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn progress(opts: &Opts, msg: impl AsRef<str>) {
    if !opts.json {
        eprintln!("{}", msg.as_ref());
    }
}

fn human_bytes(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
    } else {
        format!("{:.0} KB", n as f64 / 1024.0)
    }
}

/// Fault injection for end-to-end tests of the rollback path (debug builds only).
fn renamer() -> Box<Rename> {
    #[cfg(debug_assertions)]
    if let Ok(fail) = std::env::var("RUNS_UPDATE_FAULT_SWAP") {
        return Box::new(move |from: &Path, to: &Path| {
            if to.file_name().is_some_and(|n| n.to_string_lossy() == fail) {
                return Err(io::Error::other(format!(
                    "injected fault (RUNS_UPDATE_FAULT_SWAP={fail})"
                )));
            }
            fs::rename(from, to)
        });
    }
    Box::new(|from: &Path, to: &Path| fs::rename(from, to))
}

pub async fn run(opts: Opts) -> Result<()> {
    let client = http_client()?;
    let current = parse_version(VERSION)?;
    let pinned = opts.version.as_deref().map(normalize_tag);
    let release = fetch_release(&client, pinned.as_deref()).await?;
    let tag = release.tag_name.clone();
    let target_version = parse_version(&tag)?;
    let action = decide(&current, &target_version, pinned.is_some(), opts.force);
    let target = current_target();
    let asset = target.and_then(|t| select_asset(&release.assets, &tag, t));
    let (exe, dir) = match install_location() {
        Ok(v) => (Some(v.0), Some(v.1)),
        Err(e) if opts.check => {
            progress(&opts, format!("note: {e:#}"));
            (None, None)
        }
        Err(e) => return Err(e),
    };
    let src_dir = dir.clone().unwrap_or_else(|| PathBuf::from("~/.local/bin"));

    let mut report = Report {
        current: VERSION.into(),
        latest: target_version.to_string(),
        tag: tag.clone(),
        newer: target_version > current,
        action: Some(action),
        target: target.map(str::to_string),
        asset: asset.map(|a| a.name.clone()),
        release_url: release.html_url.clone(),
        install_dir: dir.as_ref().map(|d| d.to_string_lossy().to_string()),
        ..Default::default()
    };
    let no_asset_msg = || {
        format!(
            "{tag} has no prebuilt binary for {}; build from source:\n  {}",
            target.unwrap_or("this platform"),
            build_from_source(&tag, &src_dir)
        )
    };
    if asset.is_none() {
        report.build_from_source = Some(build_from_source(&tag, &src_dir));
    }

    if opts.check {
        if opts.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        match action {
            Action::UpToDate => println!("runs {VERSION} is the latest ({tag})"),
            _ if report.newer => {
                println!("runs {tag} is out (you have {VERSION}); run: runs update")
            }
            _ => println!("runs {tag} is available (you have {VERSION})"),
        }
        if asset.is_none() {
            println!("{}", no_asset_msg());
        }
        return Ok(());
    }

    if action == Action::UpToDate {
        if opts.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("runs {VERSION} is already the latest ({tag})");
        }
        return Ok(());
    }

    let Some(asset) = asset else {
        bail!("{}", no_asset_msg());
    };
    let (exe, dir) = (exe.expect("checked"), dir.expect("checked"));

    // Stage inside the install dir so the final rename is atomic.
    let staging = tempfile::Builder::new()
        .prefix(".runs-update-")
        .tempdir_in(&dir)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                anyhow::anyhow!(permission_hint(&dir))
            } else {
                anyhow::Error::new(e)
                    .context(format!("creating a staging dir in {}", dir.display()))
            }
        })?;

    let expected = fetch_checksum(&client, &release, asset).await?;
    if expected.is_none() && !opts.allow_unverified {
        bail!(
            "{tag} publishes no SHA-256 checksum for {} (releases before checksums were added to the release workflow), so the download cannot be verified. refusing to install; pass --allow-unverified to install it anyway",
            asset.name
        );
    }

    progress(
        &opts,
        format!("downloading {} ({})", asset.name, human_bytes(asset.size)),
    );
    let Some(tarball) = fetch(&client, &asset.browser_download_url, false).await? else {
        bail!("{} disappeared from {tag} (404)", asset.name);
    };
    match &expected {
        Some(h) => {
            let got = verify_checksum(&tarball, h)?;
            progress(&opts, format!("verified sha256 {}", &got[..16]));
            report.checksum = Some("verified".into());
            report.sha256 = Some(got);
        }
        None => {
            progress(
                &opts,
                "warning: installing WITHOUT checksum verification (--allow-unverified)",
            );
            report.checksum = Some("unverified".into());
            report.sha256 = Some(sha256_hex(&tarball));
        }
    }

    let unpacked = staging.path().join("bin");
    fs::create_dir(&unpacked)?;
    extract(&tarball, &unpacked)?;
    drop(tarball);

    let want = target_version.to_string();
    for name in BINARIES {
        let got = report_version(&unpacked.join(name), name).await?;
        if got != want {
            bail!("new {name} reports version {got:?}, expected {want}; refusing to install");
        }
    }

    let swaps = vec![
        Swap {
            staged: unpacked.join("runs"),
            target: exe.clone(),
        },
        Swap {
            staged: unpacked.join("runsd"),
            target: dir.join("runsd"),
        },
    ];
    let backups = swap_all(&swaps, renamer().as_ref()).map_err(|e| {
        if e.chain()
            .filter_map(|c| c.downcast_ref::<io::Error>())
            .any(|io| io.kind() == io::ErrorKind::PermissionDenied)
        {
            e.context(permission_hint(&dir))
        } else {
            e
        }
    })?;
    report.updated = true;
    report.backups = backups
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    progress(
        &opts,
        format!(
            "installed runs {want} -> {} (previous binaries kept as *.old)",
            dir.display()
        ),
    );

    let restart = if opts.no_restart {
        RestartReport {
            manager: "skipped".into(),
            restarted: false,
            daemon_version: None,
            message: "--no-restart: restart runsd yourself to pick up the new version".into(),
        }
    } else {
        restart_daemon(&opts.daemon, &dir.join("runsd"), &want).await
    };

    if opts.json {
        report.restart = Some(restart);
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("updated runs {VERSION} -> {want}");
        println!("{}", restart.message);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn v(s: &str) -> Version {
        parse_version(s).unwrap()
    }

    #[test]
    fn service_binary_parsing() {
        let show = "{ path=/home/u/.local/bin/runsd ; argv[]=/home/u/.local/bin/runsd ; ignore_errors=no ; start_time=[n/a] }";
        assert_eq!(
            parse_exec_start(show).as_deref(),
            Some("/home/u/.local/bin/runsd")
        );
        assert_eq!(parse_exec_start(""), None);
        let print = "gui/501/world.runsd = {\n\tactive count = 1\n\tpath = /Users/u/Library/LaunchAgents/world.runsd.plist\n\tprogram = /Users/u/.local/bin/runsd\n}";
        assert_eq!(
            parse_launchd_program(print).as_deref(),
            Some("/Users/u/.local/bin/runsd")
        );
    }

    #[test]
    fn version_decisions() {
        assert_eq!(
            decide(&v("0.1.0"), &v("v0.2.0"), false, false),
            Action::Upgrade
        );
        assert_eq!(
            decide(&v("0.9.0"), &v("0.10.0"), false, false),
            Action::Upgrade
        );
        assert_eq!(
            decide(&v("0.1.0"), &v("v0.1.0"), false, false),
            Action::UpToDate
        );
        assert_eq!(
            decide(&v("0.1.0"), &v("0.1.0"), false, true),
            Action::Reinstall
        );
        assert_eq!(
            decide(&v("0.3.0"), &v("0.2.0"), false, false),
            Action::UpToDate
        );
        assert_eq!(
            decide(&v("0.3.0"), &v("0.2.0"), true, false),
            Action::Downgrade
        );
        assert_eq!(
            decide(&v("1.0.0-rc.1"), &v("1.0.0"), false, false),
            Action::Upgrade
        );
        assert!(parse_version("latest").is_err());
        assert_eq!(normalize_tag("0.2.0"), "v0.2.0");
        assert_eq!(normalize_tag("v0.2.0"), "v0.2.0");
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            browser_download_url: format!("https://example.invalid/{name}"),
            size: 1,
        }
    }

    #[test]
    fn asset_selection_per_target() {
        let assets = vec![
            asset("runs-v0.1.0-aarch64-apple-darwin.tar.gz"),
            asset("runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz"),
            asset("runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256"),
        ];
        assert_eq!(
            select_asset(&assets, "v0.1.0", "x86_64-unknown-linux-gnu")
                .unwrap()
                .name,
            "runs-v0.1.0-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(
            select_asset(&assets, "v0.1.0", "aarch64-apple-darwin")
                .unwrap()
                .name,
            "runs-v0.1.0-aarch64-apple-darwin.tar.gz"
        );
        assert!(select_asset(&assets, "v0.1.0", "aarch64-unknown-linux-gnu").is_none());
        // tolerate a tag/name mismatch as long as the target suffix matches
        let odd = vec![asset("runs-0.1.0-aarch64-unknown-linux-gnu.tar.gz")];
        assert!(select_asset(&odd, "v0.1.0", "aarch64-unknown-linux-gnu").is_some());

        assert_eq!(
            target_for("aarch64", "linux", false),
            Some("aarch64-unknown-linux-gnu")
        );
        assert_eq!(
            target_for("aarch64", "macos", false),
            Some("aarch64-apple-darwin")
        );
        assert_eq!(
            target_for("x86_64", "linux", false),
            Some("x86_64-unknown-linux-gnu")
        );
        assert_eq!(target_for("riscv64", "linux", false), None);
        assert!(current_target().is_some());
    }

    #[test]
    fn checksum_parsing_and_verification() {
        let a = sha256_hex(b"hello");
        assert_eq!(
            a,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let sums = format!(
            "{a}  runs-v0.2.0-x86_64-unknown-linux-gnu.tar.gz\n{}  *./runs-v0.2.0-aarch64-apple-darwin.tar.gz\nnot a line\n",
            "AB".repeat(32)
        );
        let parsed = parse_checksums(&sums);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            expected_checksum(&sums, "runs-v0.2.0-aarch64-apple-darwin.tar.gz").unwrap(),
            "ab".repeat(32)
        );
        assert!(expected_checksum(&sums, "runs-v0.2.0-other.tar.gz").is_none());
        // bare digest sidecar
        assert_eq!(expected_checksum(&format!("{a}\n"), "x").unwrap(), a);
        assert!(expected_checksum("deadbeef", "x").is_none());

        assert!(verify_checksum(b"hello", &a.to_uppercase()).is_ok());
        let err = verify_checksum(b"hellO", &a).unwrap_err().to_string();
        assert!(err.contains("checksum mismatch"), "{err}");
    }

    fn tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            builder.append_data(&mut h, path, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_only_expected_binaries() {
        let tmp = tempfile::tempdir().unwrap();
        let tb = tarball(&[
            ("runs-v0.2.0-x/README.md", b"readme"),
            ("runs-v0.2.0-x/runs", b"new-runs"),
            ("runs-v0.2.0-x/runsd", b"new-runsd"),
            ("runs-v0.2.0-x/deep/runs", b"ignored"),
        ]);
        extract(&tb, tmp.path()).unwrap();
        assert_eq!(fs::read(tmp.path().join("runs")).unwrap(), b"new-runs");
        assert_eq!(fs::read(tmp.path().join("runsd")).unwrap(), b"new-runsd");
        assert!(!tmp.path().join("README.md").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(tmp.path().join("runs"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }

        let missing = tarball(&[("runs-v0.2.0-x/runs", b"x")]);
        let err = extract(&missing, tempfile::tempdir().unwrap().path()).unwrap_err();
        assert!(err.to_string().contains("runsd"), "{err}");
    }

    fn setup(install_runsd: bool) -> (tempfile::TempDir, Vec<Swap>) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::create_dir(dir.join("stage")).unwrap();
        fs::write(dir.join("runs"), b"old-runs").unwrap();
        if install_runsd {
            fs::write(dir.join("runsd"), b"old-runsd").unwrap();
        }
        for (n, body) in [("runs", b"new-runs" as &[u8]), ("runsd", b"new-runsd")] {
            let mut f = fs::File::create(dir.join("stage").join(n)).unwrap();
            f.write_all(body).unwrap();
        }
        let swaps = ["runs", "runsd"]
            .iter()
            .map(|n| Swap {
                staged: dir.join("stage").join(n),
                target: dir.join(n),
            })
            .collect();
        (tmp, swaps)
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn swap_replaces_both_and_keeps_backups() {
        let (tmp, swaps) = setup(true);
        let d = tmp.path();
        fs::write(d.join("runs.old"), b"stale-backup").unwrap();
        let backups = swap_all(&swaps, &|a, b| fs::rename(a, b)).unwrap();
        assert_eq!(backups.len(), 2);
        assert_eq!(read(&d.join("runs")), "new-runs");
        assert_eq!(read(&d.join("runsd")), "new-runsd");
        assert_eq!(read(&d.join("runs.old")), "old-runs");
        assert_eq!(read(&d.join("runsd.old")), "old-runsd");
    }

    #[test]
    fn swap_rolls_back_when_second_replace_fails() {
        let (tmp, swaps) = setup(true);
        let d = tmp.path();
        let fail = |a: &Path, b: &Path| {
            if b.ends_with("runsd") {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "nope"))
            } else {
                fs::rename(a, b)
            }
        };
        let err = swap_all(&swaps, &fail).unwrap_err();
        assert!(format!("{err:#}").contains("rolled back"), "{err:#}");
        assert_eq!(read(&d.join("runs")), "old-runs");
        assert_eq!(read(&d.join("runsd")), "old-runsd");
    }

    #[test]
    fn swap_rollback_removes_binaries_that_did_not_exist() {
        let (tmp, mut swaps) = setup(false);
        let d = tmp.path();
        // new runsd first (no original), then runs fails
        swaps.reverse();
        let fail = |a: &Path, b: &Path| {
            if b.file_name().unwrap() == "runs" {
                Err(io::Error::other("boom"))
            } else {
                fs::rename(a, b)
            }
        };
        swap_all(&swaps, &fail).unwrap_err();
        assert!(!d.join("runsd").exists());
        assert_eq!(read(&d.join("runs")), "old-runs");
    }

    #[test]
    fn swap_failure_before_any_rename_leaves_install_untouched() {
        let (tmp, swaps) = setup(true);
        let d = tmp.path();
        let err = swap_all(&swaps, &|_, _| Err(io::Error::other("boom"))).unwrap_err();
        assert!(format!("{err:#}").contains("boom"));
        assert_eq!(read(&d.join("runs")), "old-runs");
        assert_eq!(read(&d.join("runsd")), "old-runsd");
    }
}
