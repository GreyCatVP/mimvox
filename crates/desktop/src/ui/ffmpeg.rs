//! ffmpeg found as the engine finds it, for the app's own small jobs: photo previews and video frames.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const EXE: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

pub fn path() -> Option<PathBuf> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND.get_or_init(find).clone()
}

fn find() -> Option<PathBuf> {
    if let Some(given) = std::env::var_os("MIMVOX_FFMPEG").map(PathBuf::from) {
        let folder = if given.is_dir() { given } else { given.parent()?.to_path_buf() };
        let exe = folder.join(EXE);
        if exe.is_file() {
            return Some(exe);
        }
    }
    let runtime = super::onboarding::data_dir().join("runtime");
    if let Some(exe) =
        [runtime.join("applio"), runtime.join("ffmpeg")].iter().map(|d| d.join(EXE)).find(|e| e.is_file())
    {
        return Some(exe);
    }
    let dirs = std::env::var_os("PATH")?;
    std::env::split_paths(&dirs).map(|d| d.join(EXE)).find(|e| e.is_file())
}

/// Quiet, without a console window on Windows.
pub fn command() -> Option<Command> {
    let mut cmd = Command::new(path()?);
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    Some(cmd)
}

/// Blocking: a 192x108 preview of a picture, kept in the cache folder by path, size and time of change.
pub fn thumbnail(src: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(src).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (src, meta.len(), meta.modified().ok()).hash(&mut h);
    let dir = super::onboarding::data_dir().join("cache").join("thumbs");
    let dst = dir.join(format!("{:016x}.png", h.finish()));
    if dst.is_file() {
        return Some(dst);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let fit = "scale=192:108:force_original_aspect_ratio=increase,crop=192:108";
    let ok = command()?
        .args(["-v", "error", "-y", "-i"])
        .arg(src)
        .args(["-frames:v", "1", "-vf", fit])
        .arg(&dst)
        .stdout(Stdio::null())
        .status()
        .ok()?
        .success();
    (ok && dst.is_file()).then_some(dst)
}
