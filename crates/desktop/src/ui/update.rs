use super::components::{Button, Tone, badge, icon_button, icon_el, icons, progress_bar};
use super::events;
use super::shell::EngineStatus;
use super::theme::{Palette, radius, ty};
use super::voices::kit;
use crate::i18n::{t, tf};
use crate::state::AppState;
use crate::update::{self, Failure, Found, Kind, Release};
use rune::{Color, Cycle, El, ScrollSpec, Tx, col, el, row, text};
use serde_json::json;
use std::cmp::Ordering;

#[derive(Default)]
pub struct UpdateState {
    asked: bool,
    found: Option<Found>,
    phase: Phase,
    /// "Later": hidden until the next launch.
    hidden: bool,
    /// Opened once the handler's frame is done (`Tx::open_url`).
    open: Option<String>,
    dialog: bool,
    /// `None`: the one being installed, else the installed one, else the newest.
    selected: Option<String>,
    list: List,
    checking: bool,
    checked: Option<(Tone, String)>,
    /// Scenes: an installed copy's dialog from a development build.
    kind: Option<Kind>,
}

fn kind(s: &AppState) -> Kind {
    s.update.kind.unwrap_or_else(update::kind)
}

#[derive(Default)]
enum Phase {
    #[default]
    Offered,
    Downloading {
        got: u64,
        total: Option<u64>,
    },
    Ready,
    Failed(String),
}

#[derive(Default)]
enum List {
    #[default]
    NotAsked,
    Loading,
    Loaded(Vec<Release>),
    Failed(String),
}

/// `"check_updates": false` in settings.json turns the check off; `"skip_update": "<version>"` hides that version.
fn setting(key: &str) -> Option<serde_json::Value> {
    super::onboarding::read_settings().get(key).cloned()
}

fn engine_settled(s: &AppState) -> bool {
    matches!(
        s.shell.engine,
        EngineStatus::Ready { .. } | EngineStatus::Stopped { .. } | EngineStatus::Unavailable { .. }
    )
}

pub fn settle(s: &mut AppState, tx: &mut Tx) -> bool {
    if let Some(url) = s.update.open.take() {
        let _ = tx.open_url(&url);
    }
    if s.update.asked || s.shell.scripted() || !engine_settled(s) {
        return false;
    }
    s.update.asked = true;
    if update::kind() == Kind::Never || setting("check_updates").and_then(|v| v.as_bool()) == Some(false) {
        return false;
    }
    std::thread::spawn(|| {
        if let Ok(Some(found)) = update::check() {
            let skipped = setting("skip_update").is_some_and(|v| v.as_str() == Some(found.version.as_str()));
            if !skipped {
                events::post(move |s| offer(s, found));
            }
        }
    });
    false
}

fn offer(s: &mut AppState, found: Found) {
    if matches!(s.update.phase, Phase::Downloading { .. } | Phase::Ready) {
        return;
    }
    s.update.found = Some(found);
    s.update.phase = Phase::Offered;
    s.update.hidden = false;
}

fn downloading(s: &AppState) -> bool {
    matches!(s.update.phase, Phase::Downloading { .. })
}

fn start_install(s: &mut AppState, version: String) {
    if downloading(s) {
        return;
    }
    update::discard_pending();
    let notes =
        release(s, &version).map(|r| r.notes.clone()).or_else(|| s.update.found.as_ref().and_then(|f| f.notes.clone()));
    s.update.found = Some(Found::preview(&version, notes.as_deref()));
    s.update.phase = Phase::Downloading { got: 0, total: None };
    s.update.hidden = false;
    let progress = events::Latest::new(|s: &mut AppState, (got, total): (u64, Option<u64>)| {
        if let Phase::Downloading { .. } = s.update.phase {
            s.update.phase = Phase::Downloading { got, total };
            true
        } else {
            false
        }
    });
    std::thread::spawn(move || {
        let result = update::fetch(&version).and_then(|found| {
            update::download(&found, |got, total| progress.send((got, total)))?;
            Ok(found)
        });
        events::post(move |s| match result {
            Ok(found) => {
                s.update.found = Some(found);
                s.update.phase = Phase::Ready;
            }
            Err(e) => s.update.phase = Phase::Failed(plain(e)),
        });
    });
}

fn retry(s: &mut AppState) {
    if let Some(v) = s.update.found.as_ref().map(|f| f.version.clone()) {
        start_install(s, v);
    }
}

fn restart_now(s: &mut AppState) {
    update::relaunch_after_install();
    s.train.quit_requested = true;
}

fn skip(s: &mut AppState) {
    if let Some(f) = &s.update.found {
        let version = f.version.clone();
        super::onboarding::update_settings(|v| v["skip_update"] = json!(version));
    }
    s.update.found = None;
}

pub fn open_dialog(s: &mut AppState, version: Option<String>) {
    s.update.dialog = true;
    s.update.selected = version;
    if matches!(s.update.list, List::NotAsked | List::Failed(_)) {
        load_list(s);
    }
}

fn close_dialog(s: &mut AppState) {
    s.update.dialog = false;
}

/// Update errors come from the network and the installer; only their own plain sentences reach the screen.
fn plain(e: Failure) -> String {
    match e {
        Failure::Said(sentence) => sentence,
        Failure::Log(e) => super::errors::logged(&t("update.check_connection"), e),
    }
}

fn load_list(s: &mut AppState) {
    if s.shell.scripted() || matches!(s.update.list, List::Loading) {
        return;
    }
    s.update.list = List::Loading;
    std::thread::spawn(|| {
        let result = update::releases();
        events::post(move |s| {
            s.update.list = match result {
                Ok(list) => List::Loaded(list),
                Err(e) => List::Failed(plain(e)),
            }
        });
    });
}

/// Asks for the newest release whatever was skipped.
fn check_now(s: &mut AppState) {
    if s.update.checking || s.shell.scripted() {
        return;
    }
    s.update.checking = true;
    s.update.checked = None;
    if !matches!(s.update.list, List::Loading) {
        load_list(s);
    }
    std::thread::spawn(|| {
        let result = update::check();
        events::post(move |s| {
            s.update.checking = false;
            match result {
                Ok(Some(found)) => {
                    let v = found.version.clone();
                    s.update.checked = Some((Tone::Accent, tf("update.available_check", &[("version", &v)])));
                    s.update.selected = Some(v);
                    offer(s, found);
                }
                Ok(None) => {
                    let newest = tf("update.newest", &[("version", &env!("CARGO_PKG_VERSION"))]);
                    s.update.checked = Some((Tone::Success, newest));
                }
                Err(e) => {
                    let why = plain(e);
                    s.update.checked = Some((Tone::Danger, tf("update.check_failed", &[("why", &why)])));
                }
            }
        });
    });
}

fn releases(s: &AppState) -> &[Release] {
    match &s.update.list {
        List::Loaded(list) => list,
        _ => &[],
    }
}

fn release<'a>(s: &'a AppState, version: &str) -> Option<&'a Release> {
    releases(s).iter().find(|r| r.version == version)
}

fn selected(s: &AppState) -> Option<String> {
    let list = releases(s);
    let installing =
        s.update.found.as_ref().filter(|_| !matches!(s.update.phase, Phase::Offered)).map(|f| f.version.clone());
    s.update
        .selected
        .clone()
        .or(installing)
        .or_else(|| list.iter().find(|r| update::compare(&r.version) == Ordering::Equal).map(|r| r.version.clone()))
        .or_else(|| list.first().map(|r| r.version.clone()))
        .or_else(|| s.update.found.as_ref().map(|f| f.version.clone()))
}

#[derive(Debug, PartialEq)]
enum Block {
    Heading(String),
    /// A bullet: its bold lead ("Romanian") when it has one, and the rest.
    Item(Option<String>, String),
    Para(String),
}

/// A bullet's wrapped lines join it; links keep their text; bold and code marks go.
fn blocks(md: &str) -> Vec<Block> {
    let mut raw: Vec<(u8, String)> = Vec::new(); // kind: 0 heading, 1 item, 2 paragraph
    let mut open = false;
    let mut downloads = false;
    for line in md.lines() {
        let line = line.trim();
        let line = line.strip_prefix('>').map_or(line, str::trim_start);
        if let Some(h) = line.strip_prefix("## ") {
            downloads = h.trim() == "Downloads";
            if downloads || h.trim() == "What's new" {
                open = false;
                continue;
            }
        }
        if downloads || line.starts_with('|') {
            continue;
        }
        if line.is_empty() {
            open = false;
        } else if line.starts_with('#') {
            raw.push((0, line.trim_start_matches('#').trim().to_owned()));
            open = false;
        } else if let Some(rest) = line.strip_prefix("* ").or_else(|| line.strip_prefix("- ")) {
            raw.push((1, rest.trim().to_owned()));
            open = true;
        } else if open && let Some(last) = raw.last_mut() {
            last.1.push(' ');
            last.1.push_str(line);
        } else {
            raw.push((2, line.to_owned()));
            open = true;
        }
    }
    raw.into_iter()
        .map(|(kind, body)| match kind {
            0 => Block::Heading(inline(&body)),
            1 => {
                let lead = body
                    .strip_prefix("**")
                    .and_then(|b| b.split_once("**"))
                    .map(|(lead, rest)| (lead.to_owned(), rest.to_owned()));
                match lead {
                    Some((lead, rest)) => Block::Item(
                        Some(inline(lead.trim_end_matches(':'))),
                        capitalized(inline(rest.trim_start_matches(':').trim())),
                    ),
                    None => Block::Item(None, inline(&body)),
                }
            }
            _ => Block::Para(inline(&body)),
        })
        .collect()
}

fn capitalized(s: String) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_lowercase() => c.to_uppercase().chain(chars).collect(),
        _ => s,
    }
}

/// `[text](url)` keeps its text; `**` and backticks go.
fn inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('[') {
        let after = &rest[i + 1..];
        match after.find("](").and_then(|j| after[j + 2..].find(')').map(|k| (j, j + 2 + k))) {
            Some((j, end)) => {
                out.push_str(&rest[..i]);
                out.push_str(&after[..j]);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[..=i]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("**", "").replace('`', "")
}

fn summary(notes: &str) -> Option<String> {
    blocks(notes).into_iter().find_map(|b| match b {
        Block::Item(Some(lead), rest) => Some(format!("{lead}: {rest}")),
        Block::Item(None, t) | Block::Para(t) => Some(t),
        Block::Heading(_) => None,
    })
}

fn notes_view(p: Palette, notes: &str) -> El {
    let mut c = col().w_full().gap(12.0);
    let list = blocks(notes);
    if list.is_empty() {
        return c.child(text(t("update.no_notes")).font(ty::BODY).color(p.text_faint));
    }
    for b in list {
        c = c.child(match b {
            Block::Heading(h) => text(h).font(ty::TITLE).color(p.text).pt(4.0),
            Block::Para(t) => text(t).font(ty::BODY).color(p.text_dim).wrap(),
            Block::Item(lead, body) => {
                let mut words = col().grow(1.0).min_w(0.0).gap(2.0);
                if let Some(lead) = lead {
                    words = words.child(text(lead).font(ty::LABEL).color(p.text).wrap());
                }
                if !body.is_empty() {
                    words = words.child(text(body).font(ty::BODY).color(p.text_dim).wrap());
                }
                row()
                    .w_full()
                    .gap(10.0)
                    .child(el().pt(7.0).child(el().size(5.0, 5.0).radius(2.5).fill(p.accent.alpha(0.8))))
                    .child(words)
            }
        });
    }
    c
}

pub fn version_button(s: &AppState, p: Palette) -> El {
    /// Eased in and out: the loop interpolates linearly between the stops.
    const BREATHE: Cycle = Cycle {
        period: 3.2,
        phase: 0.0,
        stops: &[
            (0.0, 0.0),
            (0.1, 0.1),
            (0.2, 0.35),
            (0.3, 0.65),
            (0.4, 0.9),
            (0.5, 1.0),
            (0.6, 0.9),
            (0.7, 0.65),
            (0.8, 0.35),
            (0.9, 0.1),
            (1.0, 0.0),
        ],
        still: 0.7,
        fps: 24.0,
    };
    let waiting = s.update.found.as_ref().is_some_and(|f| update::compare(&f.version) == Ordering::Greater);
    let help = match &s.update.found {
        Some(f) if waiting => tf("update.button_help_new", &[("version", &f.version)]),
        _ => t("update.button_help"),
    };
    let pill = row()
        .key("version-button")
        .role("button")
        .label(t("update.updates"))
        .h(28.0)
        .px(12.0)
        .center()
        .radius(14.0)
        .fill(if s.update.dialog { p.glass_hover } else { p.glass })
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(3.0, 10.0, p.shadow_soft);
    let version = text(format!("v{}", env!("CARGO_PKG_VERSION")))
        .font(rune::TextStyle::new(11.5, 600.0).lh(15.0))
        .color(if waiting { p.accent } else { p.text_dim })
        .a11y_hidden();
    // The glowing rim lies over the pill's own, outside the layout: the pill is the same size either way.
    let rim = el()
        .key("version-rim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(14.0)
        .inert()
        .border(1.0, p.accent)
        .cycle(BREATHE);
    super::components::glass_edge(p, pill)
        .hover(p.glass_hover)
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .motion(super::theme::motion::UI)
        .help(help)
        .on_press(|s: &mut AppState| open_dialog(s, None))
        .child(version)
        .children(waiting.then_some(rim))
}

pub fn banner(s: &AppState, p: Palette) -> Option<El> {
    let found = s.update.found.as_ref().filter(|_| !s.update.hidden)?;
    let v = &found.version;
    let auto = kind(s) == Kind::Auto;
    let (title, detail, progress): (String, String, Option<f32>) = match &s.update.phase {
        Phase::Offered => (
            tf("update.available", &[("version", v)]),
            found
                .notes
                .as_deref()
                .and_then(summary)
                .unwrap_or_else(|| tf("update.you_have", &[("version", &env!("CARGO_PKG_VERSION"))])),
            None,
        ),
        Phase::Downloading { got, total } => {
            (tf("update.downloading", &[("version", v)]), size_line(*got, *total), Some(fraction(*got, *total)))
        }
        Phase::Ready => (tf("update.ready", &[("version", v)]), t("update.ready_detail"), None),
        Phase::Failed(e) => (tf("update.download_failed_title", &[("version", v)]), e.clone(), None),
    };
    let version = v.clone();
    let whats_new = Button::new(t("update.whats_new"))
        .ghost()
        .small()
        .key("update-notes")
        .on_press(move |s| open_dialog(s, Some(version.clone())));
    let mut buttons = row().gap(8.0).center_y();
    match &s.update.phase {
        Phase::Offered => {
            buttons = buttons
                .child(Button::new(t("update.skip")).ghost().small().key("update-skip").on_press(skip).build(p))
                .child(
                    Button::new(t("update.later"))
                        .ghost()
                        .small()
                        .key("update-later")
                        .on_press(|s| s.update.hidden = true)
                        .build(p),
                )
                .child(whats_new.build(p));
            let version = v.clone();
            buttons = if auto {
                buttons.child(
                    Button::new(t("update.update"))
                        .primary()
                        .small()
                        .icon(&icons::SPARKLE)
                        .key("update-go")
                        .on_press(move |s| start_install(s, version.clone()))
                        .build(p),
                )
            } else {
                buttons.child(
                    Button::new(t("update.download"))
                        .primary()
                        .small()
                        .icon(&icons::OPEN)
                        .key("update-page")
                        .on_press(move |s| s.update.open = Some(update::release_page(&version)))
                        .build(p),
                )
            };
        }
        Phase::Downloading { .. } => {}
        Phase::Ready => {
            buttons = buttons
                .child(
                    Button::new(t("update.later"))
                        .ghost()
                        .small()
                        .key("update-later")
                        .on_press(|s| s.update.hidden = true)
                        .build(p),
                )
                .child(
                    Button::new(t("update.restart_now"))
                        .primary()
                        .small()
                        .icon(&icons::REFRESH)
                        .key("update-restart")
                        .on_press(restart_now)
                        .build(p),
                );
        }
        Phase::Failed(_) => {
            let version = v.clone();
            buttons = buttons
                .child(
                    Button::new(t("update.download_page"))
                        .ghost()
                        .small()
                        .key("update-page")
                        .on_press(move |s| s.update.open = Some(update::release_page(&version)))
                        .build(p),
                )
                .child(
                    Button::new(t("update.try_again"))
                        .primary()
                        .small()
                        .icon(&icons::REFRESH)
                        .key("update-retry")
                        .on_press(retry)
                        .build(p),
                );
        }
    }
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(ty::LABEL).color(p.text))
        .child(text(detail).font(ty::CAPTION).color(p.text_dim).wrap().max_lines(2));
    if let Some(v) = progress {
        info = info.child(el().w_full().pt(4.0).child(progress_bar(p, Some(v))));
    }
    let row_ = row()
        .key("update-banner")
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .child(icon_el(&icons::SPARKLE, 16.0, p.accent))
        .child(info)
        .child(buttons);
    Some(el().w_full().px(16.0).child(super::components::glass_card(p).w_full().child(row_)))
}

fn mb(b: u64) -> f64 {
    b as f64 / 1_048_576.0
}

fn size_line(got: u64, total: Option<u64>) -> String {
    let got = format!("{:.1}", mb(got));
    match total {
        Some(total) => tf("update.size_of", &[("got", &got), ("total", &format!("{:.0}", mb(total)))]),
        None => tf("update.size", &[("got", &got)]),
    }
}

fn fraction(got: u64, total: Option<u64>) -> f32 {
    total.map_or(0.0, |t| got as f32 / t.max(1) as f32)
}

pub fn overlay(s: &AppState, p: &Palette) -> Option<El> {
    if !s.update.dialog {
        return None;
    }
    let p = *p;
    let current = env!("CARGO_PKG_VERSION");
    let kind = kind(s);
    let subtitle = match kind {
        Kind::Auto => tf("update.subtitle_auto", &[("version", &current), ("oldest", &update::OLDEST)]),
        Kind::Manual => tf("update.subtitle_manual", &[("version", &current)]),
        Kind::Never => tf("update.subtitle_dev", &[("version", &current)]),
    };
    let check = Button::new(if s.update.checking { t("update.checking") } else { t("update.check") })
        .ghost()
        .small()
        .icon(&icons::REFRESH)
        .key("updates-check")
        .disabled(s.update.checking)
        .on_press(check_now)
        .build(p);
    let head = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(t("update.updates")).font(ty::TITLE).color(p.text))
                .child(text(subtitle).font(ty::CAPTION).color(p.text_dim).wrap()),
        )
        .child(check)
        .child(icon_button(p, "updates-close", &icons::CLOSE, &t("update.close"), close_dialog));
    let mut card = col()
        .key("updates-dialog")
        .w(860.0)
        .h(560.0)
        .padding(22.0)
        .gap(14.0)
        .radius(radius::PANEL)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 1.0))
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .on_press(|_: &mut AppState| {})
        .child(head);
    if let Some((tone, msg)) = &s.update.checked {
        card = card.child(kit::notice(&p, *tone, msg));
    }
    let chosen = selected(s);
    card = card.child(
        row()
            .key("updates-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(14.0)
            .child(version_list(s, p, chosen.as_deref()))
            .child(details(s, p, chosen.as_deref(), kind)),
    );
    let scrim = el().key("updates-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(close_dialog);
    Some(
        el().key("updates-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(Color::BLACK.alpha(0.55))
            .child(scrim)
            .child(card),
    )
}

fn version_list(s: &AppState, p: Palette, chosen: Option<&str>) -> El {
    let mut list = col().w_full().gap(4.0);
    match &s.update.list {
        List::NotAsked | List::Loading => {
            list = list.child(text(t("update.loading_versions")).font(ty::CAPTION).color(p.text_faint).px(10.0).py(8.0))
        }
        List::Failed(e) => {
            list = list
                .child(
                    text(tf("update.list_failed", &[("why", e)]))
                        .font(ty::CAPTION)
                        .color(p.text_dim)
                        .wrap()
                        .px(10.0)
                        .py(6.0),
                )
                .child(
                    el().px(10.0).child(
                        Button::new(t("update.try_again"))
                            .ghost()
                            .small()
                            .key("updates-reload")
                            .on_press(load_list)
                            .build(p),
                    ),
                );
        }
        List::Loaded(all) if all.is_empty() => {
            list = list.child(text(t("update.no_versions")).font(ty::CAPTION).color(p.text_faint).px(10.0).py(8.0))
        }
        List::Loaded(all) => {
            for r in all {
                let on = chosen == Some(r.version.as_str());
                let version = r.version.clone();
                let tag = match update::compare(&r.version) {
                    Ordering::Equal => Some(badge(p, &t("update.installed"), Tone::Success)),
                    Ordering::Greater => Some(badge(p, &t("update.new"), Tone::Accent)),
                    Ordering::Less => None,
                };
                list = list.child(
                    row()
                        .key(format!("updates-v{}", r.version))
                        .role("tab")
                        .label(format!("Mimvox {}", r.version))
                        .checked(on)
                        .w_full()
                        .h(46.0)
                        .px(12.0)
                        .gap(8.0)
                        .center_y()
                        .radius(radius::CARD)
                        .fill(if on { p.accent.alpha(0.14) } else { Color::TRANSPARENT })
                        .hover(p.glass_hover)
                        .focusable(true)
                        .on_press(move |s: &mut AppState| s.update.selected = Some(version.clone()))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(1.0)
                                .child(text(r.version.clone()).font(ty::LABEL).color(p.text))
                                .children(
                                    (!r.date.is_empty())
                                        .then(|| text(r.date.clone()).font(ty::CAPTION).color(p.text_faint)),
                                ),
                        )
                        .children(tag),
                );
            }
        }
    }
    col()
        .key("updates-list")
        .w(200.0)
        .h_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(12.0)
        .child(list)
}

fn details(s: &AppState, p: Palette, chosen: Option<&str>, kind: Kind) -> El {
    let pane = super::components::well(p).key("updates-details").grow(1.0).min_w(0.0).h_full().padding(18.0).gap(12.0);
    let Some(v) = chosen else {
        return pane.child(text(t("update.choose_version")).font(ty::BODY).color(p.text_faint));
    };
    let r = release(s, v);
    let notes = r
        .map(|r| r.notes.clone())
        .or_else(|| s.update.found.as_ref().filter(|f| f.version == v).and_then(|f| f.notes.clone()));
    let date = r.map(|r| r.date.clone()).filter(|d| !d.is_empty());
    let head = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(text(format!("Mimvox {v}")).font(ty::TITLE).color(p.text))
        .children(date.map(|d| text(d).font(ty::CAPTION).color(p.text_faint)))
        .child(el().grow(1.0))
        .child(
            Button::new(t("update.release_page"))
                .ghost()
                .small()
                .icon(&icons::OPEN)
                .key("updates-page")
                .on_press({
                    let v = v.to_owned();
                    move |s| s.update.open = Some(update::release_page(&v))
                })
                .build(p),
        );
    // Keyed by version: another version's notes start at the top, not where the last ones were scrolled to.
    let body = col()
        .key(format!("updates-notes-{v}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(14.0)
        .child(match notes {
            Some(n) => notes_view(p, &n),
            None => text(t("update.loading_notes")).font(ty::BODY).color(p.text_faint),
        });
    pane.child(head).child(body).child(action(s, p, v, kind))
}

fn action(s: &AppState, p: Palette, v: &str, kind: Kind) -> El {
    // Another version's foot is another element: its rows never glide in from where the last one's were.
    let foot = col().key(format!("updates-action-{v}")).w_full().gap(10.0);
    let order = update::compare(v);
    if order == Ordering::Equal {
        return foot.child(
            row()
                .gap(8.0)
                .center_y()
                .child(icon_el(&icons::CHECK, 14.0, p.ok))
                .child(text(t("update.this_version")).font(ty::BODY).color(p.text_dim)),
        );
    }
    let this = s.update.found.as_ref().is_some_and(|f| f.version == v);
    match (&s.update.phase, this) {
        (Phase::Downloading { got, total }, true) => {
            return foot
                .child(
                    text(tf("update.downloading_size", &[("version", &v), ("size", &size_line(*got, *total))]))
                        .font(ty::BODY)
                        .color(p.text_dim),
                )
                .child(progress_bar(p, Some(fraction(*got, *total))));
        }
        (Phase::Ready, true) => {
            return foot.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(
                        text(tf("update.downloaded", &[("version", &v)]))
                            .font(ty::BODY)
                            .color(p.text_dim)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(
                        Button::new(t("update.restart_now"))
                            .primary()
                            .small()
                            .icon(&icons::REFRESH)
                            .key("updates-restart")
                            .on_press(restart_now)
                            .build(p),
                    ),
            );
        }
        (Phase::Failed(e), true) => {
            return foot
                .child(kit::notice(&p, Tone::Danger, &tf("update.download_failed", &[("version", &v), ("why", e)])))
                .child(
                    row().w_full().justify_end().child(
                        Button::new(t("update.try_again"))
                            .primary()
                            .small()
                            .icon(&icons::REFRESH)
                            .key("updates-retry")
                            .on_press(retry)
                            .build(p),
                    ),
                );
        }
        _ => {}
    }
    let older = order == Ordering::Less;
    let mut foot = foot;
    if older && kind != Kind::Never {
        foot = foot.child(kit::notice(&p, Tone::Warning, &t("update.older_warning")));
    }
    let version = v.to_owned();
    // Without an installer to run, the header's Release page is the way to a version: no second button for it.
    let button = match kind {
        Kind::Auto => Some({
            let label = if older {
                tf("update.install", &[("version", &v)])
            } else {
                tf("update.update_to", &[("version", &v)])
            };
            let b = Button::new(label)
                .small()
                .icon(&icons::SPARKLE)
                .key("updates-install")
                .disabled(downloading(s))
                .on_press(move |s| start_install(s, version.clone()));
            if older { b.secondary() } else { b.primary() }
        }),
        Kind::Manual | Kind::Never => None,
    };
    let note = if downloading(s) {
        t("update.another_downloading")
    } else {
        match kind {
            Kind::Auto => t("update.note_auto"),
            Kind::Manual => t("update.note_manual"),
            Kind::Never => t("update.note_dev"),
        }
    };
    foot.child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(text(note).font(ty::CAPTION).color(p.text_faint).wrap().grow(1.0).min_w(0.0))
            .children(button.map(|b| b.build(p))),
    )
}

const NOTES_030: &str = "\n* **Romanian:** Speak, Book and Redub now offer Romanian. Record has Romanian reading texts too (Quick,\n  Standard and Pro), so a voice can be recorded and trained in Romanian from start to finish.\n* **A voice from recordings you already have:** Record's start page now begins with a card for audio or video\n  files of one person: no reading and no preset.\n* **Player:** no Stop button any more (pause, the knob and Close cover it).\n";
const NOTES_020: &str = "\n* **Installers for every platform:** Windows x64 (setup .exe), Linux x64 (AppImage and .deb) and macOS on Apple\n  Silicon (.dmg), built by GitHub Actions for every release.\n* **Updates from inside the app:** a new version shows a banner under the header.\n* **Install only what you need:** the welcome screen lists the parts of the runtime with their sizes.\n";

const NOTES_094: &str = "\n* **A model that does not fit says so instead of crashing,** and it is stopped before the computer\n  freezes; the app keeps running.\n* **The app is ready in seconds on a small graphics card.**\n* **Resuming a training works on non-English Windows.**\n";
const NOTES_093: &str = "\n* **Setup finishes even when an optional part does not install:** the app says which one and\n  why in plain words, with Retry.\n* **Plain messages everywhere:** no more technical errors on screen.\n* **Character voices install again,** and speech works on 4 GB graphics cards.\n";
const NOTES_092: &str = "\n* **OmniVoice loads again on new installs:** a new transformers release had broken it; run setup\n  once more when the app asks.\n* **Every package setup installs has a fixed version,** so a new library release cannot break an install.\n";
const NOTES_091: &str = "\n* **Subtitles as files:** Save subtitles… in Redub and Export as… save the timed text as SRT, WebVTT\n  or SBV, to upload to YouTube or open in a player.\n* **MCP:** books read in character voices, and a tool that finds who speaks each line.\n";
const NOTES_090: &str = "\n* **Books in three voices:** the narrator, the men and the women each read in their own voice; a local model\n  finds who says each line, and each role's voice is yours or generated in one click.\n* **Every book has its own draft** in Book, with the chapters read marked and more read into the same book.\n* **HolosTTS is picked in the Model menu** for Ukrainian, and reading texts come in all 67 languages.\n";
const NOTES_080: &str = "\n* **Videos with subtitles:** Redub's new mode puts any audio or video on screen with its words, over\n  photos if you like; Export as makes a video of any result.\n* **The player shows video,** and Redub keeps each mode's work after a restart.\n* **Design takes at one loudness,** number ranges read as ranges, and MCP tools for most of the app.\n";
const NOTES_070: &str = "\n* **Design, a new tab:** makes a voice with no recording, from a few choices or your own words; keep the\n  take you like as a voice for Speak and Redub.\n* **Text language** is told by fastText in 176 languages: Design warns when the text is in another one.\n* **API and MCP:** programs and AI assistants can make, keep and delete Design takes.\n";
const NOTES_063: &str = "\n* **AMD GPUs on Linux** read new text about eight times faster.\n* **Voices made from files** are in the language spoken or sung in them.\n* **Redub's transcript** scrolls while a line is being edited (Wayland).\n";
const NOTES_062: &str = "\n* **One running copy on Linux and macOS:** starting Mimvox again brings its window forward.\n* **Linux:** files can be dropped on the window on Wayland.\n* **Redub** speaks with the model picked, and **setup's progress** counts what it really downloads.\n";
const NOTES_061: &str = "\n* **Choose the voice-cloning models:** OmniVoice is optional like VoxCPM2 and Chatterbox; at least one is\n  installed. With a model picked, Speak lists only its languages.\n* **4 GB GPUs:** a model that does not fit runs on the processor instead of failing.\n* **Linux:** no second title bar on GNOME, rounded corners, and the AppImage adds itself to the app list.\n";
const NOTES_060: &str = "\n* **More voice-cloning models:** VoxCPM2 and Chatterbox, optional parts you choose per text in Speak and\n  Book.\n* **A newer speech engine** on Python 3.14 and PyTorch 2.11.\n* **Moving the data folder on Windows** no longer breaks the speech engine.\n";
const NOTES_050: &str = "\n* **Local API and MCP:** Settings > API serves an OpenAI-compatible speech endpoint and every engine method,\n  with docs at /docs; mimvox-mcp lets Claude and other AI assistants use your voices.\n* **One status button** opens Settings: Modules, Data folder and API.\n* **Import an RVC model,** undo and redo in Speak, a steady player, and CPU speech that checks memory first.\n";
const NOTES_043: &str = "\n* **Updates download on a slow connection:** they were cut off after 30 seconds.\n* **Settings survive a crash** while they are saved.\n* **Setup and engine fixes:** moving a partial runtime, the portable ffmpeg, very long input.\n";
const NOTES_042: &str = "\n* **Modules:** the status pill opens every optional part: install it, turn it off or on, or remove it.\n* **Ukrainian with exact stress keeps the voice,** and books stay at full speed.\n* **Speak keeps your text** after a restart, with a button to clear it.\n";
const NOTES_041: &str = "\n* **macOS: the microphone works.** macOS now asks for microphone access, so recordings are no longer\n  silent.\n* **Book languages:** Russian, Belarusian and Bulgarian books are no longer taken for Ukrainian ones.\n";
const NOTES_040: &str = "\n* **Change a book's voice:** read every chapter again with another voice, or only the rest; any finished\n  chapter can be read again.\n* **Exact Ukrainian stress:** a new optional part reads every Ukrainian word with dictionary stress.\n* **Faster speech,** Roman numerals read as words, and a book that keeps going when memory runs short.\n";
const NOTES_031: &str = "\n* **Updates window:** the version next to the app's name in the header opens it. It lists every version from\n  0.2.0 on with its notes. **Check for updates** asks for the newest version at any time.\n* **The update check runs on the welcome screen too.**\n";

fn demo(s: &mut AppState, newer: bool) {
    super::speak::scene_idle(s);
    let current = env!("CARGO_PKG_VERSION");
    let mut list = Vec::new();
    if newer {
        list.push(Release { version: "0.9.5".into(), date: "2026-12-08".into(), notes: "\n* **Updates window:** every version with its notes; install any of them, older ones too.\n* **Check for updates** whenever you like, from the version in the header.\n".into() });
    }
    list.push(Release { version: current.into(), date: "2026-12-06".into(), notes: NOTES_094.into() });
    for (version, date, notes) in [
        ("0.9.3", "2026-12-05", NOTES_093),
        ("0.9.2", "2026-12-05", NOTES_092),
        ("0.9.1", "2026-12-01", NOTES_091),
        ("0.9.0", "2026-12-01", NOTES_090),
        ("0.8.0", "2026-11-29", NOTES_080),
        ("0.7.0", "2026-11-29", NOTES_070),
        ("0.6.3", "2026-11-28", NOTES_063),
        ("0.6.2", "2026-11-27", NOTES_062),
        ("0.6.1", "2026-11-27", NOTES_061),
        ("0.6.0", "2026-11-26", NOTES_060),
        ("0.5.0", "2026-11-20", NOTES_050),
        ("0.4.3", "2026-11-18", NOTES_043),
        ("0.4.2", "2026-11-16", NOTES_042),
        ("0.4.1", "2026-11-15", NOTES_041),
        ("0.4.0", "2026-11-15", NOTES_040),
        ("0.3.1", "2026-11-14", NOTES_031),
        ("0.3.0", "2026-11-14", NOTES_030),
        ("0.2.0", "2026-11-13", NOTES_020),
    ] {
        if version != current {
            list.push(Release { version: version.into(), date: date.into(), notes: notes.into() });
        }
    }
    s.update.list = List::Loaded(list);
    s.update.dialog = true;
    s.update.kind = Some(Kind::Auto);
}

pub fn scene_docs(s: &mut AppState) {
    demo(s, false);
    s.update.selected = Some("0.3.1".into());
}

pub fn scene_newer(s: &mut AppState) {
    demo(s, true);
    s.update.found = Some(Found::preview("0.9.5", Some("\n* **Updates window:** every version with its notes.\n")));
    s.update.selected = Some("0.9.5".into());
    s.update.checked = Some((Tone::Accent, tf("update.available_check", &[("version", &"0.9.5")])));
}

pub fn scene_dev(s: &mut AppState) {
    scene_older(s);
    s.update.kind = Some(Kind::Never);
}

pub fn scene_older(s: &mut AppState) {
    demo(s, true);
    s.update.selected = Some("0.2.0".into());
}

pub fn scene_downloading(s: &mut AppState) {
    demo(s, true);
    s.update.found = Some(Found::preview("0.9.5", None));
    s.update.phase = Phase::Downloading { got: 96_468_992, total: Some(214_958_080) };
}

pub fn scene_waiting(s: &mut AppState) {
    super::speak::scene_idle(s);
    s.update.kind = Some(Kind::Auto);
    s.update.found = Some(Found::preview("0.9.5", Some("\n* **Updates window:** every version with its notes.\n")));
}

pub fn scene_loading(s: &mut AppState) {
    demo(s, true);
    s.update.list = List::Loading;
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("updates_newer", scene_newer),
        ("updates_older", scene_older),
        ("updates_dev", scene_dev),
        ("updates_downloading", scene_downloading),
        ("updates_loading", scene_loading),
        ("updates_waiting", scene_waiting),
        ("updates_docs", scene_docs),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_page_download_table_and_warning_markers_stay_out() {
        let md = "> **Do not install this version.** Install the latest.\n\n## Downloads\n\n| Windows | Linux |\n| :---: | :---: |\n| [setup.exe](https://x.y) | [.deb](https://x.y) |\n\n## What's new\n\n* **Fix:** it works.\n";
        assert_eq!(
            blocks(md),
            vec![
                Block::Para("Do not install this version. Install the latest.".into()),
                Block::Item(Some("Fix".into()), "It works.".into()),
            ]
        );
    }

    #[test]
    fn notes_become_headings_bullets_and_paragraphs() {
        let md = "## Added\n\n* **Romanian:** Speak and Book now offer it.\n  More [here](https://x.y) and `code`.\n* plain item\n\nA closing line\nthat wraps.\n";
        assert_eq!(
            blocks(md),
            vec![
                Block::Heading("Added".into()),
                Block::Item(Some("Romanian".into()), "Speak and Book now offer it. More here and code.".into()),
                Block::Item(None, "plain item".into()),
                Block::Para("A closing line that wraps.".into()),
            ]
        );
    }

    #[test]
    fn summary_is_the_first_bullet() {
        assert_eq!(summary(NOTES_030).as_deref().map(|s| s.starts_with("Romanian: Speak, Book and Redub")), Some(true));
        assert_eq!(inline("a [b](c) [d e"), "a b [d e");
    }
}
