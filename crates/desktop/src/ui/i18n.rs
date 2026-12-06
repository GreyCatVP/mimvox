//! The interface language. English is the base text and the fallback; other locales translate it.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    En,
    Ru,
}

impl Locale {
    pub fn code(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::Ru => "ru",
        }
    }

    pub fn from_code(code: &str) -> Locale {
        match code {
            "ru" => Locale::Ru,
            _ => Locale::En,
        }
    }

    /// Its own name, in its own language, for the picker.
    pub fn name(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::Ru => "Русский",
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn locale() -> Locale {
    if CURRENT.load(Ordering::Relaxed) == 1 { Locale::Ru } else { Locale::En }
}

pub fn set(l: Locale) {
    CURRENT.store(
        match l {
            Locale::En => 0,
            Locale::Ru => 1,
        },
        Ordering::Relaxed,
    );
}

/// Reads the saved choice; English when there is none.
pub fn load() {
    let code = super::onboarding::setting("ui_language").and_then(|v| v.as_str().map(str::to_owned));
    set(Locale::from_code(code.as_deref().unwrap_or_default()));
}

/// Saves the choice and applies it at once.
pub fn choose(l: Locale) {
    set(l);
    super::onboarding::save_setting("ui_language", serde_json::json!(l.code()));
}

/// The Russian text for `s`, or `s` itself: English is the base and the fallback.
pub fn t(s: &str) -> &str {
    if locale() == Locale::En {
        return s;
    }
    RU.binary_search_by(|(en, _)| (*en).cmp(s)).map(|i| RU[i].1).unwrap_or(s)
}

/// English source text -> Russian. Sorted by the English key.
static RU: &[(&str, &str)] = &[
    ("Close", "Закрыть"),
    ("Data folder", "Папка данных"),
    ("Language", "Язык"),
    ("Modules", "Модули"),
    ("Retry", "Повторить"),
    ("Saved on this computer and applied at once.", "Сохраняется на этом компьютере и применяется сразу."),
    ("Settings", "Настройки"),
    ("The interface language. English is the base.", "Язык интерфейса. Основа — английский."),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_english_is_the_fallback() {
        assert!(RU.windows(2).all(|w| w[0].0 < w[1].0));
        set(Locale::En);
        assert_eq!(t("Settings"), "Settings");
        set(Locale::Ru);
        assert_eq!(t("Settings"), "Настройки");
        assert_eq!(t("not translated yet"), "not translated yet");
        set(Locale::En);
    }
}
