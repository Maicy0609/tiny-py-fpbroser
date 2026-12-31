//! Fingerprint construction: init script, media devices, speech voices
//! and fonts. The injected script itself is `fingerprint/init.js`, carried
//! over verbatim from the Python version.

use crate::config::{
    CAMERA_LABELS, LOCALE_FONTS, MIC_LABELS, SPEAKER_LABELS, SPEECH_VOICES, STYLE_WORDS,
    WINDOWS_FONTS,
};
use crate::platform;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Injected into every page/frame before any page script runs.
const INIT_JS: &str = include_str!("fingerprint/init.js");

/// Random but stable (persisted) device list shaped like Chrome on Windows.
#[must_use]
pub fn build_media_devices() -> Value {
    let audio_group = platform::token_hex(32);
    let mut devices = Vec::new();
    for (kind, label) in [
        ("audioinput", *platform::choose(MIC_LABELS)),
        ("audiooutput", *platform::choose(SPEAKER_LABELS)),
    ] {
        for (device_id, prefix) in [
            ("default", "Default - "),
            ("communications", "Communications - "),
        ] {
            devices.push(json!({
                "kind": kind,
                "label": format!("{prefix}{label}"),
                "device_id": device_id,
                "group_id": audio_group,
            }));
        }
        devices.push(json!({
            "kind": kind,
            "label": label,
            "device_id": platform::token_hex(32),
            "group_id": audio_group,
        }));
    }
    devices.push(json!({
        "kind": "videoinput",
        "label": platform::choose(CAMERA_LABELS),
        "device_id": platform::token_hex(32),
        "group_id": platform::token_hex(32),
    }));
    Value::Array(devices)
}

/// Speech voices a stock Windows install has for `locale` (plus en-US).
#[must_use]
pub fn build_speech_voices(locale: &str) -> Value {
    let mut langs = vec![locale];
    if locale != "en-US" {
        langs.push("en-US");
    }
    let mut voices = Vec::new();
    for lang in langs {
        if let Some((_, names)) = SPEECH_VOICES.iter().find(|(l, _)| *l == lang) {
            for name in *names {
                voices.push(json!({"name": name, "lang": lang}));
            }
        }
    }
    Value::Array(voices)
}

/// `'Arial Bold Italic (TrueType)'` -> `['Arial Bold Italic', 'Arial Bold',
/// 'Arial']`. Font collections are written as `'A & B (TrueType)'` and yield
/// the names of every member.
#[must_use]
pub fn font_names(registry_name: &str) -> Vec<String> {
    let stripped = match registry_name.rfind(" (") {
        Some(i) if registry_name.ends_with(')') => &registry_name[..i],
        _ => registry_name,
    };
    let mut names = Vec::new();
    for part in stripped.split(" & ") {
        let mut words: Vec<&str> = part.split_whitespace().collect();
        while !words.is_empty() {
            names.push(words.join(" "));
            if !STYLE_WORDS.contains(&words[words.len() - 1].to_lowercase().as_str()) {
                break;
            }
            words.pop();
        }
    }
    names
}

/// True when `name` (or its family, style words stripped) is allowed.
#[must_use]
pub fn font_allowed(name: &str, allowed: &BTreeSet<String>) -> bool {
    let mut words: Vec<String> = name
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    while !words.is_empty() {
        if allowed.contains(&words.join(" ")) {
            return true;
        }
        if !STYLE_WORDS.contains(&words[words.len() - 1].as_str()) {
            return false;
        }
        words.pop();
    }
    false
}

/// Names of every installed font: the Windows registry (system-wide and
/// per-user), or fontconfig's list on Linux. Empty when neither is readable,
/// in which case nothing is hidden.
#[must_use]
pub fn installed_fonts() -> Vec<String> {
    #[cfg(windows)]
    {
        use crate::platform::registry::{HKCU, HKLM, value_names};
        let mut names = BTreeSet::new();
        for root in [HKLM, HKCU] {
            for value in value_names(root, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts") {
                names.extend(font_names(&value));
            }
        }
        names.into_iter().collect()
    }
    #[cfg(unix)]
    {
        let output = std::process::Command::new("fc-list")
            .args(["-f", concat!("%{family}", "\n")])
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let mut names = BTreeSet::new();
        for line in text.lines() {
            // fc-list families are comma-separated aliases of one font.
            for family in line.split(',') {
                let family = family.trim();
                if !family.is_empty() {
                    names.extend(font_names(family));
                }
            }
        }
        names.into_iter().collect()
    }
    #[cfg(not(any(windows, unix)))]
    {
        Vec::new()
    }
}

/// Installed fonts a stock Windows install of `locale` would not have.
#[must_use]
pub fn hidden_fonts(locale: &str) -> Vec<String> {
    let mut allowed: BTreeSet<String> = WINDOWS_FONTS.iter().map(|n| n.to_lowercase()).collect();
    if let Some((_, extra)) = LOCALE_FONTS.iter().find(|(l, _)| *l == locale) {
        allowed.extend(extra.iter().map(|n| n.to_lowercase()));
    }
    // Case-insensitive dedupe: fontconfig lists many aliases per font.
    let mut seen = BTreeSet::new();
    installed_fonts()
        .into_iter()
        .filter(|name| !font_allowed(name, &allowed))
        .filter(|name| seen.insert(name.to_lowercase()))
        .collect()
}

/// The init script with this profile's fingerprint embedded.
#[must_use]
pub fn build_init_script(profile: &Value, hidden: &[String]) -> String {
    let mut cfg = profile["fingerprint"].clone();
    if let Value::Object(map) = &mut cfg {
        map.insert(
            "languages".to_owned(),
            profile["browser"]["languages"].clone(),
        );
        map.insert("hidden_fonts".to_owned(), json!(hidden));
    }
    INIT_JS.replace("__CFG__", &cfg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_names_strips_style_words() {
        assert_eq!(
            font_names("Arial Bold Italic (TrueType)"),
            ["Arial Bold Italic", "Arial Bold", "Arial"]
        );
        assert_eq!(font_names("A & B (TrueType)"), ["A", "B"]);
        assert_eq!(font_names("Yu Gothic UI"), ["Yu Gothic UI"]);
    }

    #[test]
    fn font_allowed_checks_family() {
        let allowed: BTreeSet<String> = ["segoe ui".to_owned(), "arial".to_owned()].into();
        assert!(font_allowed("Segoe UI Semibold", &allowed));
        assert!(!font_allowed("Comic Sans MS", &allowed));
    }

    #[test]
    fn speech_voices_follow_locale() {
        let voices = build_speech_voices("de-DE");
        let langs: Vec<&str> = voices
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["lang"].as_str().unwrap())
            .collect();
        assert_eq!(langs, ["de-DE", "de-DE", "en-US", "en-US", "en-US"]);
        let fallback = build_speech_voices("xx-XX");
        assert_eq!(fallback.as_array().unwrap().len(), 3);
        assert!(
            fallback
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["lang"] == "en-US")
        );
    }

    #[test]
    fn media_devices_shape() {
        let devices = build_media_devices();
        let list = devices.as_array().unwrap();
        assert_eq!(list.len(), 7);
        let kinds: Vec<&str> = list.iter().map(|d| d["kind"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "audioinput",
                "audioinput",
                "audioinput",
                "audiooutput",
                "audiooutput",
                "audiooutput",
                "videoinput"
            ]
        );
        let ids: BTreeSet<&str> = list
            .iter()
            .map(|d| d["device_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 5); // default/communications repeat
        let audio_groups: BTreeSet<&str> = list
            .iter()
            .filter(|d| d["kind"] != "videoinput")
            .map(|d| d["group_id"].as_str().unwrap())
            .collect();
        assert_eq!(audio_groups.len(), 1);
    }
}
