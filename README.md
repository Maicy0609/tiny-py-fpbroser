# tiny-py-fpbroser

A minimal fingerprint browser launcher for Windows and Linux, in Rust. It
drives an installed Chrome/Chromium over the DevTools protocol (CDP)
directly — no Python, no Playwright, no downloaded browser — and keeps each
profile's cookies, storage and generated fingerprint in a separate
directory.

This is a rewrite of the original Python version (Windows-only, Playwright).
Profiles are interchangeable: the same `profiles/<name>.json` and
`data/<name>/` layout, so existing profiles work unchanged on either
implementation and either OS.

## Features

- Persistent Chrome profiles (`profiles/*.json`, `data/<name>/`)
- Locale, timezone and geolocation derived from the current exit IP (ipinfo.io)
- Per-profile Canvas, WebGL and AudioContext noise
- Speech voices, media devices and installed-font masking for a stock Windows install
- On Linux the user agent / client hints / `navigator.platform` also present
  as Windows (derived from the real Chrome version), so they agree with the
  rest of the fingerprint; on Windows the native values are used untouched
- WebRTC IP-leak protection based on the system proxy state
- Exit-IP verification through the browser itself, plus a DNS leak self-check
- Extensions stay enabled (no `--disable-extensions` / `--enable-automation`)

## Requirements

- Windows or Linux
- Google Chrome or Chromium installed. On Linux this includes the Arch AUR
  `google-chrome` package (`/opt/google/chrome/chrome`,
  `google-chrome-stable`), distro Chromium, and Snap Chromium;
  `FPBROWSER_CHROME` overrides the search
- To build: Rust (see `rust-toolchain.toml`)

## Usage

Download a prebuilt binary from
[Releases](https://github.com/Maicy0609/tiny-py-fpbroser/releases)
(`fpbrowser-windows-x86_64.exe` / `fpbrowser-linux-x86_64`), or build it:

```sh
cargo build --release
./target/release/fpbrowser
```

Select an existing profile or create a new one from the current exit IP.
Press Ctrl+C to close the browser and exit.

Runtime data lives next to the executable (the repository root for
development builds), or in `$FPBROWSER_HOME` when set:

```
profiles/<name>.json   reusable browser parameters
data/<name>/           Chrome user-data-dir (cookies, local storage, ...)
```

Environment variables:

- `FPBROWSER_HOME` — directory holding `profiles/` and `data/`
- `FPBROWSER_CHROME` — Chrome/Chromium executable to use
- `FPBROWSER_CHROME_ARGS` — extra Chrome flags, space-separated
  (e.g. `--no-sandbox` in containers)

## Layout

```
src/main.rs            entry point
src/config.rs          paths and fingerprint constants
src/console.rs         console output, key input and termination handling
src/fingerprint.rs     media devices, voices, font hiding
src/fingerprint/init.js  injected init script (verbatim from the Python version)
src/profiles.rs        profile creation, upgrade, storage and selection
src/browser.rs         Chrome discovery, WebRTC policy, CDP session
src/cdp.rs             minimal CDP client (hand-rolled WebSocket)
src/dnscheck.rs        DNS leak self-check
src/platform.rs        OS randomness, local time, Windows registry
tests/e2e_chrome.rs    real-Chrome integration test
```

Dependencies are kept minimal: `serde_json` for JSON, and `ureq` + `rustls`
(ring provider, OS certificate store) for the ipinfo HTTPS lookup. The CDP
WebSocket client, console, registry and termios handling are hand-rolled on
std + OS APIs.

## Tests and gate

```sh
cargo test
```

Unit tests cover the platform-independent logic (ported from the Python
smoke tests). Setting `FPBROWSER_E2E=1` additionally launches real Chrome
headless and checks the injected fingerprint (languages, timezone, speech
voices, media devices, fonts, canvas and audio noise, geolocation,
user agent).

The full gate, as run in CI on Windows and Linux:

```sh
cargo fmt --check
cargo clippy --all-targets   # pedantic + nursery denied in Cargo.toml
cargo test                   # with FPBROWSER_E2E=1 and Chrome installed
cargo audit
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
```

## CI

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs the full gate on
`windows-latest` and `ubuntu-latest`, each with a real Google Chrome
installed (Winget on Windows), including the real-Chrome integration test.
It is triggered by changes under `src/` or `tests/`, to the Cargo manifests,
the toolchain file, or the workflow itself; documentation-only changes do
not start a run.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
