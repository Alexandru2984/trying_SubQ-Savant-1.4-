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
    fn keys_used_by_the_interface_exist() {
        fn sources(directory: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(directory).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    sources(&path, files);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    files.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![root.join("app.rs")];
        sources(&root.join("app"), &mut files);
        sources(&root.join("ui"), &mut files);
        let english = parse(ENGLISH_JSON);
        let mut used = 0;
        let mut missing = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for call in text.split("tr(\"").skip(1) {
                let key = call.split('"').next().unwrap_or_default();
                used += 1;
                if !english.contains_key(key) {
                    missing.push(format!("{}: {key}", file.display()));
                }
            }
        }
        assert!(used > 500, "only {used} keys were found in the sources");
        // Keys that reach the interface through a `label_key` or `title_key`.
        for (file, prefix) in [
            ("topology.rs", "topology."),
            ("alerts.rs", "alert.metric."),
            ("pcie_link.rs", "investigation.event."),
            ("network_state.rs", "investigation.event."),
            ("usb_state.rs", "investigation.event."),
            ("filesystem_state.rs", "investigation.event."),
            ("battery_state.rs", "investigation.event."),
            ("bench_suite.rs", "benchmarks.incompatible."),
        ] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let mut found = false;
            for arm in text.split("=> \"").skip(1) {
                let key = arm.split('"').next().unwrap_or_default();
                if key.starts_with(prefix) {
                    found = true;
                    if !english.contains_key(key) {
                        missing.push(format!("{file}: {key}"));
                    }
                }
            }
            assert!(found, "no {prefix} keys in {file}");
        }
        // Observations name their texts in `headline_key`, `title_key`,
        // `explanation_key`, `limitations_key` and `recommendation_key` fields.
        for file in ["correlation.rs", "diagnostics.rs"] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let runtime = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            let mut found = false;
            for field in runtime.split("_key: \"").skip(1) {
                let key = field.split('"').next().unwrap_or_default();
                found = true;
                if !english.contains_key(key) {
                    missing.push(format!("{file}: {key}"));
                }
            }
            assert!(found, "no text keys in {file}");
        }
        assert!(missing.is_empty(), "unknown keys: {missing:?}");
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
