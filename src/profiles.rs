//! Browser profile creation, upgrade, storage and selection.
//!
//! A profile is a plain JSON object, exactly as the Python version wrote
//! it, so existing `profiles/*.json` files work unchanged.

use crate::config::{IPINFO_URL, REQUIRED_KEYS, country_locale};
use crate::console::{info, ok, read_line, warn};
use crate::fingerprint::{build_media_devices, build_speech_voices};
use crate::platform;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Hide the host part of an IP for display and storage (idempotent).
#[must_use]
pub fn mask_ip(ip: &str) -> String {
    if ip.contains(':') {
        let head: Vec<&str> = ip.split(':').take(2).collect();
        format!("{}:*", head.join(":"))
    } else {
        let head: Vec<&str> = ip.split('.').take(2).collect();
        format!("{}.*.*", head.join("."))
    }
}

/// File/directory-safe name: only letters, digits, '.', '_' and '-'.
#[must_use]
pub fn safe_name(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_dash = true; // also trims leading dashes
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
            out.push(c);
            last_dash = false;
        } else if c == '-' || !last_dash {
            if !last_dash {
                out.push('-');
            }
            last_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn str_field<'a>(value: &'a Value, key: &str) -> crate::Res<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("profile field {key:?} is missing or not a string"))
}

/// Query ipinfo.io for the current exit IP. The request goes through the
/// system proxy when one is configured (environment, or the Windows
/// registry), so the answer is the exit the browser will use.
///
/// # Errors
/// When the request fails or the response lacks the needed fields.
pub fn fetch_ip_info() -> crate::Res<Value> {
    // ureq is built without a TLS provider; install ring's once. Ring has
    // no post-quantum key exchange (hence the deprecation), which does not
    // matter for an ipinfo lookup and avoids aws-lc's Windows build tools.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    // Verify against the OS certificate store, like Python's urllib did,
    // so a proxy with a locally installed CA still works.
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(IPINFO_URL)
        .header("Accept", "application/json")
        .call()
        .map_err(|exc| format!("ipinfo.io request failed: {exc}"))?;
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|exc| format!("ipinfo.io request failed: {exc}"))?;
    let data: Value =
        serde_json::from_str(&text).map_err(|exc| format!("ipinfo.io request failed: {exc}"))?;
    let missing: Vec<&str> = ["ip", "country", "timezone", "loc"]
        .into_iter()
        .filter(|k| data.get(*k).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "ipinfo.io response lacks fields: {}",
            missing.join(", ")
        ));
    }
    Ok(data)
}

/// Build a fresh profile from an ipinfo response.
///
/// # Errors
/// When the response fields are malformed.
pub fn build_profile(ipinfo: &Value) -> crate::Res<Value> {
    let country = str_field(ipinfo, "country")?;
    let locale = country_locale(country).unwrap_or("en-US");
    let base = locale.split('-').next().unwrap_or(locale);
    let mut languages = vec![locale.to_owned(), base.to_owned()];
    if base != "en" {
        languages.push("en-US".to_owned());
        languages.push("en".to_owned());
    }
    let loc = str_field(ipinfo, "loc")?;
    let (lat, lon) = loc
        .split_once(',')
        .ok_or_else(|| format!("ipinfo.io loc is malformed: {loc:?}"))?;
    let latitude: f64 = lat
        .trim()
        .parse()
        .map_err(|_| format!("ipinfo.io loc is malformed: {loc:?}"))?;
    let longitude: f64 = lon
        .trim()
        .parse()
        .map_err(|_| format!("ipinfo.io loc is malformed: {loc:?}"))?;
    let timezone = str_field(ipinfo, "timezone")?;
    Ok(json!({
        "name": safe_name(&format!("{country}-{timezone}-{}", platform::token_hex(3))),
        "created_at": platform::local_iso_now(),
        "network": {
            "ip": mask_ip(str_field(ipinfo, "ip")?),
            "city": ipinfo["city"].as_str().unwrap_or(""),
            "region": ipinfo["region"].as_str().unwrap_or(""),
            "country": country,
            "org": ipinfo["org"].as_str().unwrap_or(""),
        },
        "browser": {
            "timezone_id": timezone,
            "locale": locale,
            "languages": languages,
            "geolocation": {"latitude": latitude, "longitude": longitude, "accuracy": 100},
        },
        "fingerprint": {
            "canvas_seed": platform::random_u32(),
            "audio_seed": platform::random_u32(),
            "media_devices": build_media_devices(),
            "speech_voices": build_speech_voices(locale),
        },
    }))
}

/// Write a profile JSON file (pretty-printed, trailing newline).
///
/// # Errors
/// When the file cannot be written.
pub fn save_profile(path: &Path, profile: &Value) -> crate::Res<()> {
    let text = serde_json::to_string_pretty(profile).map_err(|e| e.to_string())?;
    std::fs::write(path, format!("{text}\n"))
        .map_err(|exc| format!("could not write {}: {exc}", path.display()))
}

/// Fill fingerprint fields added after the profile was created, and save.
///
/// # Errors
/// When the upgraded profile cannot be written back.
pub fn upgrade_profile(path: &Path, profile: &mut Value) -> crate::Res<()> {
    let locale = profile["browser"]["locale"]
        .as_str()
        .unwrap_or("en-US")
        .to_owned();
    let defaults: [(&str, Value); 4] = [
        ("canvas_seed", json!(platform::random_u32())),
        ("audio_seed", json!(platform::random_u32())),
        ("media_devices", build_media_devices()),
        ("speech_voices", build_speech_voices(&locale)),
    ];
    let mut missing = Vec::new();
    if let Value::Object(fingerprint) = &mut profile["fingerprint"] {
        for (key, value) in defaults {
            if !fingerprint.contains_key(key) {
                fingerprint.insert(key.to_owned(), value);
                missing.push(key);
            }
        }
    }
    if !missing.is_empty() {
        save_profile(path, profile)?;
        info(&format!(
            "Profile upgraded with new fingerprint fields: {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

/// Create a profile from the current exit IP and save it in `dir`.
///
/// # Errors
/// When ipinfo cannot be reached or the file cannot be written.
pub fn create_profile(dir: &Path) -> crate::Res<(PathBuf, Value)> {
    info("Querying ipinfo.io for the current exit IP ...");
    let ipinfo = fetch_ip_info()?;
    info(&format!(
        "Exit IP {}: {}, {}, {}, timezone {}",
        mask_ip(ipinfo["ip"].as_str().unwrap_or("")),
        ipinfo["city"].as_str().unwrap_or("?"),
        ipinfo["region"].as_str().unwrap_or("?"),
        ipinfo["country"].as_str().unwrap_or("?"),
        ipinfo["timezone"].as_str().unwrap_or("?"),
    ));
    let profile = build_profile(&ipinfo)?;
    std::fs::create_dir_all(dir)
        .map_err(|exc| format!("could not create {}: {exc}", dir.display()))?;
    let path = dir.join(format!(
        "{}.json",
        profile["name"].as_str().unwrap_or("profile")
    ));
    save_profile(&path, &profile)?;
    ok(&format!("Profile saved: {}", path.display()));
    Ok((path, profile))
}

/// Valid profiles in `dir`, sorted by file name; invalid files are skipped
/// with a warning, as in the Python version.
#[must_use]
pub fn list_profiles(dir: &Path) -> Vec<(PathBuf, Value)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
                .collect()
        },
    );
    paths.sort();
    let mut profiles = Vec::new();
    for path in paths {
        let parsed = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let valid = parsed
            .as_ref()
            .is_some_and(|p| p.is_object() && REQUIRED_KEYS.iter().all(|k| p.get(*k).is_some()));
        match parsed {
            Some(profile) if valid => profiles.push((path, profile)),
            _ => warn(&format!(
                "Skipping invalid profile file: {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
    }
    profiles
}

/// Interactive profile selection. `Ok(None)` means the user quit.
///
/// # Errors
/// When creating a new profile fails.
pub fn choose_profile(dir: &Path) -> crate::Res<Option<(PathBuf, Value)>> {
    loop {
        let profiles = list_profiles(dir);
        info("Select a browser profile:");
        for (i, (_, p)) in profiles.iter().enumerate() {
            let net = &p["network"];
            println!(
                "  {}. {}  {}  {}, {}  {}  created {}",
                i + 1,
                p["name"].as_str().unwrap_or("?"),
                mask_ip(net["ip"].as_str().unwrap_or("")),
                net["city"].as_str().unwrap_or("?"),
                net["country"].as_str().unwrap_or("?"),
                p["browser"]["timezone_id"].as_str().unwrap_or("?"),
                p["created_at"].as_str().unwrap_or("?"),
            );
        }
        println!("  n. Create a new profile from the current exit IP");
        println!("  q. Quit");
        let Some(answer) = read_line("> ") else {
            return Ok(None);
        };
        let answer = answer.to_lowercase();
        if answer == "q" {
            return Ok(None);
        }
        if answer == "n" {
            return create_profile(dir).map(Some);
        }
        if let Ok(n) = answer.parse::<usize>()
            && (1..=profiles.len()).contains(&n)
        {
            return Ok(profiles.get(n - 1).cloned());
        }
        warn("Invalid choice.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_ipinfo() -> Value {
        json!({
            "ip": "203.0.113.42",
            "country": "US",
            "timezone": "America/New_York",
            "loc": "40.7128,-74.0060",
            "city": "New York",
            "region": "NY",
            "org": "AS64500 Example",
        })
    }

    #[test]
    fn mask_ip_hides_host_part() {
        assert_eq!(mask_ip("203.0.113.42"), "203.0.*.*");
        assert_eq!(mask_ip("2001:db8:1234::1"), "2001:db8:*");
        assert_eq!(mask_ip(&mask_ip("203.0.113.42")), "203.0.*.*");
    }

    #[test]
    fn safe_name_sanitizes() {
        assert_eq!(safe_name("US-New York/1"), "US-New-York-1");
        assert_eq!(safe_name("--"), "");
        assert_eq!(
            safe_name("US-America/New_York-abc123"),
            "US-America-New_York-abc123"
        );
    }

    #[test]
    fn build_profile_from_ipinfo() {
        let profile = build_profile(&fake_ipinfo()).unwrap();
        assert_eq!(profile["network"]["ip"], "203.0.*.*");
        assert_eq!(profile["network"]["country"], "US");
        assert_eq!(profile["browser"]["locale"], "en-US");
        assert_eq!(profile["browser"]["languages"], json!(["en-US", "en"]));
        assert_eq!(profile["browser"]["timezone_id"], "America/New_York");
        assert_eq!(
            profile["browser"]["geolocation"],
            json!({"latitude": 40.7128, "longitude": -74.006, "accuracy": 100})
        );
        assert!(profile["fingerprint"]["canvas_seed"].is_u64());
        assert_eq!(
            profile["fingerprint"]["media_devices"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        // created_at is ISO 8601 with offset, e.g. 2026-12-31T09:53:48-05:00
        let created = profile["created_at"].as_str().unwrap();
        assert_eq!(created.len(), 25, "{created}");
        assert_eq!(&created[10..11], "T");
    }

    #[test]
    fn build_profile_non_english_languages() {
        let mut ipinfo = fake_ipinfo();
        ipinfo["country"] = json!("DE");
        ipinfo["timezone"] = json!("Europe/Berlin");
        let profile = build_profile(&ipinfo).unwrap();
        assert_eq!(profile["browser"]["locale"], "de-DE");
        assert_eq!(
            profile["browser"]["languages"],
            json!(["de-DE", "de", "en-US", "en"])
        );
    }

    #[test]
    fn save_and_upgrade_profile() {
        let dir = std::env::temp_dir().join(format!("fpbrowser-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profile.json");
        let profile = build_profile(&fake_ipinfo()).unwrap();
        save_profile(&path, &profile).unwrap();
        let loaded: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded, profile);

        let mut old = loaded;
        for key in ["media_devices", "audio_seed", "speech_voices"] {
            old["fingerprint"].as_object_mut().unwrap().remove(key);
        }
        save_profile(&path, &old).unwrap();
        upgrade_profile(&path, &mut old).unwrap();
        let upgraded: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            upgraded["fingerprint"]["media_devices"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        assert!(upgraded["fingerprint"]["audio_seed"].is_u64());
        assert_ne!(
            upgraded["fingerprint"]["speech_voices"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn list_profiles_skips_invalid_files() {
        let dir = std::env::temp_dir().join(format!("fpbrowser-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let valid = build_profile(&fake_ipinfo()).unwrap();
        save_profile(&dir.join("valid.json"), &valid).unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        std::fs::write(dir.join("incomplete.json"), "{\"name\": \"x\"}").unwrap();
        let listed = list_profiles(&dir);
        let names: Vec<String> = listed
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["valid.json"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
