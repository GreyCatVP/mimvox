//! Preset picker and the "use my own text" analysis screen.

use super::widgets::*;
use super::{Analysis, Level, Load, Phase, Preset, RecordState};
use crate::state::AppState;
use crate::ui::components::TextArea;
use crate::ui::lang;
use crate::ui::theme::ty;
use rune::{El, ScrollSpec, col, el, row};

fn heading(p: Pal, title: &str, sub: &str) -> El {
    col().gap(6.0).child(txt(title, 30.0, 700.0, p.text)).child(txt(sub, 15.0, 400.0, p.text_dim).wrap())
}

fn page_scroll(content: El) -> El {
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .items_center()
        .py(24.0)
        .px(28.0)
        .child(content)
}

fn language_strip(r: &RecordState, p: Pal) -> El {
    let code = r.lang();
    row()
        .key("record-lang")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(txt("Reading language", 13.0, 600.0, p.text_dim))
        .child(lang::chip(&p, "record-lang-pick", &lang::label(code), lang::Target::Record, !r.recording()))
}

fn own_language_strip(r: &RecordState, p: Pal) -> El {
    let label = r.own_language.as_deref().map_or_else(|| "Detect".to_owned(), lang::label);
    row()
        .key("own-lang")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(txt("Language", 13.0, 600.0, p.text_dim))
        .child(lang::chip(&p, "own-lang-pick", &label, lang::Target::RecordText, true))
}

/// The new voice's name, built like the voice switch beside it: a 1-point well around a 32-point line.
fn name_field(p: Pal, edit: &rune::TextEdit, hint: &str) -> El {
    // Focus shows on the inner line, as the switch shows its choice, so both keep the same dark rim.
    let line = row().w_full().h(32.0).px(13.0).center_y().radius(16.0);
    let line = if edit.focused { line.fill(p.accent.alpha(0.12)).border(1.0, p.accent.alpha(0.5)) } else { line };
    row()
        .key("record-name")
        .w(260.0)
        .padding(1.0)
        .radius(17.0)
        .fill(p.well)
        .border_gradient(1.0, rune::Color::BLACK.alpha(0.35), p.well_rim)
        .child(
            line.child(
                rune::text_input(edit, ty::LABEL)
                    .key("record-name-input")
                    .single_line()
                    .w_full()
                    .color(p.text)
                    .placeholder(hint.to_owned(), p.text_faint)
                    .caret(p.accent, p.accent.alpha(0.35))
                    .on_edit(|s: &mut AppState| &mut s.record.new_name),
            ),
        )
}

fn target_strip(s: &AppState, p: Pal) -> El {
    let r = &s.record;
    let active = crate::ui::shell::active_voice(s);
    let kept = super::kept_voice(s);
    let new = active.is_none() || if kept.is_some() { !r.replace } else { r.for_new };
    // As tall as the name field, so the field appearing does not push the page down.
    let mut line = row().key("record-for").w_full().min_h(34.0).gap(12.0).center_y().flex_wrap().child(txt(
        "This is for",
        13.0,
        600.0,
        p.text_dim,
    ));
    if let Some(v) = active {
        let labels = [v.name.as_str(), "A new voice"];
        line = line.child(crate::ui::components::segmented_tall(
            p,
            "record-for-pick",
            &labels,
            usize::from(new),
            |s: &mut AppState, i| {
                s.record.for_new = i == 1;
                s.record.replace = i == 0;
            },
        ));
    } else {
        line = line.child(txt("a new voice", 13.0, 600.0, p.text));
    }
    if new {
        let hint = super::plain_name(s, r.lang());
        line = line.child(name_field(p, &r.new_name, &hint));
    }
    let Some(v) = kept else { return line };
    let (old, read) = (crate::ui::lang::name(v.lang()), crate::ui::lang::name(r.lang()));
    let (note, color) = if new {
        (format!("“{}” stays in {}.", v.name, old), p.text_faint)
    } else {
        (format!("“{}” switches to {}: its {} recordings and trained model are replaced.", v.name, read, old), p.warn)
    };
    col().w_full().gap(6.0).child(line).child(txt(note, 13.0, 400.0, color))
}

pub fn presets(s: &AppState, p: Pal) -> El {
    let r = &s.record;
    let mut cards = row().w_full().gap(16.0).items_stretch();
    match &r.presets {
        Load::Ready(list) => {
            for pr in list {
                cards = cards.child(preset_card(p, pr));
            }
        }
        Load::Failed(e) => {
            cards = cards.child(info_card(p, "Could not load the presets", e, Tone::Danger));
        }
        _ => {
            cards = cards.child(info_card(
                p,
                "Starting the engine",
                "The reading presets will appear in a moment.",
                Tone::Neutral,
            ));
        }
    }
    let head = row().w_full().gap(16.0).items_start().justify_between().child(
        col().grow(1.0).min_w(0.0).child(heading(
            p,
            "Give Mimvox a voice",
            "Use recordings you already have, or read a short text aloud now. Either way the voice can speak right after.",
        )),
    ).child(super::mic::chip(r, p));
    let mut c = col().w_full().max_w(900.0).gap(18.0).child(head).child(super::files::card(r, p));
    c = c.child(
        col().w_full().gap(4.0).pt(6.0).child(txt("Or read it aloud", 19.0, 700.0, p.text)).child(
            txt(
                "Pick a text. You read short parts, each one is checked and saved, and you are told when it is enough.",
                13.0,
                400.0,
                p.text_dim,
            )
            .wrap(),
        ),
    );
    c = c.child(language_strip(r, p)).child(target_strip(s, p));
    if let Some(plan) = &r.plan {
        let done = r.saved_count();
        let whose = crate::ui::shell::active_voice(s).map_or(String::new(), |v| format!(" of “{}”", v.name));
        let label = format!("Continue: {}{whose} ({}/{} parts)", plan.title, done, plan.parts.len());
        c = c.child(
            glass(p).w_full().px(22.0).py(18.0).child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(txt(label, 15.0, 600.0, p.text).grow(1.0).min_w(0.0))
                    .child(button(p, "continue", "Continue recording", BtnKind::Primary, true, |s: &mut AppState| {
                        s.record.phase = Phase::Session
                    }))
                    .child(crate::ui::components::icon_button(
                        p,
                        "continue-drop",
                        &crate::ui::components::icons::CLOSE,
                        "Stop this reading; saved parts stay in the voice",
                        super::drop_plan,
                    )),
            ),
        );
    }
    c = c.child(cards).child(
        glass(p).w_full().px(22.0).py(18.0).child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(col().gap(4.0).child(txt("Use my own text", 17.0, 650.0, p.text)).child(txt(
                    "Paste anything you like to read. We check it covers enough speech sounds.",
                    13.0,
                    400.0,
                    p.text_dim,
                )))
                .child(button(p, "own", "Paste text", BtnKind::Secondary, true, |s: &mut AppState| {
                    s.record.phase = Phase::Own
                })),
        ),
    );
    page_scroll(c)
}

fn info_card(p: Pal, title: &str, body: &str, tone: Tone) -> El {
    glass(p)
        .grow(1.0)
        .p20()
        .gap(8.0)
        .child(txt(title, 17.0, 650.0, if tone == Tone::Neutral { p.text } else { tone.color(p) }))
        .child(txt(body, 13.0, 400.0, p.text_dim).wrap())
}

trait Pad {
    fn p20(self) -> Self;
}
impl Pad for El {
    fn p20(self) -> Self {
        self.padding(20.0)
    }
}

fn preset_card(p: Pal, pr: &Preset) -> El {
    let id = pr.id.clone();
    let mins = if pr.target_minutes < 1.5 {
        "about 1 min".to_string()
    } else {
        format!("about {} min", pr.target_minutes.round() as u32)
    };
    let (kind, tone) =
        if pr.trains_rvc { ("Trains your voice", Tone::Accent) } else { ("Ready at once", Tone::Success) };
    glass(p)
        .key(format!("preset-{}", pr.id))
        .role("button")
        .label(pr.title.clone())
        .grow(1.0)
        .w_frac(0.3)
        .padding(22.0)
        .gap(10.0)
        .hover(p.glass_hover)
        .press(p.glass_press)
        .focusable(true)
        .on_press(move |s: &mut AppState| super::choose_preset(s, &id))
        .child(txt(pr.title.clone(), 22.0, 700.0, p.text).a11y_hidden())
        .child(txt(pr.description.clone(), 13.5, 400.0, p.text_dim).wrap().a11y_hidden())
        .child(el().grow(1.0).min_h(8.0))
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(chip(p, mins, Tone::Neutral))
                .child(chip(
                    p,
                    if pr.parts.len() == 1 { "1 part".to_string() } else { format!("{} parts", pr.parts.len()) },
                    Tone::Neutral,
                ))
                .child(chip(p, kind, tone)),
        )
}

pub fn own_text(r: &RecordState, p: Pal) -> El {
    let editor = TextArea::new("own-text", &r.own, |s: &mut AppState| &mut s.record.own)
        .placeholder("Paste or type the text you want to read aloud (a few minutes of text works best)")
        .font(ty::BODY)
        .min_height(150.0)
        .build(p);
    let editor = col().w_full().h(170.0).child(editor);
    let can = !r.own.text.trim().is_empty() && !r.analyzing;
    let actions = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(button(p, "back", "Back", BtnKind::Ghost, true, |s: &mut AppState| s.record.phase = Phase::Pick))
        .child(el().grow(1.0))
        .child(button(
            p,
            "analyze",
            if r.analyzing { "Analyzing..." } else { "Analyze text" },
            BtnKind::Primary,
            can,
            |s: &mut AppState| s.record.analyze_own(),
        ));
    let mut c = col().w_full().max_w(900.0).gap(18.0).child(heading(
        p,
        "Your own text",
        "We count the speech sounds in it and tell you how good a voice it can make.",
    ));
    c = c.child(own_language_strip(r, p)).child(editor).child(actions);
    if let Some(e) = &r.analyze_error {
        c = c.child(txt(e.clone(), 13.0, 500.0, p.bad));
    }
    if let Some(a) = &r.analysis {
        c = c.child(analysis_card(p, a));
    }
    page_scroll(c)
}

pub fn level_tone(l: Level) -> Tone {
    match l {
        Level::TooShort => Tone::Danger,
        Level::ZeroShot => Tone::Warning,
        Level::Trainable => Tone::Accent,
        Level::Great => Tone::Success,
    }
}

fn analysis_card(p: Pal, a: &Analysis) -> El {
    let tone = level_tone(a.level);
    let cov_tone = match a.coverage {
        Some(c) if c >= 0.9 => p.ok,
        Some(c) if c >= 0.7 => p.warn,
        _ => p.bad,
    };
    let stat = |label: &str, value: String| {
        col().gap(2.0).child(txt(value, 24.0, 700.0, p.text)).child(txt(label.to_string(), 12.0, 500.0, p.text_faint))
    };
    let mut missing = row().gap(6.0).flex_wrap();
    for m in &a.missing {
        missing = missing.child(chip(p, m.clone(), Tone::Warning));
    }
    let mut card = glass(p)
        .w_full()
        .padding(22.0)
        .gap(16.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(28.0)
                .child(stat(&a.unit, a.words.to_string()))
                .child(stat("estimated reading", fmt_min(a.est_minutes)))
                .child(stat("parts", a.parts.len().to_string()))
                .child(stat(
                    if a.detected { "language (detected)" } else { "language" },
                    lang::label(if a.language.is_empty() { "en" } else { &a.language }),
                ))
                .child(el().grow(1.0))
                .child(chip(p, a.level.label(), tone)),
        )
        .children(a.coverage.map(|c| {
            col()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(txt("Speech sound coverage", 13.0, 600.0, p.text_dim))
                        .child(txt(format!("{}%", (c * 100.0).round() as u32), 13.0, 700.0, p.text)),
                )
                .child(progress(p, c, cov_tone, 10.0))
        }));
    if !a.missing.is_empty() {
        card = card.child(col().gap(6.0).child(txt("Missing sounds", 13.0, 600.0, p.text_dim)).child(missing));
    }
    card = card.child(txt(a.message.clone(), 14.0, 450.0, p.text).wrap());
    let ok = a.level != Level::TooShort && !a.parts.is_empty();
    card.child(row().w_full().justify_end().child(button(
        p,
        "record-own",
        &format!("Record these {} parts", a.parts.len()),
        BtnKind::Primary,
        ok,
        super::record_own,
    )))
}

pub fn over_dialog(s: &AppState, p: &crate::ui::theme::Palette) -> Option<El> {
    use crate::ui::voices::kit::{BtnKind as K, button as kbutton};
    let plan = s.record.confirm_over.as_ref()?;
    let v = crate::ui::shell::active_voice(s)?;
    let same = v.lang() == plan.language;
    let (old, read) = (lang::name(v.lang()), lang::name(&plan.language));
    let (title, body) = if same {
        (
            format!("Record into “{}”?", v.name),
            format!(
                "It already has {old} recordings or a trained model. Add to it: the new parts join them, and a part \
                 read again replaces its old take. Record over it: its recordings, reference clips and trained model \
                 are replaced. Nothing changes until you save the first part."
            ),
        )
    } else {
        (
            format!("Record over “{}”?", v.name),
            format!(
                "Its {old} recordings, reference clips and trained model are replaced by the {read} ones you record. \
                 Nothing changes until you save the first part."
            ),
        )
    };
    let mut buttons =
        row().w_full().justify_end().gap(10.0).child(kbutton(p, "Cancel", K::Glass, true, super::cancel_over));
    if same {
        buttons = buttons.child(kbutton(p, "Add to it", K::Primary, true, super::add_to_voice));
    }
    buttons = buttons.child(kbutton(p, "Record over", K::Danger, true, super::record_over));
    let card = col()
        .key("over-dialog")
        .w(500.0)
        .padding(22.0)
        .gap(14.0)
        .radius(crate::ui::theme::radius::PANEL)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.96))
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .child(rune::text(title).font(ty::TITLE).color(p.text))
        .child(rune::text(body).font(ty::BODY).color(p.text_dim).wrap())
        .child(buttons);
    Some(
        el().key("over-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(rune::Color::BLACK.alpha(0.55))
            .on_press(super::cancel_over)
            .child(card.on_press(|_: &mut AppState| {})),
    )
}
