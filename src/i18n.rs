//! English/Romanian localization.
//!
//! Translations live in `locales/en.json` and `locales/ro.json`, embedded at
//! compile time. Missing keys fall back to the key itself so an incomplete
//! translation is visible in tests rather than silently showing another
//! language.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::config::Language;

const ENGLISH_JSON: &str = include_str!("../locales/en.json");
const ROMANIAN_JSON: &str = include_str!("../locales/ro.json");

fn parse(text: &str) -> HashMap<String, String> {
    serde_json::from_str(text).unwrap_or_default()
}

fn table(language: Language) -> &'static HashMap<String, String> {
    static ENGLISH: OnceLock<HashMap<String, String>> = OnceLock::new();
    static ROMANIAN: OnceLock<HashMap<String, String>> = OnceLock::new();
    match language {
        Language::English => ENGLISH.get_or_init(|| parse(ENGLISH_JSON)),
        Language::Romanian => ROMANIAN.get_or_init(|| parse(ROMANIAN_JSON)),
    }
}

/// Translate a stable key. `key` must be `'static` so the fallback is free.
pub fn t(language: Language, key: &'static str) -> &'static str {
    table(language).get(key).map(String::as_str).unwrap_or(key)
}

/// Look up a runtime key (for imported or persisted labels). Returns `None`
/// when the key is unknown so the caller can decide on a safe fallback.
pub fn t_dynamic(language: Language, key: &str) -> Option<&'static str> {
    table(language).get(key).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_have_the_same_keys() {
        let english = parse(ENGLISH_JSON);
        let romanian = parse(ROMANIAN_JSON);
        assert!(!english.is_empty());
        let mut missing_ro: Vec<&String> = english
            .keys()
            .filter(|key| !romanian.contains_key(*key))
            .collect();
        missing_ro.sort();
        let mut missing_en: Vec<&String> = romanian
            .keys()
            .filter(|key| !english.contains_key(*key))
            .collect();
        missing_en.sort();
        assert!(
            missing_ro.is_empty(),
            "missing Romanian keys: {missing_ro:?}"
        );
        assert!(
            missing_en.is_empty(),
            "missing English keys: {missing_en:?}"
        );
    }

    #[test]
    fn translations_are_non_empty() {
        for language in [Language::English, Language::Romanian] {
            for (key, value) in table(language) {
                assert!(!value.trim().is_empty(), "empty translation for {key}");
            }
        }
    }

    #[test]
    fn romanian_diacritics_are_preserved() {
        let romanian = parse(ROMANIAN_JSON);
        let joined: String = romanian.values().cloned().collect::<Vec<_>>().join(" ");
        assert!(joined.contains('ă'), "expected ă in Romanian strings");
        assert!(joined.contains('ș') || joined.contains('ț') || joined.contains('î'));
        // Mojibake would indicate an encoding mistake.
        assert!(!joined.contains("Ã£"));
    }

    #[test]
    fn known_keys_translate() {
        assert_eq!(t(Language::English, "nav.sensors"), "Sensors");
        assert_eq!(t(Language::Romanian, "nav.sensors"), "Senzori");
        assert_eq!(t(Language::English, "common.pause"), "Pause");
        assert_eq!(t(Language::Romanian, "common.pause"), "Pauză");
    }

    #[test]
    fn unknown_key_falls_back_to_key() {
        assert_eq!(t(Language::Romanian, "does.not.exist"), "does.not.exist");
    }
}
