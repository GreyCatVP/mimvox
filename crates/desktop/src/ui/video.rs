//! The picture of a video while its sound plays in the player bar: ffmpeg decodes small frames in step with the
//! player's clock, so the sound stays the player's own.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The frame size: small in the floating window, larger over the whole screen.
pub const SMALL: (u32, u32) = (640, 360);
pub const BIG: (u32, u32) = (1280, 720);
const FPS: f32 = 25.0;

struct Viewer {
    path: PathBuf,
    track: u64,
    size: (u32, u32),
    pixels: rune::Pixels,
    stop: Arc<AtomicBool>,
}

static VIEWER: Mutex<Option<Viewer>> = Mutex::new(None);

/// Shows the picture of `want` (a video, the player's track and the frame size), and stops what showed before.
pub fn follow(want: Option<(&Path, u64, (u32, u32))>) {
    let mut viewer = VIEWER.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(v), Some((path, track, size))) = (viewer.as_ref(), want)
        && v.path == path
        && v.track == track
        && v.size == size
    {
        return;
    }
    // A new size keeps showing the old frames until the first new one is ready.
    let pixels =
        viewer.as_ref().filter(|v| want.is_some_and(|(p, t, _)| v.path == p && v.track == t)).map(|v| v.pixels.clone());
    if let Some(old) = viewer.take() {
        old.stop.store(true, Relaxed);
    }
    let Some((path, track, size)) = want else { return };
    let (pixels, stop) = (pixels.unwrap_or_default(), Arc::new(AtomicBool::new(false)));
    let (p, px, st) = (path.to_path_buf(), pixels.clone(), stop.clone());
    std::thread::spawn(move || run(&p, track, size, &px, &st));
    *viewer = Some(Viewer { path: path.to_path_buf(), track, size, pixels, stop });
}

/// The frame shown now, while a video plays.
pub fn pixels() -> Option<rune::Pixels> {
    VIEWER.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|v| v.pixels.clone())
}

/// `seek`: ffmpeg's input options for where to start.
fn spawn(path: &Path, seek: &[&str], (w, h): (u32, u32)) -> Option<Child> {
    let fit = format!(
        "fps={FPS},scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,format=rgba"
    );
    super::ffmpeg::command()?
        .args(["-v", "error"])
        .args(seek)
        .arg("-i")
        .arg(path)
        .args(["-an", "-sn", "-vf", &fit, "-f", "rawvideo", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .ok()
}

/// The video's last frame: a finished track asks for a time past it, where ffmpeg has none.
fn last_frame(path: &Path, (w, h): (u32, u32)) -> Option<Vec<u8>> {
    let mut child = Some(spawn(path, &["-sseof", "-1"], (w, h))?);
    let (mut last, mut frame) = (None, vec![0u8; (w * h * 4) as usize]);
    while child.as_mut().and_then(|c| c.stdout.as_mut()).is_some_and(|out| out.read_exact(&mut frame).is_ok()) {
        last = Some(frame.clone());
    }
    end(&mut child);
    last
}

fn end(child: &mut Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn run(path: &Path, track: u64, (w, h): (u32, u32), pixels: &rune::Pixels, stop: &AtomicBool) {
    let size = (w * h * 4) as usize;
    let (mut child, mut next, mut ended, mut drawn) = (None::<Child>, 0.0_f32, false, false);
    while !stop.load(Relaxed) {
        let Some(t) = super::playbar::position(track) else {
            std::thread::sleep(Duration::from_millis(40));
            continue;
        };
        // A seek: start again from there (forward only while frames are left).
        let jumped = t < next - 0.3 || (!ended && t > next + 1.0);
        if (child.is_none() && !ended) || jumped {
            end(&mut child);
            child = spawn(path, &["-ss", &format!("{:.3}", t.max(0.0))], (w, h));
            (next, ended, drawn) = (t, child.is_none(), false);
        }
        if ended || next > t + 0.01 {
            let wait = if ended { 0.04 } else { (next - t).clamp(0.005, 0.03) };
            std::thread::sleep(Duration::from_secs_f32(wait));
            continue;
        }
        let mut frame = vec![0u8; size];
        match child.as_mut().and_then(|c| c.stdout.as_mut()).map(|out| out.read_exact(&mut frame)) {
            Some(Ok(())) => {
                next += 1.0 / FPS;
                if next > t - 0.1 {
                    pixels.set(w, h, frame);
                    drawn = true;
                }
            }
            _ => {
                ended = true;
                if !drawn && let Some(frame) = last_frame(path, (w, h)) {
                    pixels.set(w, h, frame);
                }
                drawn = true;
            }
        }
    }
    end(&mut child);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_at_the_asked_time_in_the_panel_size() {
        let Some(mut make) = super::super::ffmpeg::command() else { return };
        let dir = std::env::temp_dir().join(format!("mimvox-video-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mkv");
        let ok = make
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=320x240:r=25:d=2", "-c:v", "ffv1"])
            .arg(&clip)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let last = last_frame(&clip, SMALL).unwrap();
        assert_eq!(last.len(), (SMALL.0 * SMALL.1 * 4) as usize);
        let mut child = spawn(&clip, &["-ss", "1.000"], SMALL).unwrap();
        let mut frame = vec![0u8; (SMALL.0 * SMALL.1 * 4) as usize];
        child.stdout.as_mut().unwrap().read_exact(&mut frame).unwrap();
        assert!(frame.chunks(4).any(|px| px[..3] != [0, 0, 0]));
        assert_eq!(frame[..4], [0, 0, 0, 255], "pillarboxed: a 4:3 picture leaves black at the sides");
        end(&mut Some(child));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
