//! Speech marks in the Speak text: `[laugh]` makes a sound there, `[whisper]` and `[slow]` act to the end of the
//! sentence. The engine's `marks.py` reads them; a model drops the marks it does not use.

use super::components::{icon_button_if, icons, popover};
use super::speak;
use super::theme::{Palette, motion, radius, ty};
use crate::i18n::{t, tf};
use crate::state::{AppState, Screen};
use rune::{Align, Color, El, Span, col, row, text};

const SOUNDS: [&str; 5] = ["laugh", "sigh", "oh", "ah", "hmm"];
const STYLES: [&str; 5] = ["whisper", "shout", "sad", "happy", "angry"];
const SPEEDS: [&str; 2] = ["slow", "fast"];
const ALL: [&str; 12] =
    ["laugh", "sigh", "oh", "ah", "hmm", "whisper", "shout", "sad", "happy", "angry", "slow", "fast"];

/// Each mark in `text`: its byte range and name.
pub fn find(text: &str) -> Vec<(usize, usize, &'static str)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find('[') {
        let start = at + open;
        let Some(len) = text[start + 1..].find(']') else { break };
        let word = &text[start + 1..start + 1 + len];
        match ALL.iter().find(|m| m.eq_ignore_ascii_case(word)) {
            Some(name) => {
                out.push((start, start + len + 2, *name));
                at = start + len + 2;
            }
            None => at = start + 1,
        }
    }
    out
}

fn label(mark: &str) -> String {
    match mark {
        "laugh" => t("speak.mark_laugh"),
        "sigh" => t("speak.mark_sigh"),
        "oh" => t("speak.mark_oh"),
        "ah" => t("speak.mark_ah"),
        "hmm" => t("speak.mark_hmm"),
        "whisper" => t("speak.mark_whisper"),
        "shout" => t("speak.mark_shout"),
        "sad" => t("speak.mark_sad"),
        "happy" => t("speak.mark_happy"),
        "angry" => t("speak.mark_angry"),
        "slow" => t("speak.mark_slow"),
        "fast" => t("speak.mark_fast"),
        _ => mark.to_owned(),
    }
}

/// The model that reads Speak's text: its name and the marks it uses. HolosTTS is no `speech_models` entry; it uses
/// only the speed marks.
fn reader(s: &AppState) -> Option<(String, Vec<String>)> {
    if speak::exact_ukrainian(s) {
        return Some(("HolosTTS".to_owned(), SPEEDS.map(String::from).to_vec()));
    }
    let lang = speak::style_language(s);
    let id = speak::model(s);
    let m =
        s.shell.speech_models.iter().find(|m| if id == "auto" { m.languages.contains(&lang) } else { m.id == id })?;
    Some((m.name.clone(), m.marks.clone()))
}

fn uses(s: &AppState, mark: &str) -> bool {
    reader(s).is_none_or(|(_, marks)| marks.iter().any(|m| m == mark))
}

/// One line under the text when it has marks the model drops, naming another model that uses them all.
pub fn note(s: &AppState) -> Option<String> {
    let (name, used) = reader(s)?;
    let found = find(&s.speak.text.text);
    let unused: Vec<&str> =
        ALL.into_iter().filter(|m| found.iter().any(|f| f.2 == *m) && !used.iter().any(|u| u == m)).collect();
    if unused.is_empty() {
        return None;
    }
    let marks = unused.iter().map(|m| format!("[{m}]")).collect::<Vec<_>>().join(" ");
    let lang = speak::style_language(s);
    let other = s.shell.speech_models.iter().find(|m| {
        m.name != name && m.languages.contains(&lang) && unused.iter().all(|u| m.marks.iter().any(|x| x == u))
    });
    Some(match other {
        Some(o) => tf("speak.marks_unused_other", &[("model", &name), ("marks", &marks), ("other", &o.name)]),
        None => tf("speak.marks_unused", &[("model", &name), ("marks", &marks)]),
    })
}

/// The marks in the editor in the accent colour; the ones the model drops faint and struck through.
pub fn spans(s: &AppState, p: Palette) -> Vec<Span> {
    find(&s.speak.text.text)
        .into_iter()
        .map(|(a, b, m)| {
            let span = Span::new(a, b);
            if uses(s, m) { span.color(p.accent).bg(p.accent.alpha(0.12), 2.0) } else { span.color(p.text_faint) }
        })
        .collect()
}

/// An icon like Undo and Redo beside it: a label did not fit the head row in longer languages.
pub fn button(p: Palette) -> El {
    icon_button_if(p, "speak-marks", &icons::BRACKETS, &t("speak.marks_help"), true, |s: &mut AppState| {
        s.speak.marks_menu = !s.speak.marks_menu
    })
}

fn insert(s: &mut AppState, mark: &str) {
    s.speak.marks_menu = false;
    let edit = &mut s.speak.text;
    let (at, _) = edit.range();
    let before = edit.text[..at].chars().next_back().is_some_and(|c| !c.is_whitespace());
    edit.insert(&format!("{}[{mark}] ", if before { " " } else { "" }));
    edit.focused = true;
}

pub fn overlay(s: &AppState, p: Palette) -> Option<El> {
    if !s.speak.marks_menu || s.screen != Screen::Speak {
        return None;
    }
    let group = |title: String, caption: String, marks: &[&'static str]| {
        let mut c = col()
            .w_full()
            .gap(2.0)
            .child(text(title).font(ty::LABEL).color(p.text))
            .child(text(caption).font(ty::CAPTION).color(p.text_faint).wrap());
        for &m in marks {
            let on = uses(s, m);
            c = c.child(
                row()
                    .key(format!("speak-mark-{m}"))
                    .role("button")
                    .label(label(m))
                    .w_full()
                    .min_h(32.0)
                    .px(10.0)
                    .gap(10.0)
                    .center_y()
                    .justify_between()
                    .radius(12.0)
                    .fill(Color::TRANSPARENT)
                    .hover(p.glass_hover)
                    .focusable(true)
                    .motion(motion::UI)
                    .opacity(if on { 1.0 } else { 0.5 })
                    .on_press(move |s: &mut AppState| insert(s, m))
                    .child(text(label(m)).font(ty::BODY).color(p.text).a11y_hidden())
                    .child(text(format!("[{m}]")).font(ty::CAPTION).color(p.accent).a11y_hidden()),
            );
        }
        c
    };
    let content = col()
        .w_full()
        .gap(12.0)
        .child(text(t("speak.marks")).font(ty::TITLE).color(p.text))
        .child(group(t("speak.marks_sounds"), t("speak.marks_sounds_help"), &SOUNDS))
        .child(group(t("speak.marks_styles"), t("speak.marks_sentence_help"), &STYLES))
        .child(group(t("speak.marks_speeds"), t("speak.marks_sentence_help"), &SPEEDS));
    Some(popover(p, "speak-marks-menu", "speak-marks", 260.0, Align::End, |s| s.speak.marks_menu = false, content))
}

pub fn guide_button(p: Palette) -> El {
    icon_button_if(p, "speak-guide", &icons::HELP, &t("speak.guide_help"), true, |s: &mut AppState| {
        s.speak.guide = !s.speak.guide
    })
}

pub fn guide(s: &AppState, p: Palette) -> Option<El> {
    if !s.speak.guide || s.screen != Screen::Speak {
        return None;
    }
    let line = |l: String| text(l).font(ty::CAPTION).color(p.text_dim).wrap();
    let example = |e: String| {
        row()
            .w_full()
            .px(8.0)
            .py(4.0)
            .radius(radius::SMALL)
            .fill(p.accent.alpha(0.08))
            .child(text(e).font(ty::CAPTION).color(p.accent).wrap())
    };
    let section = |title: String, lines: Vec<El>| {
        col().w_full().gap(5.0).child(text(title).font(ty::LABEL).color(p.text)).children(lines)
    };
    let content = col()
        .w_full()
        .gap(16.0)
        .child(text(t("speak.guide")).font(ty::TITLE).color(p.text))
        .child(section(
            t("speak.guide_marks"),
            vec![
                line(t("speak.guide_marks_text")),
                line(t("speak.guide_sounds")),
                example(t("speak.guide_sounds_example")),
                line(t("speak.guide_styles")),
                example(t("speak.guide_styles_example")),
                line(t("speak.guide_speeds")),
                example(t("speak.guide_speeds_example")),
                line(t("speak.guide_unused")),
            ],
        ))
        .child(section(
            t("speak.guide_stress"),
            vec![
                line(t("speak.guide_stress_text")),
                example("співак+ом · співакОм · співако́м".to_owned()),
                line(t("speak.guide_stress_exact")),
            ],
        ))
        .child(section(
            t("speak.guide_phonemes"),
            vec![line(t("speak.guide_phonemes_text")), example("[B EY1 S]".to_owned())],
        ));
    Some(popover(p, "speak-guide-menu", "speak-guide", 340.0, Align::End, |s| s.speak.guide = false, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_the_listed_words() {
        let text = "Hi [Laugh] [B EY1 S] [[whisper] (sad) [laughter] [ slow ] [fast]";
        let names: Vec<_> = find(text).into_iter().map(|(a, b, m)| (&text[a..b], m)).collect();
        assert_eq!(names, [("[Laugh]", "laugh"), ("[whisper]", "whisper"), ("[fast]", "fast")]);
    }

    #[test]
    fn lists_every_mark_once() {
        let mut all = [SOUNDS.as_slice(), &STYLES, &SPEEDS].concat();
        assert_eq!(all, ALL);
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), ALL.len());
    }
}
