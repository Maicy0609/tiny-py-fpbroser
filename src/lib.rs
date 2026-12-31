//! Minimal fingerprint browser launcher for Windows and Linux.
//!
//! Drives an installed Chrome/Chromium over the `DevTools` protocol (CDP)
//! directly: no Python, no Playwright, no downloaded browser. Each profile
//! keeps its cookies, storage and generated fingerprint in a separate
//! directory, in the same on-disk format as the original Python version
//! (`profiles/&lt;name&gt;.json`, `data/&lt;name&gt;/`), so profiles are interchangeable
//! between the two implementations and between operating systems.

pub mod browser;
pub mod config;
pub mod console;
pub mod dnscheck;
pub mod fingerprint;
pub mod profiles;

pub(crate) mod cdp;
pub(crate) mod platform;

/// Convenience result type: errors are plain messages for the console,
/// mirroring the Python version's `RuntimeError` strings.
pub type Res<T> = Result<T, String>;
