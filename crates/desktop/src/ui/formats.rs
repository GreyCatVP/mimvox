use super::components::{Button, Tone, dropdown_chip, glass_edge, icon_el, icons, progress_bar, segmented};
use super::photos::{self, Photos};
use super::shell;
use super::theme::{Palette, motion, radius, ty};
use super::voices::kit;
use crate::engine::EngineMsg;
use crate::engine::protocol::{
    self, EngineError, EngineEvent, JobStarted, RedubSegmentIn, SubtitlePosition, VideoDone, VideoExportParams,
    VideoImage,
};
use crate::state::{AppState, Screen};
use rune::{Align, Color, El, Icon, ScrollSpec, Side, col, el, row, text};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// (wire name = file extension, label).
pub const EXPORT_ALL: [(&str, &str); 7] = [
    ("wav", "WAV"),
    ("mp3", "MP3"),
    ("flac", "FLAC"),
    ("ogg", "OGG"),
    ("opus", "Opus"),
    ("m4a", "M4A"),
    ("aiff", "AIFF"),
];

pub const EXPORT_VIDEO: [(&str, &str); 4] = [("mp4", "MP4"), ("mkv", "MKV"), ("webm", "WebM"), ("mov", "MOV")];

pub const EXPORT_SUBTITLES: [(&str, &str); 3] = [("srt", "SRT"), ("vtt", "WebVTT"), ("sbv", "SBV")];

/// Used until the engine answers `formats.list`.
const DEFAULT_IMPORT: &[&str] = &[
    "wav", "mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wma", "aiff", "aif", "mp4", "mkv", "mov", "avi", "webm",
    "m4v", "wmv", "flv", "mpg", "mpeg", "3gp",
];

pub static DOWNLOAD: Icon = Icon {
    name: "download",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M8 2.6V10M4.8 7.2L8 10.4L11.2 7.2M3 13H13"/>"#,
        "</g>"
    ),
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportQuality {
    High,
    #[default]
    Standard,
    Small,
}

impl ExportQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Standard => "standard",
            Self::Small => "small",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "high" => Some(Self::High),
            "standard" => Some(Self::Standard),
            "small" => Some(Self::Small),
            _ => None,
        }
    }
    fn index(self) -> usize {
        match self {
            Self::High => 0,
            Self::Standard => 1,
            Self::Small => 2,
        }
    }
    fn from_index(i: usize) -> Self {
        [Self::High, Self::Standard, Self::Small][i.min(2)]
    }
}

/// `anchor` is also the key of the button the menu hangs from.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    pub anchor: String,
    pub src: PathBuf,
    /// A lossless playback WAV when there is one, else `src`.
    pub audio: PathBuf,
    /// A Redub result's video: the video formats are made from it.
    pub video: Option<PathBuf>,
    pub duration_s: f32,
    /// A Design take's take.json; other results keep their sidecar next to `src`.
    pub sidecar: Option<PathBuf>,
    /// Timed lines to save as subtitles, the only formats then offered; `src` names the file.
    pub lines: Option<Vec<RedubSegmentIn>>,
}

#[derive(Clone, Debug)]
struct VideoJob {
    path: PathBuf,
    subtitles: Option<SubtitlePosition>,
    images: Vec<VideoImage>,
    transitions: bool,
    sidecar: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct Job {
    menu: Menu,
    format: String,
    quality: ExportQuality,
    video: Option<VideoJob>,
}

#[derive(Debug)]
struct VideoRun {
    req: u64,
    job: Option<String>,
    dest: PathBuf,
    stage: String,
    pct: f32,
    /// Cancel pressed before the job id arrived.
    cancel: bool,
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Picking(Box<Job>),
    Exporting {
        req: u64,
        dest: PathBuf,
    },
    Video(VideoRun),
}

pub struct FormatsState {
    /// Lower case, no dot.
    pub import: Vec<String>,
    pub export: Vec<String>,
    pub export_video: Vec<String>,
    /// An audio or a video format.
    pub format: String,
    pub quality: ExportQuality,
    pub subtitles: bool,
    pub subtitles_top: bool,
    photos: Photos,
    photos_for: Option<PathBuf>,
    pub menu: Option<Menu>,
    pub output: String,
    pub output_menu: Option<String>,
    pub over: bool,
    phase: Phase,
    list_req: Option<u64>,
    requested: bool,
    pub settings_read: bool,
}

impl Default for FormatsState {
    fn default() -> Self {
        FormatsState {
            import: DEFAULT_IMPORT.iter().map(|e| (*e).to_owned()).collect(),
            export: EXPORT_ALL.iter().map(|(e, _)| (*e).to_owned()).collect(),
            export_video: EXPORT_VIDEO.iter().map(|(e, _)| (*e).to_owned()).collect(),
            format: "wav".into(),
            quality: ExportQuality::Standard,
            subtitles: false,
            subtitles_top: false,
            photos: Photos::default(),
            photos_for: None,
            menu: None,
            output: "wav".into(),
            output_menu: None,
            over: false,
            phase: Phase::Idle,
            list_req: None,
            requested: false,
            settings_read: false,
        }
    }
}

impl FormatsState {
    pub fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }
    /// For headless scenes: never touch the settings file.
    pub fn scene_ready(&mut self) {
        self.settings_read = true;
    }
}

fn lossless(ext: &str) -> bool {
    matches!(ext, "wav" | "flac" | "aiff")
}

fn is_video(ext: &str) -> bool {
    EXPORT_VIDEO.iter().any(|(e, _)| *e == ext)
}

fn is_subtitles(ext: &str) -> bool {
    EXPORT_SUBTITLES.iter().any(|(e, _)| *e == ext)
}

fn known(ext: &str) -> bool {
    EXPORT_ALL.iter().any(|(e, _)| *e == ext) || is_video(ext) || is_subtitles(ext)
}

fn label_of(ext: &str) -> &'static str {
    EXPORT_ALL.iter().chain(&EXPORT_VIDEO).chain(&EXPORT_SUBTITLES).find(|(e, _)| *e == ext).map_or("", |(_, l)| l)
}

/// The format the menu saves in: a menu of lines offers subtitle formats only.
fn chosen<'a>(f: &'a FormatsState, m: &Menu) -> &'a str {
    if m.lines.is_some() && !is_subtitles(&f.format) { EXPORT_SUBTITLES[0].0 } else { &f.format }
}

fn position(f: &FormatsState) -> SubtitlePosition {
    if f.subtitles_top { SubtitlePosition::Top } else { SubtitlePosition::Bottom }
}

fn blurb(ext: &str) -> &'static str {
    match ext {
        "wav" => "Uncompressed. Best for editing.",
        "mp3" => "Small files that play everywhere.",
        "flac" => "Lossless, about half the size of WAV.",
        "ogg" => "Open lossy format, small and clean.",
        "opus" => "The best sound for its small size.",
        "m4a" => "AAC, for Apple devices and video tools.",
        "aiff" => "Uncompressed, for Apple audio tools.",
        "mp4" => "Plays on phones, in browsers and in editors.",
        "mkv" => "An open container, for players like VLC.",
        "webm" => "An open format for the web.",
        "mov" => "For Apple devices and video editors.",
        "srt" => "Subtitles for YouTube, players and video editors.",
        "vtt" => "Subtitles for YouTube and web players.",
        "sbv" => "YouTube's own subtitle format.",
        _ => "",
    }
}

fn has_ext(path: &Path, exts: &[String]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

pub fn import_extensions(s: &AppState) -> Vec<String> {
    s.formats.import.clone()
}

pub fn import_hint(s: &AppState) -> String {
    let mut shown: Vec<String> = ["wav", "mp3", "flac", "m4a", "ogg", "mp4", "mkv", "mov"]
        .iter()
        .filter(|e| s.formats.import.iter().any(|x| x == *e))
        .map(|e| e.to_uppercase())
        .collect();
    if shown.is_empty() {
        shown = s.formats.import.iter().take(6).map(|e| e.to_uppercase()).collect();
    }
    format!("{} and more", shown.join(", "))
}

fn settings_path() -> PathBuf {
    super::onboarding::data_dir().join("settings.json")
}

fn read_settings(s: &mut AppState) {
    s.formats.settings_read = true;
    let v: Value = std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}));
    if let Some(f) = v.get("export_format").and_then(Value::as_str)
        && known(f)
    {
        s.formats.format = f.to_owned();
    }
    if let Some(q) = v.get("export_quality").and_then(Value::as_str).and_then(ExportQuality::parse) {
        s.formats.quality = q;
    }
    if let Some(on) = v.get("export_subtitles").and_then(Value::as_bool) {
        s.formats.subtitles = on;
    }
    if let Some(at) = v.get("export_subtitle_position").and_then(Value::as_str) {
        s.formats.subtitles_top = at == SubtitlePosition::Top.as_str();
    }
    if let Some(f) = v.get("output_format").and_then(Value::as_str)
        && EXPORT_ALL.iter().any(|(e, _)| *e == f)
    {
        s.formats.output = f.to_owned();
    }
}

fn write_settings(f: &FormatsState) {
    let path = settings_path();
    let mut v: Value =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    v["export_format"] = json!(f.format);
    v["export_quality"] = json!(f.quality.as_str());
    v["export_subtitles"] = json!(f.subtitles);
    v["export_subtitle_position"] = json!(position(f).as_str());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(&v) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn ext_list(v: Option<&Value>) -> Vec<String> {
    let Some(a) = v.and_then(Value::as_array) else { return Vec::new() };
    a.iter()
        .filter_map(|x| match x {
            Value::String(t) => Some(t.clone()),
            Value::Object(o) => {
                ["ext", "id", "name"].iter().find_map(|k| o.get(*k).and_then(Value::as_str)).map(str::to_owned)
            }
            _ => None,
        })
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect()
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } if s.formats.list_req == Some(*id) => {
            s.formats.list_req = None;
            if let Ok(v) = result {
                let (imp, exp) = (ext_list(v.get("import")), ext_list(v.get("export")));
                if !imp.is_empty() {
                    s.formats.import = imp;
                }
                if !exp.is_empty() {
                    s.formats.export = exp;
                }
                let f = &mut s.formats;
                f.export_video = ext_list(v.get("export_video"));
                if !f.export.contains(&f.format) && !f.export_video.contains(&f.format) && !is_subtitles(&f.format) {
                    f.format = f.export.first().cloned().unwrap_or_else(|| "wav".into());
                }
            }
        }
        EngineMsg::Response { id, result } => match &s.formats.phase {
            Phase::Exporting { req, .. } if req == id => audio_exported(s, result),
            Phase::Video(run) if run.req == *id => video_started(s, result),
            _ => {}
        },
        EngineMsg::Event(ev) => on_video_event(s, ev),
        EngineMsg::Exited { .. } => {
            s.formats.list_req = None;
            s.formats.requested = false;
            if matches!(s.formats.phase, Phase::Exporting { .. } | Phase::Video(_)) {
                end_video(s);
                s.formats.phase = Phase::Idle;
                shell::toast(s, Tone::Danger, "Export failed: the voice engine stopped. Try again.");
            }
        }
        _ => {}
    }
}

fn audio_exported(s: &mut AppState, result: &Result<Value, EngineError>) {
    let Phase::Exporting { dest, .. } = std::mem::take(&mut s.formats.phase) else { return };
    match result {
        Ok(v) => {
            let size = v
                .get("size_bytes")
                .and_then(Value::as_u64)
                .map(size_text)
                .map(|t| format!(" ({t})"))
                .unwrap_or_default();
            shell::toast(s, Tone::Success, format!("Exported {}{size}", file_name(&dest)));
        }
        Err(e) => shell::toast(s, Tone::Danger, format!("Export failed. {}", super::errors::say_or(e, "Try again."))),
    }
}

fn video_error_text(e: &EngineError) -> String {
    match e.code.as_str() {
        "not_found" => "A photo or the result file is not there any more.".into(),
        _ => super::errors::say_or(e, "Try again."),
    }
}

fn end_video(s: &mut AppState) {
    if matches!(s.formats.phase, Phase::Video(_)) {
        s.formats.phase = Phase::Idle;
        s.formats.menu = None;
    }
}

fn video_started(s: &mut AppState, result: &Result<Value, EngineError>) {
    let started = result.clone().and_then(protocol::parse_result::<JobStarted>);
    let Phase::Video(run) = &mut s.formats.phase else { return };
    match started {
        Ok(j) => {
            run.job = Some(j.job);
            if run.cancel {
                cancel_video(s);
            }
        }
        Err(e) => {
            end_video(s);
            shell::toast(s, Tone::Danger, format!("Export failed. {}", video_error_text(&e)));
        }
    }
}

fn on_video_event(s: &mut AppState, ev: &protocol::Event) {
    let Phase::Video(run) = &mut s.formats.phase else { return };
    if run.job.is_none() || ev.job != run.job {
        return;
    }
    match ev.parse() {
        EngineEvent::VideoProgress { progress, .. } => {
            if !progress.stage.is_empty() {
                run.stage = progress.stage;
            }
            run.pct = progress.pct.clamp(0.0, 100.0);
        }
        EngineEvent::VideoDone { done, .. } => {
            end_video(s);
            video_done(s, done);
        }
        EngineEvent::VideoError { error, .. } => {
            end_video(s);
            if error.code != "cancelled" {
                shell::toast(s, Tone::Danger, format!("Export failed. {}", video_error_text(&error)));
            }
        }
        _ => {}
    }
}

fn video_done(s: &mut AppState, done: VideoDone) {
    let size = std::fs::metadata(&done.dest).map(|m| format!(" ({})", size_text(m.len()))).unwrap_or_default();
    shell::toast(s, Tone::Success, format!("Exported {}{size}", file_name(&done.dest)));
    if let Some(note) = done.subtitle_note.filter(|n| !n.trim().is_empty()) {
        shell::toast(s, Tone::Warning, note);
    }
}

fn cancel_video(s: &mut AppState) {
    let Phase::Video(run) = &mut s.formats.phase else { return };
    let Some(job) = run.job.clone() else {
        run.cancel = true;
        return;
    };
    let (method, params) = protocol::video_cancel(&job);
    shell::request(s, method, params);
    end_video(s);
}

pub fn settle(s: &mut AppState) -> bool {
    let mut changed = false;
    photos::settle(s, PHOTOS);
    if !s.formats.settings_read && !s.shell.scripted() {
        read_settings(s);
        changed = true;
    }
    if !s.formats.requested && shell::engine_ready(s) && !s.shell.scripted() {
        s.formats.requested = true;
        s.formats.list_req = shell::request(s, "formats.list", json!({}));
    }
    changed
}

fn on_picked(s: &mut AppState, choice: Option<PathBuf>) {
    if let Phase::Picking(job) = std::mem::take(&mut s.formats.phase)
        && let Some(dest) = choice
    {
        finish_pick(s, *job, dest);
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

pub fn size_text(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e6 { format!("{:.1} MB", b / 1e6) } else { format!("{:.0} KB", (b / 1e3).max(1.0)) }
}

pub fn export_button(p: Palette, menu: Menu, grow: bool) -> El {
    let mut b = Button::new("Export as…")
        .small()
        .icon(&DOWNLOAD)
        .key(menu.anchor.clone())
        .on_press(move |s: &mut AppState| toggle_menu(s, menu.clone()));
    if grow {
        b = b.grow();
    }
    b.build(p)
}

pub fn toggle_menu(s: &mut AppState, menu: Menu) {
    let f = &mut s.formats;
    if f.menu.as_ref().is_some_and(|m| m.anchor == menu.anchor) {
        f.menu = None;
        return;
    }
    f.output_menu = None;
    if f.photos_for.as_ref() != Some(&menu.src) {
        f.photos.clear();
        f.photos_for = Some(menu.src.clone());
    }
    f.menu = Some(menu);
}

fn pick_format(s: &mut AppState, ext: &str) {
    s.formats.format = ext.to_owned();
    write_settings(&s.formats);
}

fn pick_quality(s: &mut AppState, q: ExportQuality) {
    s.formats.quality = q;
    write_settings(&s.formats);
}

fn menu_duration(s: &AppState) -> f32 {
    s.formats.menu.as_ref().map_or(0.0, |m| m.duration_s)
}

fn menu_photos(s: &mut AppState) -> &mut Photos {
    &mut s.formats.photos
}

const PHOTOS: photos::Owner = photos::Owner { key: "export", photos: menu_photos, duration: menu_duration };

/// Photos only go under a sound: a Redub video keeps its own picture.
fn video_job(f: &FormatsState, m: &Menu) -> Result<VideoJob, String> {
    let images = if m.video.is_none() { f.photos.chosen(m.duration_s)? } else { Vec::new() };
    Ok(VideoJob {
        path: m.video.clone().unwrap_or_else(|| m.src.clone()),
        subtitles: f.subtitles.then(|| position(f)),
        transitions: m.video.is_none() && f.photos.fades(),
        images,
        sidecar: m.sidecar.clone(),
    })
}

fn video_request(v: &VideoJob, dest: &Path, format: &str) -> protocol::Request {
    protocol::video_export(&VideoExportParams {
        path: &v.path,
        dest,
        format,
        subtitles: v.subtitles,
        images: &v.images,
        transitions: v.transitions,
        sidecar: v.sidecar.as_deref(),
    })
}

fn start_export(s: &mut AppState) {
    let Some(menu) = s.formats.menu.take() else { return };
    if s.formats.busy() {
        shell::toast(s, Tone::Warning, "An export is already running.");
        return;
    }
    if s.shell.scripted() {
        return;
    }
    let format = chosen(&s.formats, &menu).to_owned();
    let video = if is_video(&format) {
        match video_job(&s.formats, &menu) {
            Ok(v) => Some(v),
            Err(e) => {
                s.formats.menu = Some(menu);
                shell::toast(s, Tone::Warning, e);
                return;
            }
        }
    } else {
        None
    };
    let name = format!(
        "{}.{format}",
        menu.src.file_stem().map_or_else(|| "audio".into(), |n| n.to_string_lossy().into_owned())
    );
    let (ext, label) = (format.clone(), label_of(&format).to_owned());
    let title = match () {
        _ if is_subtitles(&format) => crate::i18n::t("dialog.save_subtitles"),
        _ if video.is_some() => crate::i18n::t("dialog.export_video"),
        _ => crate::i18n::t("dialog.export_audio"),
    };
    let dir = menu.src.parent().map(Path::to_path_buf).filter(|d| d.is_dir());
    s.formats.phase = Phase::Picking(Box::new(Job { menu, format, quality: s.formats.quality, video }));
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new().set_title(title).set_file_name(name).add_filter(label, &[ext]);
        if let Some(d) = dir {
            dialog = dialog.set_directory(d);
        }
        let choice = dialog.save_file();
        crate::ui::events::post(move |s| on_picked(s, choice));
    });
}

fn finish_pick(s: &mut AppState, job: Job, mut dest: PathBuf) {
    if dest.extension().is_none_or(|e| !e.to_string_lossy().eq_ignore_ascii_case(&job.format)) {
        let mut name = dest.as_os_str().to_owned();
        name.push(".");
        name.push(&job.format);
        dest = PathBuf::from(name);
    }
    if let Some(v) = &job.video {
        start_video(s, job.menu.clone(), &job.format, v, dest);
        return;
    }
    if is_subtitles(&job.format) {
        let params = subtitles_params(&job.menu, &job.format, &dest);
        match shell::request(s, "subtitles.export", params) {
            Some(req) => s.formats.phase = Phase::Exporting { req, dest },
            None => shell::toast(s, Tone::Danger, "The engine is not running, so the subtitles cannot be saved yet."),
        }
        return;
    }
    // tmp is emptied when the engine starts, so the playback WAV may be gone.
    let audio = if job.menu.audio.is_file() { job.menu.audio } else { job.menu.src };
    let audio_is_wav = audio.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("wav"));
    if job.format == "wav" && audio_is_wav {
        if same_file(&audio, &dest) {
            shell::toast(s, Tone::Success, format!("{} is already saved there", file_name(&dest)));
            return;
        }
        match std::fs::copy(&audio, &dest) {
            Ok(n) => shell::toast(s, Tone::Success, format!("Exported {} ({})", file_name(&dest), size_text(n))),
            Err(e) => shell::toast(
                s,
                Tone::Danger,
                super::errors::logged("The file could not be saved there. Check that the folder has free space.", e),
            ),
        }
        return;
    }
    let params = json!({ "path": audio, "format": job.format, "dest": dest, "quality": job.quality.as_str() });
    match shell::request(s, "audio.export", params) {
        Some(req) => s.formats.phase = Phase::Exporting { req, dest },
        None => shell::toast(s, Tone::Danger, "The engine is not running, so this format cannot be made yet."),
    }
}

fn subtitles_params(m: &Menu, format: &str, dest: &Path) -> Value {
    let mut params = json!({ "format": format, "dest": dest });
    match &m.lines {
        Some(lines) => params["segments"] = json!(lines),
        None => {
            params["path"] = json!(m.src);
            if let Some(side) = &m.sidecar {
                params["sidecar"] = json!(side);
            }
        }
    }
    params
}

fn start_video(s: &mut AppState, menu: Menu, format: &str, v: &VideoJob, dest: PathBuf) {
    if same_file(&v.path, &dest) {
        if v.subtitles.is_some() {
            shell::toast(s, Tone::Warning, "Choose another name: a video cannot be written over itself.");
        } else {
            shell::toast(s, Tone::Success, format!("{} is already saved there", file_name(&dest)));
        }
        return;
    }
    let (method, params) = video_request(v, &dest, format);
    match shell::request(s, method, params) {
        Some(req) => {
            let run = VideoRun { req, job: None, dest, stage: "prepare".into(), pct: 0.0, cancel: false };
            s.formats.phase = Phase::Video(run);
            s.formats.menu = Some(menu);
        }
        None => shell::toast(s, Tone::Danger, "The engine is not running, so the video cannot be made yet."),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn chip_grid(p: Palette, cur: &str, formats: &[&(&str, &str)]) -> El {
    let mut grid = col().w_full().gap(6.0);
    for chunk in formats.chunks(4) {
        let mut r = row().w_full().gap(6.0);
        for (ext, label) in chunk {
            let on = cur == *ext;
            let ext_owned = (*ext).to_owned();
            r = r.child(
                row()
                    .key(format!("export-fmt-{ext}"))
                    .role("button")
                    .label(*label)
                    .checked(on)
                    .focusable(true)
                    .grow(1.0)
                    .h(32.0)
                    .center()
                    .radius(16.0)
                    .fill(if on { p.accent.alpha(0.22) } else { p.well })
                    .border(1.0, if on { p.accent.alpha(0.55) } else { p.well_rim })
                    .hover(if on { p.accent.alpha(0.28) } else { p.glass_hover })
                    .motion(motion::UI)
                    .on_press(move |s: &mut AppState| pick_format(s, &ext_owned))
                    .child(text(*label).font(ty::LABEL).color(if on { p.text } else { p.text_dim }).a11y_hidden()),
            );
        }
        // Keep the last row's chips the same width as the rows above.
        for _ in chunk.len()..4 {
            r = r.child(el().grow(1.0).h(32.0));
        }
        grid = grid.child(r);
    }
    grid
}

fn format_chips(s: &AppState, p: Palette, m: &Menu) -> El {
    let cur = chosen(&s.formats, m);
    let subtitles: Vec<_> = EXPORT_SUBTITLES.iter().collect();
    if m.lines.is_some() {
        return chip_grid(p, cur, &subtitles);
    }
    let audio = writable(s);
    let video: Vec<_> = EXPORT_VIDEO.iter().filter(|(e, _)| s.formats.export_video.iter().any(|x| x == e)).collect();
    let group = |label: &str| text(label.to_owned()).font(ty::CAPTION).color(p.text_faint);
    let mut c = col().w_full().gap(6.0).child(group("Audio")).child(chip_grid(p, cur, &audio));
    if !video.is_empty() {
        c = c.child(group("Video").mt(4.0)).child(chip_grid(p, cur, &video));
    }
    c.child(group("Subtitles").mt(4.0)).child(chip_grid(p, cur, &subtitles))
}

fn quality_block(s: &AppState, p: Palette) -> El {
    let quality = segmented(p, "export-quality", &["High", "Standard", "Small"], s.formats.quality.index(), |s, i| {
        pick_quality(s, ExportQuality::from_index(i))
    });
    row().w_full().center_y().justify_between().child(text("Quality").font(ty::LABEL).color(p.text)).child(quality)
}

fn video_block(s: &AppState, p: Palette, m: &Menu) -> El {
    let f = &s.formats;
    let check = kit::checkbox(&p, f.subtitles, "Subtitles", |s| {
        s.formats.subtitles = !s.formats.subtitles;
        write_settings(&s.formats);
    });
    let place = segmented(p, "export-sub-at", &["Bottom", "Top"], usize::from(f.subtitles_top), |s, i| {
        s.formats.subtitles_top = i == 1;
        write_settings(&s.formats);
    });
    let subtitles = col()
        .w_full()
        .gap(3.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(col().grow(1.0).min_w(0.0).child(check))
                .children(f.subtitles.then_some(place)),
        )
        .children(
            f.subtitles
                .then(|| text("Timed from the result's text.").font(ty::CAPTION).color(p.text_faint).wrap().pl(32.0)),
        );
    let block = col().w_full().shrink().min_h(0.0).gap(10.0).child(subtitles);
    if m.video.is_some() {
        return block;
    }
    block.children(photos::block(p, PHOTOS, &f.photos, m.duration_s, false))
}

fn progress_body(p: Palette, run: &VideoRun) -> Vec<El> {
    let status = if run.cancel {
        "Cancelling…".to_owned()
    } else if run.stage == "encode" {
        format!("Encoding… {:.0} %", run.pct)
    } else {
        "Preparing…".to_owned()
    };
    let hide = Button::new("Hide").ghost().small().key("export-hide").on_press(|s| s.formats.menu = None).build(p);
    let stop = Button::new("Cancel export")
        .danger()
        .small()
        .key("export-stop")
        .disabled(run.cancel)
        .on_press(cancel_video)
        .build(p);
    vec![
        col()
            .w_full()
            .gap(1.0)
            .child(text("Exporting video").font(ty::TITLE).color(p.text))
            .child(text(file_name(&run.dest)).font(ty::CAPTION).color(p.text_faint).truncate()),
        progress_bar(p, (run.pct > 0.0).then_some(run.pct / 100.0)),
        col()
            .w_full()
            .gap(2.0)
            .child(text(status).font(ty::LABEL).color(p.text_dim))
            .child(text("It goes on when this is hidden.").font(ty::CAPTION).color(p.text_faint).wrap()),
        row().w_full().justify_between().center_y().child(hide).child(stop),
    ]
}

fn menu_body(s: &AppState, p: Palette, m: &Menu) -> Vec<El> {
    let format = chosen(&s.formats, m);
    let blurb_text = if lossless(format) {
        "Lossless: every detail is kept, so quality does not apply.".to_owned()
    } else {
        blurb(format).to_owned()
    };
    let options = if is_video(format) {
        Some(video_block(s, p, m))
    } else {
        (!lossless(format) && !is_subtitles(format)).then(|| quality_block(s, p))
    };
    let go = Button::new(if m.lines.is_some() { "Save…" } else { "Export…" })
        .primary()
        .small()
        .icon(&DOWNLOAD)
        .key("export-go")
        .on_press(start_export)
        .build(p);
    let cancel =
        Button::new("Cancel").ghost().small().key("export-cancel").on_press(|s| s.formats.menu = None).build(p);
    let choices = col()
        .key("export-choices")
        .w_full()
        .shrink()
        .min_h(0.0)
        .gap(12.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(12.0)
        .child(format_chips(s, p, m))
        .child(text(blurb_text).font(ty::CAPTION).color(p.text_dim).wrap())
        .children(options);
    vec![
        col()
            .w_full()
            .gap(1.0)
            .child(text(if m.lines.is_some() { "Save subtitles" } else { "Export as" }).font(ty::TITLE).color(p.text))
            .child(text(file_name(&m.src)).font(ty::CAPTION).color(p.text_faint).truncate()),
        choices,
        row().w_full().justify_between().center_y().child(cancel).child(go),
    ]
}

/// Added at the root after the screens so it draws above them.
pub fn overlay(s: &AppState, p: Palette) -> Option<El> {
    let m = s.formats.menu.as_ref()?;
    let scrim = el()
        .key("export-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.formats.menu = None);
    let body = match &s.formats.phase {
        Phase::Video(run) => progress_body(p, run),
        _ => menu_body(s, p, m),
    };
    // The photo rows need room for their names next to a preview, a folder button, a time and a remove button.
    let wide = is_video(chosen(&s.formats, m)) && s.formats.photos.on;
    let panel = col()
        .key("export-menu")
        .w(if wide { 420.0 } else { 318.0 })
        .min_h(0.0)
        .padding(14.0)
        .gap(12.0)
        .radius(radius::PANEL + 4.0)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.97))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .backdrop_blur(28.0)
        .anchored_fit(m.anchor.clone(), Side::Bottom, Align::End, 8.0)
        .transition(rune::Transition::scale(0.98))
        .children(body);
    let panel = glass_edge(p, panel);
    Some(el().key("export-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(scrim).child(panel))
}

/// For screenshots: the video part with three photos and subtitles on.
pub fn scene_video(s: &mut AppState) {
    let f = &mut s.formats;
    f.format = "mp4".into();
    f.subtitles = true;
    f.photos.on = true;
    f.photos_for = f.menu.as_ref().map(|m| m.src.clone());
    let duration = f.menu.as_ref().map_or(0.0, |m| m.duration_s);
    let photos = ["/tmp/photos/lake-morning.jpg", "/tmp/photos/old-town.png", "/tmp/photos/harbour-at-night.webp"];
    f.photos.add(photos.map(PathBuf::from).to_vec(), duration);
}

pub fn window_drops(root: El, s: &AppState) -> El {
    let exts = s.formats.import.clone();
    root.on_drop_files(|s: &mut AppState, files, _| on_window_drop(s, files))
        .accepts_files(move |p| has_ext(p, &exts) || super::book::is_text_path(p))
        .on_drop_hover(|s: &mut AppState, over, _| s.formats.over = over)
        .on_drop_rejected(|s: &mut AppState, _, _| shell::toast(s, Tone::Warning, "That kind of file is not supported. Try WAV, MP3, FLAC, M4A, MP4 or MKV, or a book: EPUB, DOCX, PDF, TXT."))
}

fn on_window_drop(s: &mut AppState, files: &[PathBuf]) {
    s.formats.over = false;
    let Some(path) = files.first().cloned() else { return };
    if super::book::is_text_path(&path) {
        if s.screen != Screen::Onboarding {
            super::book::drop_file(s, path);
        }
        return;
    }
    match s.screen {
        Screen::Onboarding => {}
        Screen::Voices => super::refmedia::drop_files(s, files),
        Screen::Speak | Screen::Train => {
            shell::set_screen(s, Screen::Record);
            super::record::import_dropped(s, files.to_vec());
        }
        Screen::Redub if files.len() > 1 => {
            shell::set_screen(s, Screen::Record);
            super::record::import_dropped(s, files.to_vec());
        }
        Screen::Record => super::record::import_dropped(s, files.to_vec()),
        _ => {
            shell::set_screen(s, Screen::Redub);
            super::redub::set_file(s, path);
        }
    }
}

fn writable(s: &AppState) -> Vec<&'static (&'static str, &'static str)> {
    let avail: Vec<_> = EXPORT_ALL.iter().filter(|(e, _)| s.formats.export.iter().any(|x| x == e)).collect();
    if avail.is_empty() { EXPORT_ALL.iter().collect() } else { avail }
}

pub fn output_format(s: &AppState) -> String {
    let f = &s.formats.output;
    if writable(s).iter().any(|(e, _)| e == f) { f.clone() } else { "wav".to_owned() }
}

fn pick_output(s: &mut AppState, ext: &str) {
    s.formats.output_menu = None;
    s.formats.output = ext.to_owned();
    if !s.shell.scripted() {
        super::onboarding::save_setting("output_format", json!(ext));
    }
}

pub fn output_chip(s: &AppState, p: Palette, key: &str) -> El {
    let label = format!("Save as {}", label_of(&output_format(s)));
    let k = key.to_owned();
    dropdown_chip(
        p,
        key,
        &icons::FILE,
        &label,
        format!("Results are saved as {}", label_of(&output_format(s))),
        true,
        move |s: &mut AppState| {
            if s.formats.output_menu.as_deref() == Some(k.as_str()) {
                s.formats.output_menu = None;
            } else {
                s.formats.menu = None;
                s.formats.output_menu = Some(k.clone());
            }
        },
    )
    .help("The format new results are saved in")
}

pub fn output_overlay(s: &AppState, p: Palette) -> Option<El> {
    let anchor = s.formats.output_menu.clone()?;
    let scrim = el()
        .key("outfmt-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.formats.output_menu = None);
    let cur = output_format(s);
    let mut list = col().w_full().gap(2.0);
    for (ext, label) in writable(s) {
        let on = cur == *ext;
        let e = (*ext).to_owned();
        list = list.child(
            row()
                .key(format!("outfmt-{ext}"))
                .role("button")
                .label(*label)
                .checked(on)
                .w_full()
                .min_h(40.0)
                .px(12.0)
                .py(4.0)
                .gap(10.0)
                .center_y()
                .radius(16.0)
                .fill(if on { p.accent.alpha(0.16) } else { Color::TRANSPARENT })
                .hover(p.glass_hover)
                .focusable(true)
                .motion(motion::UI)
                .on_press(move |s: &mut AppState| pick_output(s, &e))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(*label).font(ty::LABEL).color(p.text).a11y_hidden())
                        .child(text(blurb(ext)).font(ty::CAPTION).color(p.text_faint).truncate().a11y_hidden()),
                )
                .child(el().w(16.0).children(on.then(|| icon_el(&icons::CHECK, 14.0, p.accent)))),
        );
    }
    let panel = col()
        .key("outfmt-menu")
        .w(300.0)
        .min_h(0.0)
        .padding(10.0)
        .gap(8.0)
        .radius(radius::PANEL + 4.0)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.97))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .backdrop_blur(28.0)
        .anchored_fit(anchor, Side::Bottom, Align::End, 8.0)
        .transition(rune::Transition::scale(0.98))
        .child(
            col().w_full().gap(1.0).px(4.0).child(text("Save results as").font(ty::TITLE).color(p.text)).child(
                text("Speak and Redub save each new result as one file in this format.")
                    .font(ty::CAPTION)
                    .color(p.text_faint)
                    .wrap(),
            ),
        )
        .child(
            col()
                .key("outfmt-list")
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(12.0)
                .child(list),
        );
    Some(
        el().key("outfmt-menu-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(scrim)
            .child(glass_edge(p, panel)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::TextEdit;

    fn with_photos(n: usize, duration: f32) -> FormatsState {
        let mut f = FormatsState::default();
        f.photos.on = true;
        f.photos.add((1..=n).map(|i| PathBuf::from(format!("/p/{i}.jpg"))).collect(), duration);
        f
    }

    fn menu(video: Option<&str>, sidecar: Option<&str>) -> Menu {
        Menu {
            anchor: "a".into(),
            src: "/o/take.wav".into(),
            audio: "/tmp/play/take.wav".into(),
            video: video.map(PathBuf::from),
            duration_s: 60.0,
            sidecar: sidecar.map(PathBuf::from),
            lines: None,
        }
    }

    #[test]
    fn subtitles_come_from_the_lines_or_the_result() {
        let mut m = menu(None, Some("/d/design/1/take.json"));
        let dest = Path::new("/out/take.srt");
        assert_eq!(
            subtitles_params(&m, "srt", dest),
            json!({"format": "srt", "dest": "/out/take.srt", "path": "/o/take.wav", "sidecar": "/d/design/1/take.json"})
        );
        let f = FormatsState { format: "mp3".into(), ..Default::default() };
        assert_eq!(chosen(&f, &m), "mp3");
        let words = vec![(1.0, 1.5, "Hi.".to_owned())];
        m.lines = Some(vec![RedubSegmentIn { start: 1.0, end: 2.5, text: "Hi.".into(), words }]);
        assert_eq!(chosen(&f, &m), "srt");
        assert_eq!(
            subtitles_params(&m, "vtt", Path::new("/out/take.vtt")),
            json!({
                "format": "vtt",
                "dest": "/out/take.vtt",
                "segments": [{"start": 1.0, "end": 2.5, "text": "Hi.", "words": [[1.0, 1.5, "Hi."]]}],
            })
        );
    }

    fn sent(f: &FormatsState, m: &Menu) -> (&'static str, Value) {
        video_request(&video_job(f, m).unwrap(), Path::new("/out/take.webm"), "webm")
    }

    #[test]
    fn video_export_params() {
        let mut f = with_photos(3, 60.0);
        f.photos.list[1].start = TextEdit::new("0:15");
        f.subtitles = true;
        f.subtitles_top = true;
        let (method, p) = sent(&f, &menu(None, Some("/d/design/1/take.json")));
        assert_eq!(method, "video.export");
        assert_eq!(
            p,
            json!({
                "path": "/o/take.wav",
                "dest": "/out/take.webm",
                "format": "webm",
                "subtitles": {"position": "top"},
                "images": [
                    {"path": "/p/1.jpg", "start": 0.0},
                    {"path": "/p/2.jpg", "start": 15.0},
                    {"path": "/p/3.jpg", "start": 40.0},
                ],
                "sidecar": "/d/design/1/take.json",
            })
        );

        f.photos.list[1].start = TextEdit::new("0:20");
        f.subtitles = false;
        let (_, p) = sent(&f, &menu(None, None));
        assert_eq!(p["subtitles"], Value::Null);
        assert_eq!(p["images"], json!([{"path": "/p/1.jpg"}, {"path": "/p/2.jpg"}, {"path": "/p/3.jpg"}]));
        assert!(p.get("sidecar").is_none());

        let (_, p) = sent(&f, &menu(Some("/o/take.mp4"), None));
        assert_eq!((p["path"].as_str(), p["images"].clone()), (Some("/o/take.mp4"), json!([])));

        f.photos.on = false;
        assert_eq!(sent(&f, &menu(None, None)).1["images"], json!([]));
    }
}
