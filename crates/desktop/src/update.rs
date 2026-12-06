use crate::i18n::{Lang, t, tf};
use cargo_packager_updater::semver::Version;
use cargo_packager_updater::{Config, Update, UpdaterBuilder, WindowsConfig, WindowsUpdateInstallMode, reqwest};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// GitHub serves the latest non-pre-release's asset at this address.
const ENDPOINT: &str = "https://github.com/tarpetos/mimvox/releases/latest/download/latest.json";
const RELEASES_API: &str = "https://api.github.com/repos/tarpetos/mimvox/releases?per_page=100";
const TRANSLATED_CHANGELOG: &str = "https://raw.githubusercontent.com/tarpetos/mimvox/master/docs/changelog/CHANGELOG_";
/// The first version whose notes are translated.
const TRANSLATED_FROM: &str = "0.10.0";
/// 0.2.0 is the first release with signed installers and a `latest.json`.
pub const OLDEST: &str = "0.2.0";
/// Public half of the release workflow's signing key (`cargo packager signer generate`).
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEQ5RTBDMENBNjhDNkQ0MTUKUldRVjFNWm95c0RnMlNRSXdyc0NFd3BFTlYrcGdmb1BjMG5aQy8vZXBza2hpVWcrREsxYzVOQjAK";

/// A sentence for the screen, or a technical text for the log only.
#[derive(Debug)]
pub enum Failure {
    Said(String),
    Log(String),
}

fn log(e: impl std::fmt::Display) -> Failure {
    Failure::Log(e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Auto,
    /// A .deb or a loose binary: only point at the download page.
    Manual,
    /// A build from a repo checkout.
    Never,
}

pub fn kind() -> Kind {
    if crate::engine::find_resources().is_some_and(|r| r.join("crates").join("desktop").join("Cargo.toml").is_file()) {
        return Kind::Never;
    }
    if cfg!(target_os = "linux") {
        return if std::env::var_os("APPIMAGE").is_some() { Kind::Auto } else { Kind::Manual };
    }
    if cfg!(target_os = "macos") {
        return if app_bundle().is_some() { Kind::Auto } else { Kind::Manual };
    }
    Kind::Auto
}

fn app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.ancestors().find(|a| a.extension().is_some_and(|e| e == "app")).map(PathBuf::from)
}

pub fn release_page(version: &str) -> String {
    format!("https://github.com/tarpetos/mimvox/releases/tag/v{version}")
}

fn manifest(version: &str) -> String {
    format!("https://github.com/tarpetos/mimvox/releases/download/v{version}/latest.json")
}

fn config(relaunch: bool) -> Config {
    config_at(ENDPOINT, relaunch)
}

fn config_at(endpoint: &str, relaunch: bool) -> Config {
    // The updater passes nothing of its own with BasicUi; these are Inno Setup's options for a quiet install.
    let mut args: Vec<String> = ["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART"].map(String::from).to_vec();
    if relaunch {
        args.push("/RELAUNCH=1".into());
    }
    let windows = WindowsConfig { install_mode: Some(WindowsUpdateInstallMode::BasicUi), installer_args: Some(args) };
    let endpoint = endpoint.parse().unwrap_or_else(|_| ENDPOINT.parse().expect("valid endpoint"));
    Config { endpoints: vec![endpoint], pubkey: PUBKEY.into(), windows: Some(windows) }
}

#[derive(Clone, Debug)]
pub struct Found {
    pub version: String,
    pub notes: Option<String>,
    /// `None` only in a headless scene ([`Found::preview`]).
    update: Option<Update>,
}

impl Found {
    /// Shows like a real one but cannot be downloaded.
    pub fn preview(version: &str, notes: Option<&str>) -> Self {
        Found { version: version.to_owned(), notes: notes.map(str::to_owned), update: None }
    }
}

fn current() -> Result<Version, String> {
    env!("CARGO_PKG_VERSION").parse().map_err(|e| format!("{e}"))
}

/// `Greater` when `version` is newer than the installed one; an unreadable version sorts as older.
pub fn compare(version: &str) -> std::cmp::Ordering {
    match (Version::parse(version), current()) {
        (Ok(v), Ok(c)) => v.cmp(&c),
        _ => std::cmp::Ordering::Less,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// `2026-11-14`, empty when unknown.
    pub date: String,
    pub notes: String,
}

#[derive(serde::Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

fn client() -> reqwest::Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("mimvox/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// From [`OLDEST`] on, newest first, without drafts and pre-releases. Blocking.
pub fn releases() -> Result<Vec<Release>, Failure> {
    let client = client().map_err(log)?;
    let response = client.get(RELEASES_API).header("Accept", "application/vnd.github+json").send().map_err(log)?;
    let status = response.status();
    if status.as_u16() == 403 || status.as_u16() == 429 {
        return Err(Failure::Said(t("update.rate_limited")));
    }
    if !status.is_success() {
        return Err(Failure::Log(format!("GitHub answered HTTP {status}.")));
    }
    let list: Vec<ApiRelease> = response.json().map_err(log)?;
    let mut list = listed(list);
    in_app_language(list.iter_mut().map(|r| (r.version.as_str(), &mut r.notes)));
    Ok(list)
}

/// The `CHANGELOG_<XX>.md` suffix, as in `docs/readme`; `None` for English.
fn changelog_suffix(lang: Lang) -> Option<&'static str> {
    Some(match lang {
        Lang::En => return None,
        Lang::Uk => "UK",
        Lang::Ru => "RU",
        Lang::De => "DE",
        Lang::Fr => "FR",
        Lang::Es => "ES",
        Lang::It => "IT",
        Lang::Ja => "JA",
        Lang::ZhHans => "CN",
        Lang::PtBr => "PT",
        Lang::Ko => "KO",
        Lang::Hi => "HI",
        Lang::Tr => "TR",
        Lang::Pl => "PL",
        Lang::Id => "ID",
    })
}

/// Each language's changelog, fetched at most once per run; a failed fetch is kept as `None`.
struct Changelogs(Mutex<BTreeMap<&'static str, Option<Arc<str>>>>);

impl Changelogs {
    fn get(&self, suffix: &'static str, fetch: impl FnOnce(&str) -> Result<String, String>) -> Option<Arc<str>> {
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let text = known.entry(suffix).or_insert_with(|| match fetch(suffix) {
            Ok(text) => Some(text.into()),
            Err(e) => {
                eprintln!("mimvox: release notes stay in English, CHANGELOG_{suffix}.md could not be read: {e}");
                None
            }
        });
        text.clone()
    }
}

static CHANGELOGS: Changelogs = Changelogs(Mutex::new(BTreeMap::new()));

fn download_changelog(suffix: &str) -> Result<String, String> {
    let client = client().map_err(|e| e.to_string())?;
    let response = client.get(format!("{TRANSLATED_CHANGELOG}{suffix}.md")).send().map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    response.text().map_err(|e| e.to_string())
}

/// The body under `## <version>`, up to the next `## ` heading.
fn section(changelog: &str, version: &str) -> Option<String> {
    let mut lines = changelog.lines();
    lines.find(|l| l.strip_prefix("## ").is_some_and(|h| h.trim() == version))?;
    let body: Vec<&str> = lines.take_while(|l| !l.starts_with("## ")).collect();
    Some(body.join("\n").trim().to_owned()).filter(|b| !b.is_empty())
}

/// Puts each version's section of `changelog` in place of its notes; returns the versions from
/// [`TRANSLATED_FROM`] on that have none and so keep their English notes.
fn translate<'a>(changelog: &str, notes: impl IntoIterator<Item = (&'a str, &'a mut String)>) -> Vec<String> {
    let first = Version::parse(TRANSLATED_FROM).expect("valid TRANSLATED_FROM");
    let mut missing = Vec::new();
    for (version, text) in notes {
        match section(changelog, version) {
            Some(translated) => *text = translated,
            None if Version::parse(version).is_ok_and(|v| v >= first) => missing.push(version.to_owned()),
            None => {}
        }
    }
    missing
}

/// Blocking on the first call in a language.
fn in_app_language<'a>(notes: impl IntoIterator<Item = (&'a str, &'a mut String)>) {
    let Some(suffix) = changelog_suffix(crate::i18n::lang()) else { return };
    let Some(changelog) = CHANGELOGS.get(suffix, download_changelog) else { return };
    let missing = translate(&changelog, notes);
    if !missing.is_empty() {
        eprintln!(
            "mimvox: CHANGELOG_{suffix}.md has no section for {}; those notes stay in English",
            missing.join(", ")
        );
    }
}

fn found(update: Update) -> Found {
    let mut notes = update.body.clone().unwrap_or_default();
    in_app_language([(update.version.as_str(), &mut notes)]);
    Found { version: update.version.clone(), notes: Some(notes).filter(|n| !n.is_empty()), update: Some(update) }
}

fn listed(list: Vec<ApiRelease>) -> Vec<Release> {
    let oldest = Version::parse(OLDEST).expect("valid OLDEST");
    let mut out: Vec<(Version, Release)> = list
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| {
            let v =
                Version::parse(r.tag_name.trim_start_matches('v')).ok().filter(|v| *v >= oldest && v.pre.is_empty())?;
            let date = r.published_at.as_deref().and_then(|d| d.get(..10)).unwrap_or_default().to_owned();
            Some((v.clone(), Release { version: v.to_string(), date, notes: r.body.unwrap_or_default() }))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out.into_iter().map(|(_, r)| r).collect()
}

/// Blocking. The installed version itself is refused.
pub fn fetch(version: &str) -> Result<Found, Failure> {
    let current = current().map_err(Failure::Log)?;
    let builder = UpdaterBuilder::new(current, config_at(&manifest(version), false))
        // reqwest counts this against the whole download body: 215 MB needs ~30 min on a 1 Mbit/s link
        .timeout(Duration::from_secs(30 * 60))
        .version_comparator(|current, release| release.version != current);
    let update = builder.build().map_err(log)?.check().map_err(log)?;
    let update = update.ok_or_else(|| Failure::Said(tf("update.same_version", &[("version", &version)])))?;
    Ok(found(update))
}

/// Blocking. `Ok(None)`: this is the newest.
pub fn check() -> Result<Option<Found>, Failure> {
    let builder = UpdaterBuilder::new(current().map_err(Failure::Log)?, config(false)).timeout(Duration::from_secs(30));
    let update = builder.build().map_err(log)?.check().map_err(log)?;
    Ok(update.map(found))
}

static READY: Mutex<Option<(Update, Vec<u8>)>> = Mutex::new(None);
static RELAUNCH: AtomicBool = AtomicBool::new(false);

/// Blocking. `progress` gets the bytes received so far and the size when known.
pub fn download(found: &Found, progress: impl Fn(u64, Option<u64>)) -> Result<(), Failure> {
    let update = found.update.as_ref().ok_or_else(|| Failure::Said(t("update.preview")))?;
    let got = std::sync::atomic::AtomicU64::new(0);
    let bytes = update
        .download_extended(|n, total| progress(got.fetch_add(n as u64, Ordering::Relaxed) + n as u64, total), || {})
        .map_err(log)?;
    *READY.lock().unwrap_or_else(|e| e.into_inner()) = Some((update.clone(), bytes));
    Ok(())
}

pub fn discard_pending() {
    READY.lock().unwrap_or_else(|e| e.into_inner()).take();
}

pub fn relaunch_after_install() {
    RELAUNCH.store(true, Ordering::Relaxed);
}

/// On Windows the installer takes over and this process ends here.
pub fn install_pending() {
    let Some((mut update, bytes)) = READY.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let relaunch = RELAUNCH.load(Ordering::Relaxed);
    update.config = config(relaunch);
    let new_version = update.version.clone();
    if let Err(e) = update.install(bytes) {
        eprintln!("mimvox: the update could not be installed: {e}");
        return;
    }
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from).map(|path| rename_appimage(path, &new_version));
    if relaunch {
        let started = if cfg!(target_os = "macos") {
            app_bundle().map(|app| std::process::Command::new("open").arg("-n").arg(app).spawn())
        } else {
            appimage.map(|image| std::process::Command::new(image).spawn())
        };
        if let Some(Err(e)) = started {
            eprintln!("mimvox: the updated app could not be started: {e}");
        }
    }
}

/// A name carrying the old version (as downloaded) changes to the new one; any other name stays.
fn rename_appimage(path: PathBuf, new_version: &str) -> PathBuf {
    let old = format!("_{}_", env!("CARGO_PKG_VERSION"));
    let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|n| n.contains(&old)) else { return path };
    let renamed = path.with_file_name(name.replacen(&old, &format!("_{new_version}_"), 1));
    if renamed.exists() {
        return path; // never overwrite another file
    }
    match std::fs::rename(&path, &renamed) {
        Ok(()) => renamed,
        Err(e) => {
            eprintln!("mimvox: the updated AppImage keeps its old name ({e})");
            path
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(tag: &str, prerelease: bool) -> ApiRelease {
        ApiRelease {
            tag_name: tag.into(),
            body: Some(format!("notes {tag}")),
            published_at: Some("2026-11-14T16:45:45Z".into()),
            draft: false,
            prerelease,
        }
    }

    #[test]
    fn lists_releases_from_the_oldest_installable_one_newest_first() {
        let got = listed(vec![
            api("v0.2.0", false),
            api("v0.1.5", true),
            api("v0.1.4", false),
            api("v0.3.0", false),
            api("v0.4.0", true),
            api("v0.10.0", false),
        ]);
        let versions: Vec<_> = got.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, ["0.10.0", "0.3.0", "0.2.0"]);
        assert_eq!(got[1].date, "2026-11-14");
        assert_eq!(got[1].notes, "notes v0.3.0");
    }

    const CHANGELOG: &str = "# Changelog\n\n## 0.10.01\n\n* Hundertundeins.\n\n## 0.10.0\n\n* Hundert.\n\n### Details\n\n* Mehr.\n\n## 0.9.4\n\n* Neun.\n";

    #[test]
    fn a_section_runs_from_its_heading_to_the_next_one() {
        assert_eq!(section(CHANGELOG, "0.10.0").as_deref(), Some("* Hundert.\n\n### Details\n\n* Mehr."));
        assert_eq!(section(CHANGELOG, "0.10.01").as_deref(), Some("* Hundertundeins."));
        assert_eq!(section(CHANGELOG, "0.9.4").as_deref(), Some("* Neun."));
        assert_eq!(section(CHANGELOG, "0.10.1"), None);
        assert_eq!(section(CHANGELOG, "0.10"), None);
        assert_eq!(section("## 0.10.0\r\n\r\n* Windows.\r\n", "0.10.0").as_deref(), Some("* Windows."));
        assert_eq!(section("## 0.10.0\n\n## 0.9.4\n", "0.10.0"), None);
    }

    #[test]
    fn notes_without_a_section_stay_in_english() {
        let mut notes = ["english 0.10.2", "english 0.10.0", "english 0.9.4", "english 0.8.0"].map(String::from);
        let versions = ["0.10.2", "0.10.0", "0.9.4", "0.8.0"];
        let missing = translate(CHANGELOG, versions.into_iter().zip(notes.iter_mut()));
        assert_eq!(notes[0], "english 0.10.2");
        assert!(notes[1].starts_with("* Hundert."));
        assert_eq!(notes[2], "* Neun.");
        assert_eq!(notes[3], "english 0.8.0");
        assert_eq!(missing, ["0.10.2"]);
    }

    #[test]
    fn a_changelog_is_fetched_once_even_when_it_fails() {
        let cache = Changelogs(Mutex::new(BTreeMap::new()));
        let calls = std::cell::Cell::new(0);
        let failing = |_: &str| {
            calls.set(calls.get() + 1);
            Err("offline".to_owned())
        };
        assert!(cache.get("DE", failing).is_none());
        assert!(cache.get("DE", failing).is_none());
        let fetched = |s: &str| {
            calls.set(calls.get() + 1);
            Ok(format!("## 0.10.0\n\n* {s}"))
        };
        assert_eq!(cache.get("UK", fetched).as_deref(), Some("## 0.10.0\n\n* UK"));
        assert_eq!(cache.get("UK", fetched).as_deref(), Some("## 0.10.0\n\n* UK"));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn every_other_language_has_a_readme_suffix() {
        let readme = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/readme");
        for lang in Lang::ALL {
            match changelog_suffix(lang) {
                Some(suffix) => assert!(readme.join(format!("README_{suffix}.md")).is_file(), "{lang:?}"),
                None => assert_eq!(lang, Lang::En),
            }
        }
    }
}
