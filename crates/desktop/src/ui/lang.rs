use rune::{Align, Color, El, ScrollSpec, Side, TextEdit, col, el, row, text};

use crate::engine::protocol::SpeechLanguage;
use crate::state::AppState;
use crate::ui::components::{dropdown_chip, glass_edge, icon_el, icons};
use crate::ui::theme::{Palette, motion, radius, ty};
use crate::ui::voices::kit;

/// The engine's list (OmniVoice languages with ~100 h of training data or more): code, English, native, common.
const BUILTIN: &[(&str, &str, &str, bool)] = &[
    ("en", "English", "English", true),
    ("uk", "Ukrainian", "Українська", true),
    ("de", "German", "Deutsch", true),
    ("fr", "French", "Français", true),
    ("es", "Spanish", "Español", true),
    ("pl", "Polish", "Polski", true),
    ("ro", "Romanian", "Română", true),
    ("it", "Italian", "Italiano", true),
    ("pt", "Portuguese", "Português", true),
    ("cs", "Czech", "Čeština", true),
    ("ru", "Russian", "Русский", true),
    ("ar", "Arabic", "العربية", false),
    ("as", "Assamese", "অসমীয়া", false),
    ("ba", "Bashkir", "Башҡортса", false),
    ("eu", "Basque", "Euskara", false),
    ("be", "Belarusian", "Беларуская", false),
    ("bn", "Bengali", "বাংলা", false),
    ("bs", "Bosnian", "Bosanski", false),
    ("bg", "Bulgarian", "Български", false),
    ("yue", "Cantonese", "粵語", false),
    ("ca", "Catalan", "Català", false),
    ("zh", "Chinese", "中文", false),
    ("hr", "Croatian", "Hrvatski", false),
    ("da", "Danish", "Dansk", false),
    ("nl", "Dutch", "Nederlands", false),
    ("et", "Estonian", "Eesti", false),
    ("fi", "Finnish", "Suomi", false),
    ("gl", "Galician", "Galego", false),
    ("ka", "Georgian", "ქართული", false),
    ("el", "Greek", "Ελληνικά", false),
    ("hi", "Hindi", "हिन्दी", false),
    ("hu", "Hungarian", "Magyar", false),
    ("is", "Icelandic", "Íslenska", false),
    ("id", "Indonesian", "Bahasa Indonesia", false),
    ("ja", "Japanese", "日本語", false),
    ("kn", "Kannada", "ಕನ್ನಡ", false),
    ("kk", "Kazakh", "Қазақ тілі", false),
    ("ko", "Korean", "한국어", false),
    ("lv", "Latvian", "Latviešu", false),
    ("lt", "Lithuanian", "Lietuvių", false),
    ("ml", "Malayalam", "മലയാളം", false),
    ("mt", "Maltese", "Malti", false),
    ("mr", "Marathi", "मराठी", false),
    ("mn", "Mongolian", "Монгол", false),
    ("ne", "Nepali", "नेपाली", false),
    ("no", "Norwegian", "Norsk", false),
    ("fa", "Persian", "فارسی", false),
    ("pa", "Punjabi", "ਪੰਜਾਬੀ", false),
    ("sr", "Serbian", "Српски", false),
    ("sk", "Slovak", "Slovenčina", false),
    ("sl", "Slovenian", "Slovenščina", false),
    ("sw", "Swahili", "Kiswahili", false),
    ("sv", "Swedish", "Svenska", false),
    ("ta", "Tamil", "தமிழ்", false),
    ("te", "Telugu", "తెలుగు", false),
    ("th", "Thai", "ไทย", false),
    ("tr", "Turkish", "Türkçe", false),
    ("ur", "Urdu", "اردو", false),
    ("uz", "Uzbek", "Oʻzbek", false),
    ("vi", "Vietnamese", "Tiếng Việt", false),
    ("cy", "Welsh", "Cymraeg", false),
];

/// Languages Whisper may report that the speech model does not speak.
const EXTRA_NAMES: &[(&str, &str)] = &[
    ("he", "Hebrew"),
    ("ro", "Romanian"),
    ("ms", "Malay"),
    ("mk", "Macedonian"),
    ("hy", "Armenian"),
    ("az", "Azerbaijani"),
    ("sq", "Albanian"),
    ("af", "Afrikaans"),
    ("tl", "Tagalog"),
];

pub fn base(code: &str) -> String {
    code.trim().split(['-', '_']).next().unwrap_or("").to_ascii_lowercase()
}

fn builtin() -> Vec<SpeechLanguage> {
    BUILTIN
        .iter()
        .map(|(c, n, nat, common)| SpeechLanguage {
            code: (*c).into(),
            name: (*n).into(),
            native: (*nat).into(),
            common: *common,
        })
        .collect()
}

pub fn all(s: &AppState) -> Vec<SpeechLanguage> {
    if s.shell.languages.is_empty() { builtin() } else { s.shell.languages.clone() }
}

pub fn is_spoken(s: &AppState, code: &str) -> bool {
    let b = base(code);
    if s.shell.languages.is_empty() {
        BUILTIN.iter().any(|(c, ..)| *c == b)
    } else {
        s.shell.languages.iter().any(|l| l.code == b)
    }
}

/// An unknown code comes back upper-case.
pub fn name(code: &str) -> String {
    let b = base(code);
    if b.is_empty() {
        return String::new();
    }
    if let Some((_, n, ..)) = BUILTIN.iter().find(|(c, ..)| *c == b) {
        return (*n).to_owned();
    }
    EXTRA_NAMES.iter().find(|(c, _)| *c == b).map_or_else(|| b.to_uppercase(), |(_, n)| (*n).to_owned())
}

pub fn label(code: &str) -> String {
    let b = base(code);
    match BUILTIN.iter().find(|(c, ..)| *c == b) {
        Some((_, _, nat, _)) if drawable(nat) => (*nat).to_owned(),
        Some((_, n, ..)) => (*n).to_owned(),
        None => name(code),
    }
}

/// Noto Sans covers only Latin, Greek, Cyrillic and Vietnamese.
fn drawable(t: &str) -> bool {
    t.chars().all(|c| (c as u32) < 0x0530 || (0x1E00..=0x1EFF).contains(&(c as u32)))
}

fn display(l: &SpeechLanguage) -> String {
    if !l.native.is_empty() && drawable(&l.native) { l.native.clone() } else { l.name.clone() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Speak,
    RedubFrom,
    RedubTo,
    Reference,
    MediaRef,
    Import,
    Design,
    Record,
    RecordText,
}

#[derive(Default)]
pub struct PickerState {
    pub open: Option<(Target, String)>,
    pub search: TextEdit,
}

fn open(s: &mut AppState, target: Target, anchor: &str) {
    if s.langpick.open.as_ref().is_some_and(|(t, _)| *t == target) {
        s.langpick.open = None;
        return;
    }
    let mut search = TextEdit::new("");
    search.focused = true;
    s.langpick = PickerState { open: Some((target, anchor.to_owned())), search };
}

fn close(s: &mut AppState) {
    s.langpick.open = None;
}

fn pick(s: &mut AppState, target: Target, code: &str) {
    close(s);
    match target {
        Target::Speak => super::speak::set_language(s, code),
        Target::RedubFrom => super::redub::set_from(s, code),
        Target::RedubTo => super::redub::set_to(s, code),
        Target::Reference => super::refclip::start_language(s, code),
        Target::MediaRef => super::refmedia::set_language(s, code),
        Target::Import => super::voiceimport::set_language(s, code),
        Target::Design => super::design::set_language(s, code),
        Target::Record => super::record::set_language(s, code),
        Target::RecordText => super::record::set_text_language(s, code),
    }
}

fn current(s: &AppState, target: Target) -> String {
    match target {
        Target::Speak => super::speak::style_language(s),
        Target::RedubFrom => s.redub.from.clone(),
        Target::RedubTo => s.redub.to.clone(),
        Target::Reference => String::new(),
        Target::MediaRef => super::refmedia::language(s),
        Target::Import => super::voiceimport::language(s),
        Target::Design => super::design::language(s),
        Target::Record => s.record.lang().to_owned(),
        Target::RecordText => s.record.own_language.clone().unwrap_or_else(|| "auto".into()),
    }
}

/// The languages with reading texts that an installed speech model speaks (all of them when none does).
pub fn record_options(s: &AppState) -> Vec<SpeechLanguage> {
    let common = all(s);
    let with_texts: Vec<SpeechLanguage> = s
        .record
        .languages
        .iter()
        .map(|l| SpeechLanguage {
            code: l.code.clone(),
            name: if l.name.is_empty() { name(&l.code) } else { l.name.clone() },
            native: l.native.clone(),
            common: common.iter().any(|c| c.code == l.code && c.common),
        })
        .collect();
    let spoken: Vec<SpeechLanguage> = with_texts.iter().filter(|l| is_spoken(s, &l.code)).cloned().collect();
    match (with_texts.is_empty(), spoken.is_empty()) {
        (true, _) => common,
        (false, true) => with_texts,
        (false, false) => spoken,
    }
}

fn options(s: &AppState, target: Target) -> Vec<SpeechLanguage> {
    let mut list = all(s);
    match target {
        Target::RedubFrom => list.insert(
            0,
            SpeechLanguage {
                code: "auto".into(),
                name: "Auto-detect".into(),
                native: "Auto-detect".into(),
                common: true,
            },
        ),
        Target::Record => list = record_options(s),
        Target::RecordText => {
            list = record_options(s);
            list.insert(
                0,
                SpeechLanguage { code: "auto".into(), name: "Detect".into(), native: "Detect".into(), common: true },
            );
        }
        Target::Speak => {
            if let Some(langs) = super::speak::model_languages(s) {
                list.retain(|l| langs.contains(&l.code));
            }
        }
        Target::Design => {
            if let Some(langs) = super::design::languages(s) {
                list.retain(|l| langs.contains(&l.code));
            }
        }
        Target::Reference => {
            // The voice's own language already has `reference.wav`.
            let own = super::shell::active_voice(s).map(|v| v.lang().to_owned()).unwrap_or_default();
            list.retain(|l| l.code != own);
        }
        _ => {}
    }
    list
}

pub fn chip(p: &Palette, key: &str, label: &str, target: Target, enabled: bool) -> El {
    let k = key.to_owned();
    dropdown_chip(*p, key, &GLOBE, label, format!("Language: {label}"), enabled, move |s: &mut AppState| {
        open(s, target, &k)
    })
}

fn matches(l: &SpeechLanguage, q: &str) -> bool {
    q.is_empty() || l.code == q || l.name.to_lowercase().contains(q) || l.native.to_lowercase().contains(q)
}

fn row_el(p: &Palette, target: Target, l: &SpeechLanguage, on: bool) -> El {
    let code = l.code.clone();
    let main = display(l);
    let sub = if main == l.name || l.code == "auto" { String::new() } else { l.name.clone() };
    row()
        .key(format!("lang-{}", l.code))
        .role("button")
        .label(l.name.clone())
        .checked(on)
        .w_full()
        .h(32.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(16.0)
        .fill(if on { p.accent.alpha(0.16) } else { Color::TRANSPARENT })
        .hover(p.glass_hover)
        .focusable(true)
        .motion(motion::UI)
        .on_press(move |s: &mut AppState| pick(s, target, &code))
        .child(text(main).font(ty::LABEL).color(p.text).truncate().a11y_hidden())
        .child(text(sub).font(ty::CAPTION).color(p.text_faint).grow(1.0).min_w(0.0).truncate().a11y_hidden())
        .child(el().w(16.0).children(on.then(|| icon_el(&icons::CHECK, 14.0, p.accent))))
}

pub fn overlay(s: &AppState, p: &Palette) -> Option<El> {
    let (target, anchor) = s.langpick.open.clone()?;
    let scrim = el().key("lang-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(close);
    let q = s.langpick.search.text.trim().to_lowercase();
    let cur = current(s, target);
    let opts = options(s, target);
    // Room for a focused row's ring, which the scrolling list would clip.
    let mut list = col().w_full().gap(1.0).padding(3.0);
    if q.is_empty() {
        list = list.child(text("Common").font(ty::OVERLINE).color(p.text_faint).px(12.0).pt(4.0).pb(2.0));
        for l in opts.iter().filter(|l| l.common) {
            list = list.child(row_el(p, target, l, l.code == cur));
        }
        list = list.child(text("All languages").font(ty::OVERLINE).color(p.text_faint).px(12.0).pt(10.0).pb(2.0));
        for l in opts.iter().filter(|l| !l.common) {
            list = list.child(row_el(p, target, l, l.code == cur));
        }
    } else {
        let found: Vec<&SpeechLanguage> = opts.iter().filter(|l| matches(l, &q)).collect();
        if found.is_empty() {
            list = list.child(text("No language matches.").font(ty::CAPTION).color(p.text_faint).px(12.0).py(8.0));
        }
        for l in found {
            list = list.child(row_el(p, target, l, l.code == cur));
        }
    }
    let title = match target {
        Target::Speak => "Speak in",
        Target::RedubFrom => "Spoken language",
        Target::RedubTo => "Translate to",
        Target::Reference => "Add a reference for",
        Target::MediaRef => "Media reference for",
        Target::Import | Target::Design => "Voice language",
        Target::Record => "Reading language",
        Target::RecordText => "Language of the text",
    };
    let search = kit::submit_field(
        p,
        &s.langpick.search,
        "Search languages",
        |s: &mut AppState| &mut s.langpick.search,
        move |s: &mut AppState| {
            let q = s.langpick.search.text.trim().to_lowercase();
            if let Some(l) = options(s, target).into_iter().find(|l| matches(l, &q)) {
                pick(s, target, &l.code);
            }
        },
    );
    let align = if matches!(target, Target::Record | Target::RecordText) { Align::Start } else { Align::End };
    let panel = col()
        .key("lang-menu")
        .w(330.0)
        .padding(10.0)
        .gap(8.0)
        .radius(radius::PANEL + 4.0)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.97))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .backdrop_blur(28.0)
        .min_h(0.0)
        .anchored_fit(anchor, Side::Bottom, align, 8.0)
        .transition(rune::Transition::scale(0.98))
        .child(text(title).font(ty::TITLE).color(p.text).px(4.0))
        .child(row().w_full().child(search))
        .child(
            col()
                .key("lang-list")
                .w_full()
                .h(330.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(12.0)
                .child(list),
        );
    Some(
        el().key("lang-menu-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(scrim)
            .child(glass_edge(*p, panel)),
    )
}

pub static GLOBE: rune::Icon = rune::Icon {
    name: "globe",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<circle cx="8" cy="8" r="6"/><path d="M2 8H14"/><path d="M8 2C9.8 4 9.8 12 8 14C6.2 12 6.2 4 8 2Z"/>"#,
        "</g>"
    ),
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::record::RecLang;

    fn rec(codes: &[&str]) -> Vec<RecLang> {
        codes.iter().map(|c| RecLang { code: (*c).into(), name: name(c), native: String::new() }).collect()
    }

    fn spoken(codes: &[&str]) -> Vec<SpeechLanguage> {
        codes
            .iter()
            .map(|c| SpeechLanguage { code: (*c).into(), name: name(c), native: String::new(), common: *c == "en" })
            .collect()
    }

    fn codes(list: &[SpeechLanguage]) -> Vec<&str> {
        list.iter().map(|l| l.code.as_str()).collect()
    }

    #[test]
    fn record_offers_the_languages_with_texts_that_a_model_speaks() {
        let mut s = AppState::default();
        s.record.languages = rec(&["en", "he", "ja", "km"]);
        s.shell.languages = spoken(&["en", "ja", "uk"]);
        let list = record_options(&s);
        assert_eq!(codes(&list), ["en", "ja"]);
        assert!(list[0].common && !list[1].common);
        s.shell.languages = spoken(&["uk"]);
        assert_eq!(codes(&record_options(&s)), ["en", "he", "ja", "km"]);
    }

    #[test]
    fn the_text_language_can_be_detected() {
        let mut s = AppState::default();
        s.record.languages = rec(&["en", "ja"]);
        s.shell.languages = spoken(&["en", "ja"]);
        assert_eq!(codes(&options(&s, Target::RecordText)), ["auto", "en", "ja"]);
        pick(&mut s, Target::RecordText, "ja");
        assert_eq!(s.record.own_language.as_deref(), Some("ja"));
        assert_eq!(current(&s, Target::RecordText), "ja");
        pick(&mut s, Target::RecordText, "auto");
        assert_eq!((s.record.own_language.as_deref(), current(&s, Target::RecordText).as_str()), (None, "auto"));
    }
}
