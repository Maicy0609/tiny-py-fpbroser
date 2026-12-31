//! Minimal fingerprint browser launcher (Windows and Linux, Rust).
//!
//! Run:      fpbrowser
//! Requires: Google Chrome or Chromium installed (found automatically;
//!           `FPBROWSER_CHROME` overrides the search)
//!
//! Layout relative to the executable (or `$FPBROWSER_HOME`):
//!     profiles/&lt;name&gt;.json   browser parameters (reusable)
//!     data/&lt;name&gt;/           Chrome user-data-dir (cookies, local storage, ...)

use tiny_fpbrowser::browser::{find_browser, run_browser};
use tiny_fpbrowser::config::{data_dir, profile_dir};
use tiny_fpbrowser::console::{error, info, setup_console};
use tiny_fpbrowser::profiles::{choose_profile, upgrade_profile};

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "tiny-fpbrowser: minimal fingerprint browser launcher\n\
             \n\
             Usage: fpbrowser\n\
             Select an existing profile or create a new one from the current exit IP.\n\
             Press Ctrl+C to close the browser and exit.\n\
             \n\
             Environment:\n\
             \x20 FPBROWSER_HOME        directory holding profiles/ and data/\n\
             \x20                       (default: next to the executable)\n\
             \x20 FPBROWSER_CHROME      Chrome/Chromium executable to use\n\
             \x20 FPBROWSER_CHROME_ARGS extra Chrome flags, space-separated"
        );
        return std::process::ExitCode::SUCCESS;
    }
    if !args.is_empty() {
        eprintln!("ERROR: unknown argument: {}", args.join(" "));
        return std::process::ExitCode::FAILURE;
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            error(&message);
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> tiny_fpbrowser::Res<()> {
    let _console = setup_console()?;
    let Some((path, mut profile)) = choose_profile(&profile_dir())? else {
        return Ok(()); // user quit
    };
    upgrade_profile(&path, &mut profile)?;
    let exe = find_browser()?;
    info(&format!("Using browser: {}", exe.display()));
    run_browser(&profile, &exe, &data_dir())
}
