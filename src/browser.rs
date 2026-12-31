//! Chrome discovery, WebRTC policy and the browser session.
//!
//! The session speaks CDP directly to the installed Chrome: launch with a
//! per-profile `--user-data-dir` and `--remote-debugging-port=0`, then
//! auto-attach to every target (paused) so locale, timezone, geolocation,
//! `Accept-Language` and the fingerprint init script are in place before
//! any page script runs — the same guarantees Playwright gave the Python
//! version, without Playwright.

use crate::cdp::Cdp;
use crate::config::{IPINFO_URL, WEBRTC_POLICY_DIRECT, WEBRTC_POLICY_PROXIED};
use crate::console::{Key, confirm, info, is_closing, ok, poll_key, warn};
use crate::dnscheck::{describe, query_probe};
use crate::fingerprint::{build_init_script, hidden_fonts};
use crate::platform;
use crate::profiles::mask_ip;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Find the installed Chrome/Chromium.
///
/// `$FPBROWSER_CHROME` wins when set. On Linux the well-known install
/// locations come before `PATH`, which covers the Arch AUR `google-chrome`
/// package (`/opt/google/chrome/chrome`, also linked as
/// `google-chrome-stable`) as well as distro Chromium.
///
/// # Errors
/// When no Chrome/Chromium installation is found.
pub fn find_browser() -> crate::Res<PathBuf> {
    if let Some(exe) = std::env::var_os("FPBROWSER_CHROME") {
        let exe = PathBuf::from(exe);
        if platform::is_executable(&exe) {
            return Ok(exe);
        }
        return Err(format!(
            "FPBROWSER_CHROME is not an executable file: {}",
            exe.display()
        ));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        use crate::platform::registry::{HKCU, HKLM, string_value};
        for root in [HKCU, HKLM] {
            if let Some(path) = string_value(
                root,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe",
                "",
            ) {
                candidates.push(PathBuf::from(path));
            }
        }
        for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                for vendor in [r"Google\Chrome", "Chromium"] {
                    candidates.push(
                        PathBuf::from(&base)
                            .join(vendor)
                            .join(r"Application\chrome.exe"),
                    );
                }
            }
        }
        for name in ["chrome.exe", "chromium.exe"] {
            if let Some(found) = platform::which(name) {
                candidates.push(found);
            }
        }
    }
    #[cfg(unix)]
    {
        for path in [
            "/opt/google/chrome/chrome", // official package + Arch AUR google-chrome
            "/opt/google/chrome-beta/chrome",
            "/opt/google/chrome-unstable/chrome",
            "/usr/lib/chromium/chromium",
            "/usr/lib64/chromium/chromium",
            "/usr/lib/chromium-browser/chromium-browser",
            "/snap/bin/chromium",
        ] {
            candidates.push(PathBuf::from(path));
        }
        for name in [
            "google-chrome-stable",
            "google-chrome",
            "google-chrome-beta",
            "google-chrome-unstable",
            "chromium",
            "chromium-browser",
        ] {
            if let Some(found) = platform::which(name) {
                candidates.push(found);
            }
        }
    }
    candidates
        .into_iter()
        .find(|candidate| platform::is_executable(candidate))
        .ok_or_else(|| {
            "No Chrome or Chromium installation found. \
             Set FPBROWSER_CHROME to the browser executable."
                .to_owned()
        })
}

/// `Accept-Language` header value for the profile's language list.
#[must_use]
pub fn accept_language(languages: &[String]) -> String {
    languages
        .iter()
        .enumerate()
        .map(|(i, lang)| {
            if i == 0 {
                lang.clone()
            } else {
                let tenths = 10usize.saturating_sub(i);
                format!("{lang};q={}.{}", tenths / 10, tenths % 10)
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Proxy in effect for this user (environment, or Windows system settings).
#[must_use]
pub fn system_proxy() -> Option<String> {
    for var in [
        "https_proxy",
        "HTTPS_PROXY",
        "http_proxy",
        "HTTP_PROXY",
        "all_proxy",
        "ALL_PROXY",
    ] {
        if let Ok(value) = std::env::var(var)
            && !value.is_empty()
        {
            return Some(value);
        }
    }
    #[cfg(windows)]
    {
        use crate::platform::registry::{HKCU, dword_value, string_value};
        const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
        if dword_value(HKCU, SETTINGS, "ProxyEnable") == Some(1)
            && let Some(server) = string_value(HKCU, SETTINGS, "ProxyServer")
            && !server.is_empty()
        {
            return Some(parse_proxy_server(&server));
        }
    }
    None
}

/// Windows `ProxyServer` is either `host:port` or per-protocol
/// `http=host:port;https=host:port`.
#[cfg(windows)]
fn parse_proxy_server(server: &str) -> String {
    let pick = |want: &str| {
        server.split(';').find_map(|part| {
            let (proto, value) = part.split_once('=')?;
            (proto.eq_ignore_ascii_case(want)).then(|| value.to_owned())
        })
    };
    let value = pick("https")
        .or_else(|| pick("http"))
        .unwrap_or_else(|| server.to_owned());
    if value.contains("://") {
        value
    } else {
        format!("http://{value}")
    }
}

/// PAC script URL from the Windows Internet Settings, if configured.
#[must_use]
#[cfg_attr(not(windows), allow(clippy::missing_const_for_fn))]
pub fn system_pac() -> Option<String> {
    #[cfg(windows)]
    {
        crate::platform::registry::string_value(
            crate::platform::registry::HKCU,
            r"Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            "AutoConfigURL",
        )
        .filter(|url| !url.is_empty())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// WebRTC IP-handling policy decision, split from the prompt for testing.
#[must_use]
pub const fn webrtc_policy_for(
    proxy: Option<&str>,
    pac: Option<&str>,
    direct: bool,
) -> &'static str {
    if proxy.is_some() || pac.is_some() || !direct {
        WEBRTC_POLICY_PROXIED
    } else {
        WEBRTC_POLICY_DIRECT
    }
}

/// WebRTC IP-handling policy: keep UDP inside the proxy whenever one may be
/// in use. This never redirects traffic — Chrome follows the system proxy
/// settings on its own; this only decides how tightly WebRTC has to hold on
/// to the exit IP, so STUN cannot reveal the real address behind a proxy.
fn webrtc_policy(proxy: Option<&str>, pac: Option<&str>) -> &'static str {
    if proxy.is_some() || pac.is_some() {
        let mut kinds = Vec::new();
        if let Some(proxy) = proxy {
            let scheme = proxy.split("://").next().unwrap_or("http");
            kinds.push(format!("manual ({scheme})"));
        }
        if pac.is_some() {
            kinds.push("PAC script".to_owned());
        }
        info(&format!(
            "System proxy detected: {}. WebRTC UDP is restricted to the proxy.",
            kinds.join(" + ")
        ));
        return WEBRTC_POLICY_PROXIED;
    }
    // VPN/TUN and app-level proxies are invisible here, so ask instead of guessing.
    if confirm("No system proxy detected. Is this connection direct (no VPN or other proxy)?") {
        info("Direct connection: WebRTC limited to the public interface, local IPs hidden.");
        webrtc_policy_for(None, None, true)
    } else {
        warn(
            "Assuming a proxy or VPN may be in use: WebRTC UDP is restricted (WebRTC calls may not connect).",
        );
        webrtc_policy_for(None, None, false)
    }
}

/// How to launch Chrome.
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// Headless (tests); the interactive tool always shows the window.
    pub headless: bool,
    /// Extra Chrome flags, e.g. `--no-sandbox` in containers/CI.
    pub extra_args: Vec<String>,
}

/// Everything applied to each new target before its scripts run.
struct TargetSetup {
    init_script: String,
    locale: String,
    timezone_id: String,
    geolocation: Value,
    accept_language: String,
    /// Windows user-agent override, only off Windows: the profile presents
    /// a stock Windows fingerprint (fonts, voices, devices), so on Linux
    /// the UA/platform must agree or the mismatch itself is a fingerprint.
    user_agent: Option<Value>,
}

/// A running Chrome with the profile applied.
pub struct BrowserSession {
    child: Child,
    cdp: Cdp,
    setup: TargetSetup,
    sessions: HashMap<String, String>, // targetId -> sessionId
    applied: HashSet<String>,          // sessionIds already set up
    product: String,
}

fn build_setup(profile: &Value) -> TargetSetup {
    let browser = &profile["browser"];
    let locale = browser["locale"].as_str().unwrap_or("en-US").to_owned();
    let languages: Vec<String> = browser["languages"].as_array().map_or_else(
        || vec![locale.clone()],
        |list| {
            list.iter()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect()
        },
    );
    let hidden = hidden_fonts(&locale);
    info(&format!(
        "Fonts: hiding {} installed fonts that a stock {locale} Windows lacks.",
        hidden.len()
    ));
    TargetSetup {
        init_script: build_init_script(profile, &hidden),
        timezone_id: browser["timezone_id"].as_str().unwrap_or("UTC").to_owned(),
        accept_language: accept_language(&languages),
        geolocation: browser["geolocation"].clone(),
        locale,
        user_agent: None, // filled in once Chrome reports its version
    }
}

fn spawn_chrome(
    exe: &Path,
    data_dir: &Path,
    locale: &str,
    policy: &str,
    options: &LaunchOptions,
) -> crate::Res<Child> {
    let mut command = Command::new(exe);
    command
        .arg(format!("--user-data-dir={}", data_dir.display()))
        .arg("--remote-debugging-port=0")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--lang={locale}"))
        .arg(format!("--force-webrtc-ip-handling-policy={policy}"))
        .arg("--disable-blink-features=AutomationControlled")
        .arg("--use-fake-device-for-media-stream")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if options.headless {
        command.arg("--headless=new");
    } else {
        command.arg("--start-maximized");
    }
    // Extensions stay enabled: unlike Playwright's defaults there is no
    // --disable-extensions / --enable-automation here, so the Web Store
    // and chrome://extensions work as in a regular Chrome.
    command.args(&options.extra_args);
    command.arg("about:blank");
    command
        .spawn()
        .map_err(|exc| format!("Browser failed to start: {exc}"))
}

impl BrowserSession {
    /// Launch `exe` with `data_dir` as its user-data dir and apply the
    /// profile (locale, timezone, geolocation, headers, init script).
    ///
    /// # Errors
    /// When Chrome fails to start or the `DevTools` connection fails.
    pub fn launch(
        profile: &Value,
        exe: &Path,
        data_dir: &Path,
        policy: &str,
        options: &LaunchOptions,
    ) -> crate::Res<Self> {
        let setup = build_setup(profile);

        std::fs::create_dir_all(data_dir)
            .map_err(|exc| format!("could not create {}: {exc}", data_dir.display()))?;
        let port_file = data_dir.join("DevToolsActivePort");
        if let Some(port) = read_devtools_port(&port_file)
            && devtools_alive(port)
        {
            return Err("Browser failed to start (profile already running?): \
                 DevTools port of the previous instance still answers"
                .to_owned());
        }
        std::fs::remove_file(&port_file).ok();

        let mut child = spawn_chrome(exe, data_dir, &setup.locale, policy, options)?;

        let ws_url = wait_devtools_url(&mut child, &port_file)?;
        let mut cdp = Cdp::connect(&ws_url)?;
        let version = cdp.call(None, "Browser.getVersion", json!({}))?;
        let product = version["product"].as_str().unwrap_or("Chrome").to_owned();
        let mut session = Self {
            child,
            cdp,
            setup,
            sessions: HashMap::new(),
            applied: HashSet::new(),
            product,
        };
        session.setup.user_agent = windows_user_agent(&session.product);
        // Geolocation permission for the profile's coordinates, as
        // Playwright granted it to the whole context.
        if session
            .cdp
            .call(
                None,
                "Browser.grantPermissions",
                json!({"permissions": ["geolocation"], "origin": "*"}),
            )
            .is_err()
        {
            session
                .cdp
                .call(
                    None,
                    "Browser.grantPermissions",
                    json!({"permissions": ["geolocation"]}),
                )
                .ok();
        }
        session.cdp.call(
            None,
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
        )?;
        // Apply to the initial page too; auto-attach covers everything new.
        // Pump first so the initial target's auto-attach is processed and
        // it is not attached (and set up) a second time below.
        session.pump(Duration::from_millis(500))?;
        let targets = session.cdp.call(None, "Target.getTargets", json!({}))?;
        if let Some(list) = targets["targetInfos"].as_array() {
            for target in list {
                if target["type"] == "page"
                    && let Some(target_id) = target["targetId"].as_str()
                    && !session.sessions.contains_key(target_id)
                {
                    let attached = session.cdp.call(
                        None,
                        "Target.attachToTarget",
                        json!({"targetId": target_id, "flatten": true}),
                    )?;
                    if let Some(session_id) = attached["sessionId"].as_str() {
                        session
                            .sessions
                            .insert(target_id.to_owned(), session_id.to_owned());
                        session.apply_setup(session_id, "page")?;
                    }
                }
            }
        }
        session.pump(Duration::ZERO)?;
        Ok(session)
    }

    /// Chrome's product string, e.g. `Chrome/159.0.8154.112`.
    #[must_use]
    pub fn product(&self) -> &str {
        &self.product
    }

    fn apply_setup(&mut self, session_id: &str, target_type: &str) -> crate::Res<()> {
        // Setting up twice would stack the init script (double noise) and
        // Chrome rejects a second locale override.
        if !self.applied.insert(session_id.to_owned()) {
            return Ok(());
        }
        let setup = &self.setup;
        let mut first_error: Option<String> = None;
        let mut call = |cdp: &mut Cdp, method: &str, params: Value| {
            if let Err(exc) = cdp.call(Some(session_id), method, params)
                && first_error.is_none()
            {
                first_error = Some(exc);
            }
        };
        call(&mut self.cdp, "Page.enable", json!({}));
        call(&mut self.cdp, "Network.enable", json!({}));
        call(
            &mut self.cdp,
            "Network.setExtraHTTPHeaders",
            json!({"headers": {"Accept-Language": setup.accept_language}}),
        );
        call(
            &mut self.cdp,
            "Emulation.setLocaleOverride",
            json!({"locale": setup.locale}),
        );
        call(
            &mut self.cdp,
            "Emulation.setTimezoneOverride",
            json!({"timezoneId": setup.timezone_id}),
        );
        call(
            &mut self.cdp,
            "Emulation.setGeolocationOverride",
            setup.geolocation.clone(),
        );
        if let Some(ua) = &setup.user_agent {
            call(&mut self.cdp, "Emulation.setUserAgentOverride", ua.clone());
        }
        call(
            &mut self.cdp,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": setup.init_script}),
        );
        // Iframes/workers legitimately reject some of these; a page must not.
        if target_type == "page"
            && let Some(exc) = first_error
        {
            return Err(exc);
        }
        Ok(())
    }

    /// Process pending CDP events for up to `timeout`, applying the profile
    /// setup to newly attached targets before resuming them.
    ///
    /// # Errors
    /// When the `DevTools` connection drops.
    pub fn pump(&mut self, timeout: Duration) -> crate::Res<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Some(event) = self.cdp.next_event(remaining)? else {
                return Ok(());
            };
            self.handle_event(&event);
            if timeout.is_zero() {
                // Drain what is already queued, then stop.
                if self.cdp.next_event(Duration::ZERO)?.is_none() {
                    return Ok(());
                }
            }
        }
    }

    fn handle_event(&mut self, event: &Value) {
        match event["method"].as_str() {
            Some("Target.attachedToTarget") => {
                let params = &event["params"];
                let (Some(session_id), Some(target)) = (
                    params["sessionId"].as_str(),
                    params["targetInfo"].as_object(),
                ) else {
                    return;
                };
                let target_id = target["targetId"].as_str().unwrap_or("").to_owned();
                let target_type = target["type"].as_str().unwrap_or("").to_owned();
                self.sessions.insert(target_id, session_id.to_owned());
                if matches!(target_type.as_str(), "page" | "iframe")
                    && let Err(exc) = self.apply_setup(session_id, &target_type)
                {
                    warn(&format!("Could not apply fingerprint to a new tab: {exc}"));
                }
                if params["waitingForDebugger"].as_bool() == Some(true) {
                    self.cdp
                        .call(
                            Some(session_id),
                            "Runtime.runIfWaitingForDebugger",
                            json!({}),
                        )
                        .ok();
                }
            }
            Some("Target.detachedFromTarget") => {
                if let Some(session_id) = event["params"]["sessionId"].as_str() {
                    self.sessions.retain(|_, s| s != session_id);
                    self.applied.remove(session_id);
                }
            }
            _ => {}
        }
    }

    /// Open `url` in a new tab, evaluate `expression` (awaiting promises),
    /// close the tab and return the value.
    ///
    /// # Errors
    /// On navigation/evaluation failure or timeout.
    pub fn evaluate_in_new_page(&mut self, url: &str, expression: &str) -> crate::Res<Value> {
        let created = self
            .cdp
            .call(None, "Target.createTarget", json!({"url": "about:blank"}))?;
        let target_id = created["targetId"]
            .as_str()
            .ok_or("Chrome did not create a tab")?
            .to_owned();
        let result = self.evaluate_in_target(&target_id, url, expression);
        self.cdp
            .call(None, "Target.closeTarget", json!({"targetId": target_id}))
            .ok();
        result
    }

    fn evaluate_in_target(
        &mut self,
        target_id: &str,
        url: &str,
        expression: &str,
    ) -> crate::Res<Value> {
        // Wait for auto-attach to apply the setup and hand us the session.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.sessions.contains_key(target_id) {
            if Instant::now() > deadline {
                return Err("timed out waiting for the new tab".to_owned());
            }
            self.pump(Duration::from_millis(200))?;
        }
        let session_id = self.sessions[target_id].clone();
        self.cdp
            .call(Some(&session_id), "Page.navigate", json!({"url": url}))?;
        // Wait for the load event of this session.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if Instant::now() > deadline {
                return Err(format!("timed out loading {url}"));
            }
            let Some(event) = self.cdp.next_event(Duration::from_millis(200))? else {
                continue;
            };
            let is_load = event["method"] == "Page.loadEventFired"
                && event["sessionId"].as_str() == Some(session_id.as_str());
            self.handle_event(&event);
            if is_load {
                break;
            }
        }
        let evaluated = self.cdp.call(
            Some(&session_id),
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
            }),
        )?;
        if let Some(exception) = evaluated.get("exceptionDetails") {
            return Err(format!(
                "page evaluation failed: {}",
                exception["exception"]["description"]
                    .as_str()
                    .or_else(|| exception["text"].as_str())
                    .unwrap_or("unknown")
            ));
        }
        Ok(evaluated["result"]["value"].clone())
    }

    /// True once the Chrome process has exited (window closed by the user).
    pub fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Close Chrome gracefully (flushes cookies), killing it if it hangs.
    pub fn close(&mut self) {
        self.cdp.call(None, "Browser.close", json!({})).ok();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.has_exited() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn read_devtools_port(port_file: &Path) -> Option<u16> {
    std::fs::read_to_string(port_file)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

fn devtools_alive(port: u16) -> bool {
    use std::io::{Read as _, Write as _};
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(
        &([127, 0, 0, 1], port).into(),
        Duration::from_millis(300),
    ) else {
        return false;
    };
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .ok();
    if stream
        .write_all(b"GET /json/version HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    stream
        .read(&mut buf)
        .is_ok_and(|n| String::from_utf8_lossy(&buf[..n]).contains("200"))
}

fn wait_devtools_url(child: &mut Child, port_file: &Path) -> crate::Res<String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(text) = std::fs::read_to_string(port_file) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next())
                && !port.trim().is_empty()
                && !path.trim().is_empty()
            {
                return Ok(format!("ws://127.0.0.1:{}{}", port.trim(), path.trim()));
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "Browser failed to start (profile already running?): Chrome exited with {status}"
            ));
        }
        if Instant::now() > deadline {
            child.kill().ok();
            return Err("Browser failed to start (profile already running?): \
                 no DevTools port after 15s"
                .to_owned());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Windows UA + client-hints metadata derived from the real Chrome version,
/// for non-Windows hosts. `None` on Windows, where the native UA already
/// agrees with the fingerprint.
#[allow(clippy::unnecessary_wraps)] // None on Windows, Some elsewhere
#[cfg_attr(windows, allow(clippy::missing_const_for_fn))]
fn windows_user_agent(product: &str) -> Option<Value> {
    #[cfg(windows)]
    {
        let _ = product;
        None
    }
    #[cfg(not(windows))]
    {
        let full = product.split('/').nth(1).unwrap_or("0.0.0.0");
        let major = full.split('.').next().unwrap_or("0");
        let brands = json!([
            {"brand": "Chromium", "version": major},
            {"brand": "Google Chrome", "version": major},
            {"brand": "Not.A/Brand", "version": "24"},
        ]);
        let full_brands = json!([
            {"brand": "Chromium", "version": full},
            {"brand": "Google Chrome", "version": full},
            {"brand": "Not.A/Brand", "version": "24.0.0.0"},
        ]);
        Some(json!({
            "userAgent": format!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/{full} Safari/537.36"
            ),
            "platform": "Win32",
            "userAgentMetadata": {
                "brands": brands,
                "fullVersionList": full_brands,
                "fullVersion": full,
                "platform": "Windows",
                "platformVersion": "15.0.0",
                "architecture": "x86",
                "model": "",
                "mobile": false,
                "bitness": "64",
                "wow64": false,
            },
        }))
    }
}

/// Ask ipinfo.io through the browser itself, so PAC, VPN and TUN exits are
/// seen as well.
fn check_exit(session: &mut BrowserSession, profile: &Value) {
    let seen = session
        .evaluate_in_new_page(IPINFO_URL, "document.body.innerText")
        .and_then(|text| {
            text.as_str()
                .ok_or_else(|| "empty response".to_owned())
                .and_then(|t| serde_json::from_str::<Value>(t).map_err(|e| e.to_string()))
        });
    let seen = match seen {
        Ok(seen) => seen,
        Err(exc) => {
            warn(&format!("Could not verify the browser's exit IP: {exc}"));
            return;
        }
    };
    let country = profile["network"]["country"].as_str().unwrap_or("");
    let timezone = profile["browser"]["timezone_id"].as_str().unwrap_or("");
    if seen["country"].as_str() != Some(country) || seen["timezone"].as_str() != Some(timezone) {
        warn(&format!(
            "Browser exit is {} ({}, {}) but the profile expects ({country}, {timezone}).",
            mask_ip(seen["ip"].as_str().unwrap_or("")),
            seen["country"].as_str().unwrap_or("?"),
            seen["timezone"].as_str().unwrap_or("?"),
        ));
        warn("Use a matching proxy, or create a new profile.");
    } else {
        ok("Browser exit matches the profile region.");
    }
}

/// Report which resolver the outside world sees, and warn about leaks.
fn check_dns() {
    let result = query_probe();
    if result.resolver.is_none() && result.raw.contains("failed") {
        warn(&format!("Could not check the DNS path: {}", result.raw));
        return;
    }
    if result.leaked() {
        warn(&format!("DNS leak: {}", describe(&result)));
        warn(
            "The resolver disclosed your real network. Point the proxy client's DNS \
             upstream at the proxy (mihomo: bind nameserver with '#<node>'), or the \
             profile's region is not consistent across DNS and HTTP.",
        );
    } else if result.resolved_remotely() {
        ok(&format!("DNS path is clean: {}", describe(&result)));
    } else {
        warn(&format!(
            "DNS resolved by a local resolver: {}",
            describe(&result)
        ));
        warn("No client subnet was attached, but confirm the resolver leaves through the proxy.");
    }
}

/// Run the browser for `profile` until Ctrl+C (confirmed), console close,
/// or the window is closed.
///
/// # Errors
/// When Chrome fails to start.
pub fn run_browser(profile: &Value, exe: &Path, data_root: &Path) -> crate::Res<()> {
    let name = profile["name"].as_str().unwrap_or("profile");
    let data_dir = data_root.join(name);
    let policy = webrtc_policy(system_proxy().as_deref(), system_pac().as_deref());
    let extra_args = std::env::var("FPBROWSER_CHROME_ARGS").map_or_else(
        |_| Vec::new(),
        |args| args.split_whitespace().map(str::to_owned).collect(),
    );
    let mut session = BrowserSession::launch(
        profile,
        exe,
        &data_dir,
        policy,
        &LaunchOptions {
            headless: false,
            extra_args,
        },
    )?;
    ok(&format!(
        "Browser started, profile data: {}",
        data_dir.display()
    ));
    check_exit(&mut session, profile);
    check_dns();
    info("Press Ctrl+C in this console to close the browser and exit.");
    loop {
        if is_closing() {
            break;
        }
        if poll_key() == Some(Key::CtrlC) && confirm("Close the browser and exit?") {
            break;
        }
        if session.has_exited() {
            info("Browser was closed.");
            return Ok(());
        }
        // Pump events (new tabs get the fingerprint) in short slices so
        // Ctrl+C and window close stay responsive.
        if session.pump(Duration::from_millis(200)).is_err() {
            if session.has_exited() {
                info("Browser was closed.");
                return Ok(());
            }
            break;
        }
    }
    session.close(); // graceful close flushes cookies to disk
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_language_qualities() {
        assert_eq!(
            accept_language(&["de-DE".into(), "de".into(), "en-US".into()]),
            "de-DE,de;q=0.9,en-US;q=0.8"
        );
        assert_eq!(accept_language(&["en-US".into()]), "en-US");
    }

    #[test]
    fn webrtc_policy_decisions() {
        assert_eq!(webrtc_policy_for(None, None, true), WEBRTC_POLICY_DIRECT);
        assert_eq!(
            webrtc_policy_for(Some("http://127.0.0.1:8080"), None, true),
            WEBRTC_POLICY_PROXIED
        );
        assert_eq!(
            webrtc_policy_for(None, Some("http://pac/proxy.pac"), true),
            WEBRTC_POLICY_PROXIED
        );
        assert_eq!(webrtc_policy_for(None, None, false), WEBRTC_POLICY_PROXIED);
    }
}
