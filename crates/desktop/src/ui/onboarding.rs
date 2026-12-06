use std::path::{Path, PathBuf};
use std::process::Command;

use rune::{Cx, El, TextEdit, col, el, row, text};
use serde_json::{Value, json};

use crate::engine::EngineMsg;
use crate::i18n::{t, tf};
use crate::state::{AppState, Screen};
use crate::ui::components::Tone;
use crate::ui::events;
use crate::ui::shell::EngineStatus as ShellEngine;
use crate::ui::theme::{self, Palette, radius, ty};
use crate::ui::voices::kit::{self, BtnKind};

pub fn data_dir() -> PathBuf {
    // Tests write settings and drafts: never into the user's data folder.
    if cfg!(test) {
        return std::env::var_os("MIMVOX_DATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join(format!("mimvox-test-{}", std::process::id())));
    }
    crate::engine::default_data_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn runtime_toml_path() -> PathBuf {
    std::env::var_os("MIMVOX_RUNTIME").map(PathBuf::from).unwrap_or_else(|| data_dir().join("runtime.toml"))
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub(crate) fn read_settings() -> Value {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_settings(path: &Path, v: &Value) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(v) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

pub(crate) fn update_settings(f: impl FnOnce(&mut Value)) {
    let mut v = read_settings();
    if !v.is_object() {
        v = json!({});
    }
    f(&mut v);
    write_settings(&settings_path(), &v);
}

pub fn setting(key: &str) -> Option<Value> {
    read_settings().get(key).cloned()
}

pub fn save_setting(key: &str, value: Value) {
    update_settings(|v| v[key] = value);
}

pub fn saved_active_voice() -> Option<String> {
    read_settings().get("active_voice").and_then(Value::as_str).map(str::to_string)
}

pub fn save_active_voice(id: Option<&str>) {
    update_settings(|v| {
        v["active_voice"] = match id {
            Some(id) => json!(id),
            None => Value::Null,
        }
    });
}

pub fn saved_speed() -> f32 {
    read_settings().get("speed").and_then(Value::as_f64).map_or(1.0, |v| (v as f32).clamp(0.8, 1.3))
}

pub fn save_speed(speed: f32) {
    update_settings(|v| v["speed"] = json!((f64::from(speed) * 100.0).round() / 100.0));
}

/// (mode, spoken language, review before dubbing, translate-to); each `None` when never saved.
pub fn saved_redub_prefs() -> (Option<String>, Option<String>, Option<bool>, Option<String>) {
    let v = read_settings();
    let text = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    (text("redub_mode"), text("redub_language"), v.get("redub_review").and_then(Value::as_bool), text("redub_target"))
}

pub fn save_redub_prefs(mode: &str, language: &str, review: bool, target: &str) {
    update_settings(|v| {
        v["redub_mode"] = json!(mode);
        v["redub_language"] = json!(language);
        v["redub_review"] = json!(review);
        v["redub_target"] = json!(target);
    });
}

/// `None` = system default.
pub fn saved_microphone() -> Option<String> {
    read_settings().get("microphone").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_string)
}

pub fn save_microphone(name: Option<&str>) {
    update_settings(|v| {
        v["microphone"] = match name {
            Some(n) => json!(n),
            None => Value::Null,
        }
    });
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceInfo {
    pub backend: Option<String>,
    pub name: Option<String>,
    pub vram_gb: Option<f32>,
    pub version: Option<String>,
    pub vendor: Option<String>,
}

impl DeviceInfo {
    fn from_hello(h: &crate::engine::protocol::Hello) -> DeviceInfo {
        let some = |v: &str| (!v.is_empty()).then(|| v.to_owned());
        DeviceInfo {
            backend: some(&h.device.backend),
            name: some(&h.device.name),
            vram_gb: (h.device.vram_gb > 0.0).then_some(h.device.vram_gb),
            version: some(&h.version),
            vendor: some(&h.device.vendor),
        }
    }
}

pub struct OnboardingState {
    pub runtime_present: bool,
    pub runtime_outdated: bool,
    pub device: Option<DeviceInfo>,
    pub setup_note: Option<(Tone, String)>,
    pub setup_started: bool,
    /// Passed to setup as `--data-dir`.
    pub location: TextEdit,
    /// (path it was measured for, bytes).
    free_space: Option<(String, Option<u64>)>,
    free_asked: String,
    free_due: Option<f64>,
    free_seen: String,
    picking: bool,
}

/// Measured on `path` or its nearest existing parent.
pub(crate) fn free_bytes(path: &str) -> Option<u64> {
    let mut p = PathBuf::from(path);
    while !p.exists() {
        if !p.pop() {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let script = format!(
            "[System.IO.DriveInfo]::new((Get-Item -LiteralPath '{}').PSDrive.Root).AvailableFreeSpace",
            p.display().to_string().replace('\'', "''")
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
    #[cfg(not(windows))]
    {
        let out = Command::new("df").args(["-Pk"]).arg(&p).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let kib: u64 = text.lines().nth(1)?.split_whitespace().nth(3)?.parse().ok()?;
        Some(kib * 1024)
    }
}

impl Default for OnboardingState {
    fn default() -> Self {
        OnboardingState {
            runtime_present: runtime_toml_path().is_file(),
            runtime_outdated: runtime_outdated(),
            device: None,
            setup_note: None,
            setup_started: false,
            location: TextEdit::new(data_dir().display().to_string()),
            free_space: None,
            free_asked: String::new(),
            free_due: None,
            free_seen: String::new(),
            picking: false,
        }
    }
}

pub fn needed(s: &AppState) -> bool {
    !s.onboarding.runtime_present
}

pub fn backend(s: &AppState) -> Option<&str> {
    s.onboarding.device.as_ref().and_then(|d| d.backend.as_deref())
}

pub fn recheck(s: &mut AppState) -> bool {
    let was_outdated = s.onboarding.runtime_outdated;
    s.onboarding.runtime_outdated = runtime_outdated();
    if was_outdated && !s.onboarding.runtime_outdated {
        // Setup brought the runtime up to date: the running engine still has the old packages loaded.
        super::shell::restart_engine(s);
        super::shell::toast(s, Tone::Success, t("onboarding.runtime_updated"));
        return true;
    }
    let was = s.onboarding.runtime_present;
    s.onboarding.runtime_present = runtime_toml_path().is_file();
    if s.onboarding.runtime_present && !was {
        // Setup may have moved the data dir (location.toml pointer): follow it.
        let dir = data_dir();
        s.shell.data_dir = dir.clone();
        s.record.data_dir = dir;
    }
    s.onboarding.runtime_present != was
}

/// `tools/setup/runtime_version.txt`, the file setup also reads.
fn required_runtime() -> Option<u32> {
    let text = std::fs::read_to_string(
        crate::engine::find_resources()?.join("tools").join("setup").join("runtime_version.txt"),
    )
    .ok()?;
    text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?.parse().ok()
}

/// Runtimes set up before the version was recorded count as 1.
fn installed_runtime() -> u32 {
    std::fs::read_to_string(runtime_toml_path())
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| t.get("setup")?.get("runtime_version")?.as_integer())
        .map_or(1, |v| v.max(0) as u32)
}

fn runtime_outdated() -> bool {
    runtime_toml_path().is_file() && required_runtime().is_some_and(|need| installed_runtime() < need)
}

/// The parts whose own install card this screen shows: the banner leaves their lines to the card.
fn own_cards(s: &AppState) -> &'static [&'static str] {
    match s.screen {
        Screen::Train => &["training"],
        Screen::Redub => &["translation"],
        Screen::Design if super::design::designers(s).is_empty() => &["omnivoice", "voxcpm"],
        _ => &[],
    }
}

fn run_setup_update(s: &mut AppState) {
    super::setuprun::update_runtime(s);
}

pub fn runtime_banner(s: &AppState, p: Palette) -> Option<El> {
    use super::components::{Button, glass_card, icon_el, icons, progress_bar};
    use super::setuprun;
    let running = setuprun::running(s);
    let missing = if running { None } else { setuprun::missing_list(s, p, own_cards(s)) };
    if !(s.onboarding.runtime_outdated || running || missing.is_some()) || s.screen == Screen::Onboarding {
        return None;
    }
    let (title, detail) = if running {
        let step = setuprun::current(s).map(|st| st.label.clone()).unwrap_or_else(|| t("setup.starting"));
        (tf("onboarding.updating", &[("step", &step)]), setuprun::status_line(s))
    } else if missing.is_some() {
        (t("onboarding.missing_title"), t("onboarding.missing_parts"))
    } else if let setuprun::Phase::Error(e) = &s.setup.phase {
        (t("onboarding.update_stopped"), e.clone())
    } else if s.setup.phase == setuprun::Phase::Stopped {
        (t("onboarding.update_stopped"), t("setup.stopped"))
    } else if let setuprun::Phase::Finished(false) = &s.setup.phase {
        (t("onboarding.update_unfinished"), t("onboarding.update_failed_steps"))
    } else {
        (t("onboarding.update_needed"), tf("onboarding.update_needed_text", &[("version", &env!("CARGO_PKG_VERSION"))]))
    };
    let title = text(title).font(ty::LABEL).color(p.text);
    if let Some(list) = missing {
        let hide = Button::new(t("onboarding.hide"))
            .ghost()
            .small()
            .key("runtime-missing-hide")
            .on_press(|s| s.setup.missing.clear())
            .build(p);
        let info = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(row().w_full().gap(12.0).center_y().child(title.grow(1.0).min_w(0.0)).child(hide))
            .child(text(detail).font(ty::CAPTION).color(p.text_dim).wrap().max_lines(2))
            .child(list.pt(4.0));
        let row_ = row()
            .key("runtime-banner")
            .w_full()
            .px(14.0)
            .py(9.0)
            .gap(12.0)
            .child(icon_el(&icons::ALERT, 16.0, p.warn).mt(4.0))
            .child(info);
        return Some(el().w_full().px(16.0).child(glass_card(p).w_full().child(row_)));
    }
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title)
        .child(text(detail).font(ty::CAPTION).color(p.text_dim).wrap().max_lines(2));
    if running {
        info = info.child(el().w_full().pt(4.0).child(progress_bar(p, Some(setuprun::progress(s)))));
    }
    let button = if running {
        Button::new(t("onboarding.cancel")).ghost().small().key("runtime-cancel").on_press(setuprun::cancel).build(p)
    } else {
        Button::new(t("onboarding.run_setup"))
            .primary()
            .small()
            .icon(&icons::REFRESH)
            .key("runtime-setup")
            .on_press(run_setup_update)
            .build(p)
    };
    let row_ = row()
        .key("runtime-banner")
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .child(icon_el(&icons::ALERT, 16.0, p.warn))
        .child(info)
        .child(button);
    Some(el().w_full().px(16.0).child(glass_card(p).w_full().child(row_)))
}

pub fn on_focus(s: &mut AppState) {
    if (!s.onboarding.runtime_present || s.onboarding.runtime_outdated) && !s.shell.scripted() {
        recheck(s);
    }
}

const FREE_DEBOUNCE_S: f64 = 0.4;

pub fn settle(s: &mut AppState) -> bool {
    if s.screen != Screen::Onboarding || s.onboarding.runtime_present || s.shell.scripted() {
        s.onboarding.free_due = None;
        return false;
    }
    let now = s.shell.now;
    let o = &mut s.onboarding;
    let path = o.location.text.trim().to_owned();
    if path == o.free_asked {
        o.free_due = None;
        return false;
    }
    if path != o.free_seen || o.free_due.is_none() {
        o.free_seen = path.clone();
        o.free_due = Some(now + FREE_DEBOUNCE_S);
        return false;
    }
    match o.free_due {
        Some(due) if now + 1e-3 >= due => {
            o.free_due = None;
            o.free_asked = path.clone();
            std::thread::spawn(move || {
                let bytes = free_bytes(&path);
                events::post(move |s| s.onboarding.free_space = Some((path, bytes)));
            });
        }
        _ => {}
    }
    false
}

pub fn next_due(s: &AppState) -> Option<f64> {
    s.onboarding.free_due
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    if let EngineMsg::Ready(h) = msg {
        s.onboarding.device = Some(DeviceInfo::from_hello(h));
        s.onboarding.runtime_present = true;
    }
}

fn pick_location(s: &mut AppState) {
    if s.onboarding.picking || s.shell.scripted() {
        return;
    }
    s.onboarding.picking = true;
    let start = PathBuf::from(s.onboarding.location.text.trim());
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new().set_title("Choose where to install the speech engine and models");
        if let Some(dir) = Some(start).filter(|d| d.is_dir()).or_else(dirs::home_dir) {
            dialog = dialog.set_directory(dir);
        }
        let choice = dialog.pick_folder();
        events::post(move |s| {
            s.onboarding.picking = false;
            if let Some(dir) = choice {
                s.onboarding.location = TextEdit::new(dir.display().to_string());
            }
        });
    });
}

fn run_setup(s: &mut AppState) {
    let location = s.onboarding.location.text.clone();
    s.onboarding.setup_started = true;
    super::setuprun::start(s, &location);
}

fn finish(s: &mut AppState) {
    super::shell::set_screen(s, Screen::Record);
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = theme::palette(s, cx);
    let o = &s.onboarding;

    let hero = row().w_full().gap(16.0).center_y().child(crate::ui::shell::brand_mark(s, 56.0)).child(
        col()
            .gap(4.0)
            .child(text(t("onboarding.welcome")).font(ty::DISPLAY).color(p.text))
            .child(text("Mimvox").font(ty::TITLE).color(p.text_dim)),
    );

    let intro = text(t("onboarding.intro")).font(ty::BODY).color(p.text_dim).wrap();

    let steps = row()
        .w_full()
        .gap(12.0)
        .child(step(&p, 1, &t("onboarding.step_record"), &t("onboarding.step_record_sub")))
        .child(step(&p, 2, &t("onboarding.step_train"), &t("onboarding.step_train_sub")))
        .child(step(&p, 3, &t("onboarding.step_speak"), &t("onboarding.step_speak_sub")));

    let mut page = col().w_full().gap(18.0).child(kit::panel(&p).gap(18.0).child(hero).child(intro).child(steps));
    page = page.child(engine_card(&p, s));

    let ready = o.runtime_present;
    let hint = if !o.runtime_present { t("onboarding.hint_setup_first") } else { t("onboarding.hint_ready") };
    page = page.child(
        row()
            .w_full()
            .gap(14.0)
            .center_y()
            .justify_end()
            .child(text(hint).font(ty::CAPTION).color(p.text_dim))
            .child(kit::big_button(&p, &t("onboarding.get_started"), ready, finish)),
    );
    kit::page(page)
}

fn step(p: &Palette, n: u32, title: &str, sub: &str) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .padding(14.0)
        .radius(radius::CARD)
        .fill(p.well)
        .border(1.0, p.well_rim)
        .child(
            el().size(24.0, 24.0)
                .radius(radius::CONTROL)
                .center()
                .fill(p.accent.alpha(0.25))
                .child(text(n.to_string()).font(ty::LABEL).color(p.accent)),
        )
        .child(text(title.to_string()).font(ty::TITLE).color(p.text))
        .child(text(sub.to_string()).font(ty::CAPTION).color(p.text_dim).wrap())
}

fn location_block(p: &Palette, o: &OnboardingState, needed_gb: f32) -> El {
    let free = o.free_space.clone();
    let (line, tone_ok) = match free {
        Some((path, Some(b))) if path == o.location.text.trim() => {
            let ok = b as f64 / 1e9 >= f64::from(needed_gb);
            let free = format!("{:.1}", b as f64 / 1e9);
            let line = if ok {
                tf("onboarding.free", &[("free", &free)])
            } else {
                tf("onboarding.free_short", &[("free", &free), ("needed", &format!("{needed_gb:.0}"))])
            };
            (line, ok)
        }
        Some((path, None)) if path == o.location.text.trim() => (t("onboarding.free_unknown"), true),
        _ => (t("onboarding.free_checking"), true),
    };
    col()
        .key("location")
        .w_full()
        .gap(8.0)
        .child(text(t("onboarding.location")).font(ty::LABEL).color(p.text))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(kit::field(p, &o.location, &t("onboarding.location_placeholder"), |s: &mut AppState| {
                    &mut s.onboarding.location
                }))
                .child(kit::button(p, &t("onboarding.change_location"), BtnKind::Glass, !o.picking, pick_location)),
        )
        .child(
            text(tf("onboarding.location_hint", &[("free", &line)]))
                .font(ty::CAPTION)
                .color(if tone_ok { p.text_faint } else { p.warn })
                .wrap(),
        )
        .children(
            (!o.location.text.trim().is_empty() && !std::path::Path::new(o.location.text.trim()).is_dir())
                .then(|| text(t("onboarding.folder_new")).font(ty::CAPTION).color(p.text_dim).wrap()),
        )
}

fn engine_card(p: &Palette, s: &AppState) -> El {
    let o = &s.onboarding;
    let mut card = kit::card(p).gap(14.0).child(text(t("onboarding.engine_title")).font(ty::TITLE).color(p.text));

    let (badge, line) = if super::setuprun::running(s) {
        (kit::badge(p, &t("onboarding.badge_setting_up"), Tone::Accent), t("onboarding.engine_installing"))
    } else if o.runtime_present {
        (kit::badge(p, &t("onboarding.badge_found"), Tone::Success), t("onboarding.engine_installed"))
    } else {
        (kit::badge(p, &t("onboarding.badge_missing"), Tone::Warning), t("onboarding.engine_missing"))
    };
    card =
        card.child(row().w_full().gap(10.0).center_y().child(badge).child(text(line).font(ty::BODY).color(p.text_dim)));

    let run = &s.setup;
    let running = super::setuprun::running(s);
    if !o.runtime_present || running || run.phase != super::setuprun::Phase::Idle {
        if !o.runtime_present && run.phase == super::setuprun::Phase::Idle {
            card = card
                .child(text(t("onboarding.setup_intro")).font(ty::CAPTION).color(p.text_dim).wrap())
                .child(super::setuprun::chooser(s, *p))
                .child(location_block(p, o, super::setuprun::chosen_gb(s) + 4.0));
        } else {
            if run.phase == super::setuprun::Phase::Finished(true) && !run.missing.is_empty() {
                card = card
                    .child(kit::notice(p, Tone::Warning, &t("onboarding.missing_parts")))
                    .children(super::setuprun::missing_list(s, *p, &[]));
            }
            card = card.child(super::setuprun::panel(s, *p));
        }
        match &run.phase {
            super::setuprun::Phase::Error(e) => card = card.child(kit::notice(p, Tone::Danger, e)),
            super::setuprun::Phase::Stopped => card = card.child(kit::notice(p, Tone::Neutral, &t("setup.stopped"))),
            super::setuprun::Phase::Finished(true) if !run.missing.is_empty() => {}
            super::setuprun::Phase::Finished(true) => {
                card = card.child(kit::notice(p, Tone::Success, &t("onboarding.setup_finished")))
            }
            super::setuprun::Phase::Finished(false) => {
                card = card.child(kit::notice(p, Tone::Danger, &t("onboarding.steps_failed")))
            }
            _ => {}
        }
        let mut buttons = row().gap(10.0);
        if running {
            buttons =
                buttons.child(kit::button(p, &t("onboarding.cancel"), BtnKind::Glass, true, super::setuprun::cancel));
        } else if !o.runtime_present || !matches!(run.phase, super::setuprun::Phase::Finished(true)) {
            let label = if o.setup_started { t("onboarding.run_setup_again") } else { t("onboarding.run_setup") };
            buttons = buttons.child(kit::button(p, &label, BtnKind::Primary, true, run_setup));
        }
        if !run.log.is_empty() {
            let label = if run.show_log { t("onboarding.hide_details") } else { t("onboarding.show_details") };
            buttons = buttons.child(kit::button(p, &label, BtnKind::Glass, true, super::setuprun::toggle_log));
        }
        card = card.child(buttons);
    }
    if let Some((tone, msg)) = &o.setup_note {
        card = card.child(kit::notice(p, *tone, msg));
    }

    match &s.shell.engine {
        ShellEngine::Idle | ShellEngine::Starting { .. } if o.runtime_present => {
            card = card.child(text(t("onboarding.engine_starting")).font(ty::CAPTION).color(p.text_faint));
        }
        ShellEngine::Stopped { detail, .. } => {
            let text = tf("onboarding.engine_stopped", &[("detail", detail)]);
            card = card.child(kit::notice(p, Tone::Danger, text.trim_end()));
        }
        ShellEngine::Unavailable { reason } if reason != super::shell::NOT_INSTALLED => {
            card = card.child(kit::notice(p, Tone::Warning, reason));
        }
        _ => {}
    }

    if let Some(d) = &o.device {
        card = card.child(el().w_full().h(1.0).fill(p.rim_bottom));
        let backend = match (d.backend.as_deref(), d.vendor.as_deref()) {
            (Some("cuda"), Some("amd")) => "ROCm".to_string(),
            (Some(b), _) => b.to_uppercase(),
            (None, _) => t("onboarding.backend_unknown"),
        };
        let mut rows = col().gap(6.0);
        rows = rows.child(kv(
            p,
            &t("onboarding.device"),
            d.name.clone().unwrap_or_else(|| t("onboarding.device_unknown")),
        ));
        if let Some(v) = d.vram_gb {
            rows = rows.child(kv(p, &t("onboarding.video_memory"), format!("{v:.0} GB")));
        }
        rows = rows.child(kv(p, &t("onboarding.backend"), backend));
        card = card.child(rows);
        match d.backend.as_deref() {
            Some("cpu") => card = card.child(kit::notice(p, Tone::Warning, &t("onboarding.no_gpu"))),
            Some("mps") => card = card.child(kit::notice(p, Tone::Warning, &t("onboarding.mps"))),
            _ => {
                if d.vram_gb.is_some_and(|v| v < 6.0) {
                    card = card.child(kit::notice(p, Tone::Warning, &t("onboarding.low_vram")));
                }
            }
        }
    }
    card
}

fn kv(p: &Palette, k: &str, v: String) -> El {
    row()
        .w_full()
        .gap(12.0)
        .child(text(k.to_string()).font(ty::CAPTION).color(p.text_faint).w(110.0))
        .child(text(v).font(ty::BODY).color(p.text).grow(1.0).min_w(0.0).truncate())
}

fn base(s: &mut AppState) {
    s.screen = Screen::Onboarding;
    s.shell.set_engine(ShellEngine::Unavailable { reason: super::shell::NOT_INSTALLED.into() });
    s.onboarding = OnboardingState {
        runtime_present: false,
        device: None,
        setup_note: None,
        setup_started: false,
        ..OnboardingState::default()
    };
    let loc = "/home/me/.local/share/mimvox".to_string();
    s.onboarding.location = TextEdit::new(loc.clone());
    s.onboarding.free_asked = loc.clone();
    s.onboarding.free_space = Some((loc, Some(412_300_000_000)));
}

fn device(backend: &str, name: &str, vram: f32) -> Option<DeviceInfo> {
    Some(DeviceInfo {
        backend: Some(backend.into()),
        name: Some(name.into()),
        vram_gb: Some(vram),
        version: Some("0.1.0".into()),
        vendor: None,
    })
}

fn scene_welcome(s: &mut AppState) {
    base(s);
}
fn scene_setup_missing(s: &mut AppState) {
    base(s);
}

fn scene_install_training(s: &mut AppState) {
    scene_ready_gpu(s);
    s.shell.components = Some(vec!["speech".into(), "translation".into()]);
    s.screen = Screen::Train;
}

fn scene_setup_running(s: &mut AppState) {
    base(s);
    s.onboarding.setup_started = true;
    super::setuprun::scene_running(s);
}
fn scene_setup_missing_part(s: &mut AppState) {
    base(s);
    s.onboarding.setup_started = true;
    s.onboarding.runtime_present = true;
    super::setuprun::scene_finished_missing(s);
}

fn scene_missing_banner(s: &mut AppState) {
    scene_ready_gpu(s);
    s.screen = Screen::Record;
    s.setup.phase = super::setuprun::Phase::Finished(true);
    s.setup.missing = vec![("cast".into(), "server".into()), ("ukrainian".into(), "incomplete".into())];
}

fn scene_missing_retry_failed(s: &mut AppState) {
    scene_install_training(s);
    s.setup.phase = super::setuprun::Phase::Finished(true);
    s.setup.adding = Some("training".into());
    s.setup.missing = vec![("training".into(), "server".into()), ("cast".into(), "disk".into())];
}

fn scene_setup_stopped(s: &mut AppState) {
    base(s);
    s.onboarding.setup_started = true;
    s.setup.phase = super::setuprun::Phase::Error(super::setuprun::stopped_message(None));
}

fn scene_ready_gpu(s: &mut AppState) {
    base(s);
    s.onboarding.runtime_present = true;
    s.shell.set_engine(ShellEngine::Ready { device: None, tts: Some("ready".into()), rvc: Some("ready".into()) });
    s.onboarding.device = device("cuda", "NVIDIA GeForce RTX 4070", 12.0);
}
fn scene_cpu_warning(s: &mut AppState) {
    scene_ready_gpu(s);
    s.onboarding.device = device("cpu", "CPU", 0.0);
    s.onboarding.device.as_mut().unwrap().vram_gb = None;
}
fn scene_engine_stopped(s: &mut AppState) {
    scene_ready_gpu(s);
    s.onboarding.device = None;
    s.shell.set_engine(ShellEngine::Stopped { code: Some(1), detail: t("engine.no_start") });
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("onboarding-welcome", scene_welcome),
        ("onboarding-setup", scene_setup_missing),
        ("onboarding-setup-running", scene_setup_running),
        ("install-training", scene_install_training),
        ("onboarding-setup-missing", scene_setup_missing_part),
        ("setup-missing-banner", scene_missing_banner),
        ("setup-missing-retry-failed", scene_missing_retry_failed),
        ("setup-stopped", scene_setup_stopped),
        ("onboarding-ready", scene_ready_gpu),
        ("onboarding-cpu", scene_cpu_warning),
        ("onboarding-stopped", scene_engine_stopped),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_settings_leaves_no_tmp_behind_and_the_file_parses() {
        let dir = std::env::temp_dir().join(format!("mimvox-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // a stale tmp the atomic writer leaves by crashing between write and rename
        std::fs::write(path.with_extension("json.tmp"), "{\"spe").unwrap();
        write_settings(&path, &json!({"speed": 1.25}));
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(got, json!({"speed": 1.25}));
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
