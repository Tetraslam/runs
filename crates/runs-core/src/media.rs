use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

/// Generate a 4x3 JPEG contact sheet from a video file using `ffprobe` + `ffmpeg`.
/// Ideal for agent inspection and fast visual verification.
pub fn generate_contact_sheet(video_path: &Path, out_path: &Path) -> Result<()> {
    if !video_path.exists() {
        bail!("video does not exist: {}", video_path.display());
    }
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(video_path)
        .output()
        .context("running ffprobe (is ffmpeg installed?)")?;

    let duration: f64 = String::from_utf8_lossy(&probe.stdout)
        .trim()
        .parse::<f64>()
        .unwrap_or(10.0)
        .max(0.5);

    let fps = (12.0 / duration).clamp(0.05, 30.0);
    let vf = format!("fps={fps:.4},scale=480:-1,tile=4x3");

    let tmp = out_path.with_extension("sheet.tmp.jpg");
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(video_path)
        .args(["-vf", &vf, "-frames:v", "1", "-q:v", "4"])
        .arg(&tmp)
        .status()
        .context("running ffmpeg to build contact sheet")?;

    if !status.success() || !tmp.exists() {
        bail!(
            "ffmpeg failed generating contact sheet for {}",
            video_path.display()
        );
    }
    std::fs::rename(&tmp, out_path)?;
    Ok(())
}
