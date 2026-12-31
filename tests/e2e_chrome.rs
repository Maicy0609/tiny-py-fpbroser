//! Real-Chrome integration test, ported from the Python smoke test.
//!
//! Runs only with `FPBROWSER_E2E=1` (CI sets it on Windows and Linux):
//! launches the installed Chrome headless with a fake profile and checks
//! the injected fingerprint — languages, timezone, speech voices, media
//! devices, fonts, canvas and audio noise, geolocation, and (off Windows)
//! the Windows user-agent/platform the profile presents.

use serde_json::{Value, json};
use tiny_fpbrowser::browser::{BrowserSession, LaunchOptions, find_browser};
use tiny_fpbrowser::fingerprint::{hidden_fonts, installed_fonts};
use tiny_fpbrowser::profiles::build_profile;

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
fn real_chrome_fingerprint() {
    if std::env::var("FPBROWSER_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set FPBROWSER_E2E=1 to run");
        return;
    }
    let exe = find_browser().expect("Chrome/Chromium must be installed for the e2e test");
    assert!(exe.is_file(), "{}", exe.display());
    assert!(
        !installed_fonts().is_empty(),
        "no installed fonts enumerated (registry on Windows, fc-list on Linux)"
    );

    let profile = build_profile(&fake_ipinfo()).unwrap();
    let hidden = hidden_fonts(profile["browser"]["locale"].as_str().unwrap());
    let data_dir = std::env::temp_dir().join(format!("fpbrowser-e2e-{}", std::process::id()));
    let extra_args = std::env::var("FPBROWSER_CHROME_ARGS").map_or_else(
        |_| Vec::new(),
        |args| args.split_whitespace().map(str::to_owned).collect(),
    );
    let mut session = BrowserSession::launch(
        &profile,
        &exe,
        &data_dir,
        "default_public_interface_only",
        &LaunchOptions {
            headless: true,
            extra_args,
        },
    )
    .expect("Chrome should launch");
    eprintln!("browser: {}", session.product());

    // Serve the smoke page from loopback: a secure context, so media
    // devices / geolocation / fonts behave as on https sites (the Python
    // test routed https://smoke.test/ for the same reason).
    let url = serve_smoke_page();
    let state = session
        .evaluate_in_new_page(
            &url,
            r"(async () => {
              const devices = await navigator.mediaDevices.enumerateDevices();
              const canvas = document.createElement('canvas');
              canvas.width = 64;
              canvas.height = 64;
              const ctx = canvas.getContext('2d');
              ctx.fillStyle = '#123456';
              ctx.fillRect(0, 0, 64, 64);
              const first = canvas.toDataURL();
              const second = canvas.toDataURL();
              const offline = new OfflineAudioContext(1, 1024, 44100);
              const samples = offline.createBuffer(1, 1024, 44100).getChannelData(0);
              const gl = document.createElement('canvas').getContext('webgl');
              let pixels = null;
              if (gl) {
                pixels = new Uint8Array(4);
                gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
              }
              const position = await new Promise((resolve) => {
                navigator.geolocation.getCurrentPosition(
                  (p) => resolve({latitude: p.coords.latitude, longitude: p.coords.longitude}),
                  (e) => resolve({error: e.message}),
                  {timeout: 5000});
              });
              const uaData = navigator.userAgentData
                ? {platform: navigator.userAgentData.platform,
                   brands: navigator.userAgentData.brands.map(b => b.brand)}
                : null;
              return {
                languages: navigator.languages.slice(),
                language: navigator.language,
                timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
                voices: speechSynthesis.getVoices().map(v => ({name: v.name, lang: v.lang})),
                devices: devices.map(d => ({kind: d.kind, label: d.label, deviceId: d.deviceId})),
                canvasStable: first === second && first.startsWith('data:image/png'),
                audioNoisy: samples.some(v => v !== 0),
                webgl: gl !== null,
                pixels: pixels ? Array.from(pixels) : null,
                position,
                userAgent: navigator.userAgent,
                platform: navigator.platform,
                uaData,
                webdriver: navigator.webdriver,
              };
            })()",
        )
        .expect("fingerprint evaluation should succeed");

    assert_fingerprint_state(&state, &profile);

    assert_font_state(&mut session, &url, &hidden);

    session.close();
    std::fs::remove_dir_all(&data_dir).ok();
}

fn assert_font_state(session: &mut BrowserSession, url: &str, hidden: &[String]) {
    let hidden_name = hidden
        .first()
        .cloned()
        .unwrap_or_else(|| "Arial".to_owned());
    let font_state = session
        .evaluate_in_new_page(
            url,
            &format!(
                r#"(() => ({{
                  allowed: document.fonts.check('12px "Arial"'),
                  hidden: document.fonts.check('12px ' + {}),
                  size: document.fonts.size,
                }}))()"#,
                serde_json::to_string(&format!("\"{hidden_name}\"")).unwrap()
            ),
        )
        .expect("font evaluation should succeed");
    assert_eq!(font_state["allowed"], true);
    if !hidden.is_empty() {
        assert_eq!(font_state["hidden"], true, "hidden font {hidden_name}");
        assert_eq!(font_state["size"], 0);
    }
}

fn assert_fingerprint_state(state: &Value, profile: &Value) {
    assert_eq!(state["languages"], profile["browser"]["languages"]);
    assert_eq!(state["language"], profile["browser"]["locale"]);
    assert_eq!(state["timezone"], profile["browser"]["timezone_id"]);
    assert_eq!(state["voices"], profile["fingerprint"]["speech_voices"]);
    let kinds: Vec<&str> = state["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["audioinput", "audiooutput", "videoinput"]);
    assert!(
        state["devices"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["label"] == "" && d["deviceId"] == "")
    );
    assert_eq!(state["canvasStable"], true);
    assert_eq!(state["audioNoisy"], true);
    if state["webgl"] == true {
        assert_eq!(state["pixels"].as_array().unwrap().len(), 4);
    }
    assert_eq!(
        state["position"]["latitude"], 40.7128,
        "geolocation: {}",
        state["position"]
    );
    assert_eq!(state["position"]["longitude"], -74.006);
    assert_eq!(state["webdriver"], false);
    // The profile presents a stock Windows fingerprint on either OS.
    assert!(
        state["userAgent"]
            .as_str()
            .unwrap()
            .contains("Windows NT 10.0"),
        "userAgent: {}",
        state["userAgent"]
    );
    assert_eq!(state["platform"], "Win32");
    if let Some(ua_data) = state["uaData"].as_object() {
        assert_eq!(ua_data["platform"], "Windows");
    }
}

/// One-shot loopback HTTP server for the smoke page; returns its URL.
fn serve_smoke_page() -> String {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = "<html><body>smoke</body></html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    url
}
