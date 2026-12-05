use super::components::{Button, Tone};
use super::events;
use super::shell::{self, EngineStatus};
use super::theme::{Palette, radius, ty};
use super::voices::kit::{self, BtnKind};
use crate::state::AppState;
use rune::{El, col, el, row, text};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Shared {
    /// `(percent 0..=100, "a/b GB")` from the latest `[move] NN% ...` line.
    progress: Option<(f32, String)>,
    tail: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct Facts {
    size: Option<u64>,
    free: Option<u64>,
    done: bool,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Picking,
    Confirm {
        target: PathBuf,
        facts: Facts,
    },
    Running {
        shared: Shared,
    },
    Failed(String),
}

#[derive(Default)]
pub struct RelocateState {
    phase: Phase,
    /// (folder it was measured for, bytes free on its drive).
    free: Option<(PathBuf, Option<u64>)>,
}

impl RelocateState {
    pub fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }
}

pub fn start(s: &mut AppState) {
    if s.relocate.busy() || s.shell.scripted() {
        return;
    }
    s.relocate.phase = Phase::Picking;
    let start = s.shell.data_dir.parent().map(Path::to_path_buf).filter(|d| d.is_dir());
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new().set_title("Choose the new folder for your voice data");
        if let Some(dir) = start {
            dialog = dialog.set_directory(dir);
        }
        let choice = dialog.pick_folder();
        events::post(move |s| {
            if !matches!(s.relocate.phase, Phase::Picking) {
                return;
            }
            match choice {
                Some(dir) => begin_confirm(s, dir),
                None => s.relocate.phase = Phase::Idle,
            }
        });
    });
}

pub fn measure_free(s: &mut AppState) {
    if s.shell.scripted() {
        return;
    }
    let dir = s.shell.data_dir.clone();
    std::thread::spawn(move || {
        let bytes = super::onboarding::free_bytes(&dir.display().to_string());
        events::post(move |s| s.relocate.free = Some((dir, bytes)));
    });
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

fn final_target(chosen: &Path) -> PathBuf {
    if chosen.file_name().is_some_and(|n| n == "mimvox") { chosen.to_path_buf() } else { chosen.join("mimvox") }
}

fn begin_confirm(s: &mut AppState, chosen: PathBuf) {
    let target = final_target(&chosen);
    let (from, probe, for_target) = (s.shell.data_dir.clone(), chosen.display().to_string(), target.clone());
    std::thread::spawn(move || {
        let size = dir_size(&from);
        let free = super::onboarding::free_bytes(&probe);
        events::post(move |s| {
            if let Phase::Confirm { target, facts } = &mut s.relocate.phase
                && *target == for_target
            {
                *facts = Facts { size: Some(size), free, done: true };
            }
        });
    });
    s.relocate.phase = Phase::Confirm { target, facts: Facts::default() };
}

fn cancel(s: &mut AppState) {
    s.relocate.phase = Phase::Idle;
}

fn blocked(s: &AppState, target: &Path) -> Option<String> {
    let cur = &s.shell.data_dir;
    if target == cur.as_path() {
        return Some("That is the folder the data is already in.".into());
    }
    if target.starts_with(cur) {
        return Some("Choose a folder outside the current data folder.".into());
    }
    if std::env::var_os("MIMVOX_DATA").is_some_and(|v| !v.is_empty()) {
        return Some("The data folder is fixed by the MIMVOX_DATA setting, so it cannot be moved from here.".into());
    }
    if super::train::is_training(s) {
        return Some("A voice is training. Wait for it to finish, then move the data.".into());
    }
    if s.speak.is_generating() {
        return Some("Speech is being generated. Try again in a moment.".into());
    }
    None
}

fn run(s: &mut AppState) {
    let Phase::Confirm { target, .. } = &s.relocate.phase else { return };
    let target = target.clone();
    if blocked(s, &target).is_some() {
        return;
    }
    let mut cmd = match super::setuprun::command(&["--move-to".into(), target.clone().into_os_string(), "--yes".into()])
    {
        Ok(c) => c,
        Err(e) => {
            s.relocate.phase = Phase::Failed(super::errors::logged("Part of Mimvox is missing. Reinstall Mimvox.", e));
            return;
        }
    };
    // Stop the engine first: it holds files in the data folder open.
    if let Some(old) = super::api::detach(s) {
        let _ = shell::guard(|| old.shutdown());
    }
    s.shell.engine = EngineStatus::Starting { since: shell::clock_now(s) };
    s.shell.preparing = None;

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            fail(s, super::errors::logged("The move could not start. Try again.", e));
            return;
        }
    };
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let mut readers = Vec::new();
    for stream in [
        out.map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
        err.map(|e| Box::new(e) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        readers.push(std::thread::spawn(move || {
            for line in BufReader::new(stream).split(b'\n').flatten() {
                // Progress bars rewrite one line with \r: look at the last piece.
                let line = String::from_utf8_lossy(&line).into_owned();
                let line = line.rsplit('\r').next().unwrap_or("").trim().to_owned();
                if !line.is_empty() {
                    events::post(move |s| on_line(s, line));
                }
            }
        }));
    }
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|st| st.code());
        // Every line is posted before the exit, so the error message sees the last of them.
        for r in readers {
            let _ = r.join();
        }
        events::post(move |s| on_exit(s, code));
    });
    s.relocate.phase = Phase::Running { shared: Shared::default() };
}

/// `[move] 42% 8.1/19.3 GB` -> `(42.0, "8.1/19.3 GB")`.
fn parse_progress(line: &str) -> Option<(f32, String)> {
    let rest = line.trim().strip_prefix("[move]")?.trim();
    let (pct, detail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let pct: f32 = pct.strip_suffix('%')?.parse().ok()?;
    Some((pct.clamp(0.0, 100.0), detail.trim().to_owned()))
}

fn fail(s: &mut AppState, why: String) {
    shell::restart_engine(s);
    s.relocate.phase = Phase::Failed(why);
}

fn on_line(s: &mut AppState, line: String) {
    let Phase::Running { shared } = &mut s.relocate.phase else { return };
    if let Some(p) = parse_progress(&line) {
        shared.progress = Some(p);
    }
    shared.tail.push(line);
    if shared.tail.len() > 12 {
        shared.tail.remove(0);
    }
}

/// `None` code = killed by a signal.
fn on_exit(s: &mut AppState, code: Option<i32>) {
    let Phase::Running { shared } = &s.relocate.phase else { return };
    if code == Some(0) {
        // Success: the pointer file now names the new folder, so discover() finds it.
        s.relocate.phase = Phase::Idle;
        super::onboarding::recheck(s);
        shell::restart_engine(s);
        measure_free(s);
        shell::toast(s, Tone::Success, "Your data was moved");
        return;
    }
    eprintln!("mimvox: the data move ended with {code:?}: {}", shared.tail.join(" | "));
    let reason = shared.tail.last().and_then(|l| l.strip_prefix("[move] failed: ")).map(str::trim);
    let why = match reason.filter(|r| !r.is_empty() && !super::errors::technical(r)) {
        Some(r) => format!("The move failed: {}", shell::sentence(r)),
        None => "The move stopped before it finished. Try again: it goes on where it stopped.".to_owned(),
    };
    fail(s, why);
}

pub fn summary(s: &AppState) -> String {
    s.shell.data_dir.display().to_string()
}

pub fn section(s: &AppState, p: &Palette) -> El {
    let free = match &s.relocate.free {
        Some((dir, Some(b))) if *dir == s.shell.data_dir => format!("{} free on this drive", gb(*b)),
        Some((dir, None)) if *dir == s.shell.data_dir => "Free space could not be read.".to_owned(),
        _ => "Checking free space…".to_owned(),
    };
    let place = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(s.shell.data_dir.display().to_string()).key("data-path").font(ty::LABEL).color(p.text).wrap())
        .child(text(free).key("data-free").font(ty::CAPTION).color(p.text_dim));
    col()
        .key("data-section")
        .w_full()
        .gap(12.0)
        .px(6.0)
        .pb(6.0)
        .child(
            text("Your voices, recordings, results and the speech engine with its models.")
                .font(ty::CAPTION)
                .color(p.text_dim)
                .wrap(),
        )
        .child(
            row().w_full().gap(16.0).center_y().child(place).child(
                Button::new("Move data…")
                    .key("data-move")
                    .disabled(s.relocate.busy() || !shell::engine_ready(s))
                    .on_press(start)
                    .build(*p),
            ),
        )
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / 1e9)
}

pub fn overlay(s: &AppState, p: &Palette) -> Option<El> {
    let card = match &s.relocate.phase {
        Phase::Idle | Phase::Picking => return None,
        Phase::Confirm { target, facts } => {
            let f = facts.clone();
            let block = blocked(s, target);
            let short = matches!((f.size, f.free), (Some(sz), Some(fr)) if fr < sz + sz / 20);
            let measured = if f.done {
                format!(
                    "{} to move. {} free on the new drive.",
                    f.size.map_or("Unknown size".into(), gb),
                    f.free.map_or("Unknown space".into(), gb)
                )
            } else {
                "Measuring…".to_owned()
            };
            let mut c = dialog(p, "Move your data?")
                .child(text("Everything moves to:").font(ty::BODY).color(p.text_dim))
                .child(text(target.display().to_string()).font(ty::LABEL).color(p.text).wrap())
                .child(text(measured).font(ty::BODY).color(p.text_dim).wrap())
                .child(text("The voice engine stops while the files are copied and restarts afterwards. This can take several minutes.").font(ty::CAPTION).color(p.text_faint).wrap());
            if short {
                c = c.child(kit::notice(p, Tone::Danger, "The new drive does not have enough free space."));
            }
            if let Some(why) = &block {
                c = c.child(kit::notice(p, Tone::Warning, why));
            }
            c.child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(10.0)
                    .child(kit::button(p, "Cancel", BtnKind::Glass, true, cancel))
                    .child(kit::button(p, "Move", BtnKind::Primary, f.done && !short && block.is_none(), run)),
            )
        }
        Phase::Running { shared } => {
            let (pct, detail) = shared.progress.clone().unwrap_or((0.0, String::new()));
            dialog(p, "Moving your data…")
                .child(kit::progress(p, (pct / 100.0).max(0.02)))
                .child(text(if detail.is_empty() { format!("{pct:.0}%") } else { format!("{pct:.0}%  ·  {detail}") }).font(ty::NUM).color(p.text_dim))
                .child(text("Please keep the app open. Nothing is deleted from the old folder until everything has been copied.").font(ty::CAPTION).color(p.text_faint).wrap())
        }
        Phase::Failed(msg) => dialog(p, "The move did not finish")
            .child(kit::notice(p, Tone::Danger, msg))
            .child(
                text("Your data is still in its old location and keeps working.")
                    .font(ty::BODY)
                    .color(p.text_dim)
                    .wrap(),
            )
            .child(row().w_full().justify_end().child(kit::button(p, "Close", BtnKind::Primary, true, cancel))),
    };
    Some(
        el().key("relocate-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(rune::Color::BLACK.alpha(0.55))
            .on_press(|_: &mut AppState| {})
            .child(card),
    )
}

fn dialog(p: &Palette, title: &str) -> El {
    col()
        .key("relocate-dialog")
        .w(480.0)
        .padding(22.0)
        .gap(12.0)
        .radius(radius::PANEL)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.96))
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .child(text(title.to_owned()).font(ty::TITLE).color(p.text))
}

pub fn demo(s: &mut AppState) {
    s.shell.data_dir = PathBuf::from("/home/me/.local/share/mimvox");
    s.relocate.free = Some((s.shell.data_dir.clone(), Some(84_600_000_000)));
}

pub fn scene_confirm(s: &mut AppState) {
    super::settings::scene_data(s);
    let facts = Facts { size: Some(31_400_000_000), free: Some(212_000_000_000), done: true };
    s.relocate.phase = Phase::Confirm { target: PathBuf::from("/mnt/d/Voices/mimvox"), facts };
}

pub fn scene_running(s: &mut AppState) {
    super::settings::scene_data(s);
    let shared = Shared { progress: Some((42.0, "13.2/31.4 GB".into())), ..Shared::default() };
    s.relocate.phase = Phase::Running { shared };
}

pub fn scene_failed(s: &mut AppState) {
    super::settings::scene_data(s);
    s.relocate.phase = Phase::Failed("The move failed: Not enough free space on the target drive.".into());
}
