use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::{OnceLock, atomic::{AtomicU8, Ordering}}};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    English,
    Russian,
    German,
    Spanish,
    French,
    #[serde(rename = "zh-cn")]
    SimplifiedChinese,
}

type Entries = HashMap<&'static str, &'static str>;
static CURRENT: AtomicU8 = AtomicU8::new(Language::English as u8);
static CATALOG: OnceLock<[Entries; Language::ALL.len()]> = OnceLock::new();

impl Language {
    pub const ALL: [Self; 6] = [Self::English, Self::Russian, Self::German, Self::Spanish, Self::French, Self::SimplifiedChinese];

    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Russian => "Русский",
            Self::German => "Deutsch",
            Self::Spanish => "Español",
            Self::French => "Français",
            Self::SimplifiedChinese => "简体中文",
        }
    }

    pub fn text(self, source: &str) -> &str {
        let catalog = CATALOG.get_or_init(|| {
            let mut entries = std::array::from_fn(|_| Entries::new());
            for line in include_str!("../assets/app/languages.tsv").lines() {
                let mut fields = line.split('\t');
                let (Some(english), Some(russian)) = (fields.next(), fields.next()) else {
                    continue;
                };
                entries[Self::English as usize].insert(russian, english);
                entries[Self::Russian as usize].insert(english, russian);
                for (locale, value) in entries[2..].iter_mut().zip(fields) {
                    if !value.is_empty() {
                        locale.insert(english, value);
                    }
                }
            }
            entries
        });
        let locale = &catalog[self as usize];
        if matches!(self, Self::English | Self::Russian) {
            return locale.get(source).copied().unwrap_or(source);
        }
        let english = catalog[Self::English as usize].get(source).copied().unwrap_or(source);
        locale.get(source).or_else(|| locale.get(english)).copied().unwrap_or(english)
    }
}

pub fn set(language: Language) {
    CURRENT.store(language as u8, Ordering::Relaxed);
}

pub fn current() -> Language {
    Language::ALL[usize::from(CURRENT.load(Ordering::Relaxed))]
}

pub fn text(source: &str) -> &str {
    current().text(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_is_default_and_catalog_works_in_both_directions() {
        assert_eq!(Language::default(), Language::English);
        assert_eq!(Language::Russian.text("Settings"), "Настройки");
        assert_eq!(Language::English.text("Настройки"), "Settings");
        assert_eq!(Language::Russian.text("SSH"), "SSH");
    }

    #[test]
    fn new_locales_translate_english_and_russian_sources() {
        for (locale, settings) in [
            (Language::German, "Einstellungen"),
            (Language::Spanish, "Configuración"),
            (Language::French, "Paramètres"),
            (Language::SimplifiedChinese, "设置"),
        ] {
            assert_eq!(locale.text("Settings"), settings);
            assert_eq!(locale.text("Настройки"), settings);
            assert_eq!(locale.text("my-host"), "my-host");
            let saved = serde_json::to_string(&locale).unwrap();
            assert_eq!(serde_json::from_str::<Language>(&saved).unwrap(), locale);
        }
    }

    #[test]
    fn each_catalog_row_has_six_non_empty_fields() {
        let mut sources = std::collections::HashSet::new();
        for row in include_str!("../assets/app/languages.tsv").lines() {
            let fields: Vec<_> = row.split('\t').collect();
            assert_eq!(fields.len(), Language::ALL.len(), "{row}");
            assert!(fields.iter().all(|field| !field.trim().is_empty()), "{row}");
            assert!(sources.insert(fields[0]), "{row}");
        }
    }
}
