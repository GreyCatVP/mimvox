use super::components::{Button, icon_button, icons, segmented};
use super::theme::{Palette, radius, ty};
use crate::engine::protocol::VideoImage;
use crate::state::AppState;
use rune::{El, ScrollSpec, TextEdit, col, edit_access, row, text, text_input};
use std::path::{Path, PathBuf};

const IMAGE_EXTS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "bmp"];

pub struct Photo {
    pub id: u64,
    pub path: PathBuf,
    pub start: TextEdit,
}

pub struct Photos {
    pub on: bool,
    pub list: Vec<Photo>,
    next: u64,
    picking: bool,
    /// Edited by a start field whose photo was just removed.
    spare: TextEdit,
}

impl Default for Photos {
    fn default() -> Self {
        Photos { on: false, list: Vec::new(), next: 0, picking: false, spare: TextEdit::new("") }
    }
}

/// Where a photo list lives: the prefix of its keys, the list, and the length of the sound it goes under.
#[derive(Clone, Copy)]
pub struct Owner {
    pub key: &'static str,
    pub photos: fn(&mut AppState) -> &mut Photos,
    pub duration: fn(&AppState) -> f32,
}

pub fn even_starts(n: usize, duration: f32) -> Vec<f64> {
    (0..n).map(|i| f64::from(duration) * i as f64 / n as f64).collect()
}

/// Seconds (`12`, `7.5`) or m:ss (`1:05`).
pub fn parse_start(t: &str) -> Option<f64> {
    let t = t.trim().replace(',', ".");
    let (min, sec) = match t.split_once(':') {
        Some((m, sec)) => (m.trim().parse::<u32>().ok()?, sec.trim()),
        None => (0, t.as_str()),
    };
    if sec.is_empty() || !sec.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let secs: f64 = sec.parse().ok()?;
    if t.contains(':') && secs >= 60.0 {
        return None;
    }
    Some(f64::from(min) * 60.0 + secs)
}

pub fn fmt_start(t: f64) -> String {
    let whole = t.max(0.0).round() as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Photos {
    pub fn clear(&mut self) {
        self.list.clear();
        self.on = false;
    }

    /// The start fields still show the even spacing (to the second), or are empty while the length is unknown.
    fn evenly_timed(&self, duration: f32) -> bool {
        let even = even_starts(self.list.len(), duration);
        self.list.iter().zip(even).skip(1).all(|(p, at)| {
            if duration > 0.0 {
                parse_start(&p.start.text).is_some_and(|t| (t - at).abs() <= 0.5 + 1e-6)
            } else {
                p.start.text.trim().is_empty()
            }
        })
    }

    fn respread(&mut self, duration: f32) {
        let even = even_starts(self.list.len(), duration);
        for (p, at) in self.list.iter_mut().zip(even) {
            p.start = TextEdit::new(if duration > 0.0 { fmt_start(at) } else { String::new() });
        }
    }

    /// Photos as they were saved: each path with its start as typed.
    pub fn restore(&mut self, on: bool, saved: Vec<(PathBuf, String)>) {
        self.clear();
        self.on = on;
        for (path, start) in saved {
            self.next += 1;
            self.list.push(Photo { id: self.next, path, start: TextEdit::new(&start) });
        }
    }

    pub fn add(&mut self, paths: Vec<PathBuf>, duration: f32) {
        let even = self.evenly_timed(duration);
        let from = self.list.len();
        let last = match self.list.last() {
            Some(p) if from > 1 => parse_start(&p.start.text).unwrap_or(0.0),
            _ => 0.0,
        };
        for path in paths {
            self.next += 1;
            self.list.push(Photo { id: self.next, path, start: TextEdit::new("") });
        }
        if even {
            self.respread(duration);
        } else if duration > 0.0 {
            let added = self.list.len() - from;
            let span = (f64::from(duration) - last).max(0.0);
            for (j, p) in self.list[from..].iter_mut().enumerate() {
                p.start = TextEdit::new(fmt_start(last + span * (j + 1) as f64 / (added + 1) as f64));
            }
        }
    }

    pub fn remove(&mut self, id: u64, duration: f32) {
        let even = self.evenly_timed(duration);
        self.list.retain(|p| p.id != id);
        if even {
            self.respread(duration);
        }
    }

    /// Evenly spaced photos are sent without starts: the engine spreads them exactly.
    pub fn images(&self, duration: f32) -> Result<Vec<VideoImage>, String> {
        if self.evenly_timed(duration) {
            return Ok(self.list.iter().map(|p| VideoImage { path: p.path.clone(), start: None }).collect());
        }
        let mut out: Vec<VideoImage> = Vec::with_capacity(self.list.len());
        for (i, p) in self.list.iter().enumerate() {
            let name = file_name(&p.path);
            let start = if i == 0 {
                0.0
            } else {
                let t = parse_start(&p.start.text)
                    .ok_or_else(|| format!("{name}: write when it starts as seconds or m:ss, like 1:30."))?;
                if out.last().and_then(|v| v.start).is_some_and(|prev| t <= prev) {
                    return Err(format!("{name} has to start after the photo above it."));
                }
                if duration > 0.0 && t >= f64::from(duration) {
                    return Err(format!("{name} starts after the end ({}).", fmt_start(duration.into())));
                }
                t
            };
            out.push(VideoImage { path: p.path.clone(), start: Some(start) });
        }
        Ok(out)
    }

    /// What goes with the request: nothing while Black is chosen.
    pub fn chosen(&self, duration: f32) -> Result<Vec<VideoImage>, String> {
        if self.on { self.images(duration) } else { Ok(Vec::new()) }
    }

    fn start_mut(&mut self, id: u64) -> &mut TextEdit {
        match self.list.iter_mut().find(|p| p.id == id) {
            Some(p) => &mut p.start,
            None => &mut self.spare,
        }
    }
}

fn pick_picture(s: &mut AppState, o: Owner, photos: bool) {
    let f = (o.photos)(s);
    f.on = photos;
    if photos && f.list.is_empty() {
        pick(s, o);
    }
}

fn pick(s: &mut AppState, o: Owner) {
    if (o.photos)(s).picking || s.shell.scripted() {
        return;
    }
    (o.photos)(s).picking = true;
    std::thread::spawn(move || {
        let files = rfd::FileDialog::new()
            .set_title("Add photos")
            .add_filter("Images", &IMAGE_EXTS[..])
            .pick_files()
            .unwrap_or_default();
        crate::ui::events::post(move |s| on_picked(s, o, files));
    });
}

fn on_picked(s: &mut AppState, o: Owner, files: Vec<PathBuf>) {
    let duration = (o.duration)(s);
    let f = (o.photos)(s);
    f.picking = false;
    if files.is_empty() {
        if f.list.is_empty() {
            f.on = false;
        }
        return;
    }
    f.add(files, duration);
    f.on = true;
}

fn photo_row(p: Palette, o: Owner, i: usize, ph: &Photo, duration: f32) -> El {
    let (id, name, key) = (ph.id, file_name(&ph.path), o.key);
    let at = if i == 0 {
        row()
            .key(format!("{key}-photo-at-{id}"))
            .w(64.0)
            .h(28.0)
            .px(10.0)
            .center_y()
            .help("The first photo shows from the start")
            .child(text("0:00").font(ty::NUM).color(p.text_dim))
    } else {
        let empty_ok = duration <= 0.0 && ph.start.text.trim().is_empty();
        let bad = !empty_ok && parse_start(&ph.start.text).is_none();
        let rim = if ph.start.focused {
            p.accent.alpha(0.8)
        } else if bad {
            p.bad.alpha(0.7)
        } else {
            p.well_rim
        };
        let hint = if duration > 0.0 { "m:ss" } else { "auto" };
        row()
            .key(format!("{key}-photo-at-{id}"))
            .w(64.0)
            .h(28.0)
            .px(10.0)
            .center_y()
            .radius(radius::CONTROL)
            .fill(p.well)
            .border(1.0, rim)
            .help("When this photo appears: seconds or m:ss")
            .child(
                text_input(&ph.start, ty::NUM)
                    .key(format!("{key}-photo-in-{id}"))
                    .label(format!("Start of {name}"))
                    .single_line()
                    .w_full()
                    .color(p.text)
                    .placeholder(hint.to_owned(), p.text_faint)
                    .caret(p.accent, p.accent.alpha(0.35))
                    .on_edit(edit_access(move |s: &mut AppState| (o.photos)(s).start_mut(id))),
            )
    };
    row()
        .key(format!("{key}-photo-{id}"))
        .w_full()
        .h(34.0)
        .gap(6.0)
        .center_y()
        .child(text(name).font(ty::LABEL).color(p.text).truncate().grow(1.0).min_w(0.0))
        .child(at)
        .child(icon_button(p, &format!("{key}-photo-rm-{id}"), &icons::CLOSE, "Remove this photo", move |s| {
            let duration = (o.duration)(s);
            (o.photos)(s).remove(id, duration);
        }))
}

/// "Pictures: Black / Photos" and, with Photos, the list with its start times and Add photos….
pub fn block(p: Palette, o: Owner, f: &Photos, duration: f32) -> Vec<El> {
    let pick_one = segmented(p, &format!("{}-picture", o.key), &["Black", "Photos"], usize::from(f.on), move |s, i| {
        pick_picture(s, o, i == 1)
    });
    let mut out = vec![
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(text("Pictures").font(ty::LABEL).color(p.text))
            .child(pick_one),
    ];
    if !f.on {
        return out;
    }
    if !f.list.is_empty() {
        let mut list = col().w_full();
        for (i, ph) in f.list.iter().enumerate() {
            list = list.child(photo_row(p, o, i, ph, duration));
        }
        out.push(
            col()
                .key(format!("{}-photos", o.key))
                .w_full()
                .shrink()
                .min_h(0.0)
                .max_h(164.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(10.0)
                .child(list),
        );
    }
    let note = if f.list.is_empty() { "Shown in turn, evenly spaced." } else { "Starts in seconds or m:ss." };
    let add = Button::new("Add photos…")
        .small()
        .icon(&icons::PLUS)
        .key(format!("{}-photos-add", o.key))
        .disabled(f.picking)
        .on_press(move |s: &mut AppState| pick(s, o))
        .build(p);
    out.push(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(add)
            .child(text(note).font(ty::CAPTION).color(p.text_faint).truncate().grow(1.0).min_w(0.0)),
    );
    out.extend(f.images(duration).err().map(|e| text(e).font(ty::CAPTION).color(p.bad).wrap()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_photos(n: usize, duration: f32) -> Photos {
        let mut f = Photos { on: true, ..Default::default() };
        f.add((1..=n).map(|i| PathBuf::from(format!("/p/{i}.jpg"))).collect(), duration);
        f
    }

    fn starts(f: &Photos) -> Vec<String> {
        f.list.iter().map(|p| p.start.text.clone()).collect()
    }

    #[test]
    fn photos_are_spread_evenly() {
        let even = even_starts(10, 60.0);
        assert_eq!(even, (0..10).map(|i| f64::from(i) * 6.0).collect::<Vec<_>>());
        let mut f = with_photos(3, 60.0);
        assert_eq!(starts(&f), ["0:00", "0:20", "0:40"]);
        f.add(vec!["/p/4.jpg".into()], 60.0);
        assert_eq!(starts(&f), ["0:00", "0:15", "0:30", "0:45"]);
        let second = f.list[1].id;
        f.remove(second, 60.0);
        assert_eq!(starts(&f), ["0:00", "0:20", "0:40"]);
        let images = f.images(60.0).unwrap();
        assert!(images.iter().all(|i| i.start.is_none()));
        assert_eq!(starts(&with_photos(2, 0.0)), ["", ""]);
        f.on = false;
        assert_eq!(f.chosen(60.0), Ok(Vec::new()));
    }

    #[test]
    fn edited_starts_are_kept() {
        let mut f = with_photos(3, 60.0);
        f.list[1].start = TextEdit::new("15");
        f.add(vec!["/p/4.jpg".into()], 60.0);
        assert_eq!(starts(&f), ["0:00", "15", "0:40", "0:50"]);
        let at: Vec<_> = f.images(60.0).unwrap().iter().map(|i| i.start).collect();
        assert_eq!(at, [Some(0.0), Some(15.0), Some(40.0), Some(50.0)]);
        f.list[2].start = TextEdit::new("0:10");
        assert!(f.images(60.0).unwrap_err().contains("after the photo above"));
        f.list[2].start = TextEdit::new("1:30");
        assert!(f.images(60.0).unwrap_err().contains("after the end (1:00)"));
        f.list[2].start = TextEdit::new("soon");
        assert!(f.images(60.0).unwrap_err().starts_with("3.jpg: "));
    }

    #[test]
    fn start_times_read_seconds_or_minutes() {
        for (t, want) in [("12", 12.0), (" 7.5 ", 7.5), ("2,5", 2.5), ("1:05", 65.0), ("0:07.5", 7.5), ("12:00", 720.0)]
        {
            assert_eq!(parse_start(t), Some(want), "{t}");
        }
        for t in ["", "a", "-3", "+3", "1e2", "inf", "1:60", "1:", ":30", "1:2:3", "1.2.3"] {
            assert_eq!(parse_start(t), None, "{t}");
        }
        assert_eq!(fmt_start(65.4), "1:05");
        assert_eq!(fmt_start(3599.6), "60:00");
    }
}
