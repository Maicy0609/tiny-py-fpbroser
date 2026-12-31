//! Console output, key input and termination handling.
//!
//! On both platforms Ctrl+C is turned into a plain key press (Windows:
//! `ENABLE_PROCESSED_INPUT` off; Linux: `ISIG`/`ICANON`/`ECHO` off), so the
//! tool can ask before closing the browser and neither it nor Chrome is
//! interrupted mid-write. Console close / logoff / shutdown (Windows) and
//! `SIGTERM`/`SIGHUP` (Linux) set a flag the main loop polls, and the
//! handler waits briefly for the browser to close cleanly.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

const RESET: &str = "\x1b[0m";

fn say(color: &str, tag: &str, msg: &str) {
    println!("{color}[{tag}] {msg}{RESET}");
    let _ = std::io::stdout().flush();
}

/// Informational line.
pub fn info(msg: &str) {
    say("\x1b[36m", "INFO", msg);
}

/// Success line.
pub fn ok(msg: &str) {
    say("\x1b[32m", "OK", msg);
}

/// Warning line.
pub fn warn(msg: &str) {
    say("\x1b[33m", "WARN", msg);
}

/// Error line.
pub fn error(msg: &str) {
    say("\x1b[31m", "ERROR", msg);
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false); // Ctrl+Break / SIGINT
static CLOSING: AtomicBool = AtomicBool::new(false); // close / logoff / SIGTERM
static SHUTDOWN_DONE: AtomicBool = AtomicBool::new(false);

/// True once the console is closing or the system is shutting down.
#[must_use]
pub fn is_closing() -> bool {
    CLOSING.load(Ordering::SeqCst)
}

fn mark_shutdown_done() {
    SHUTDOWN_DONE.store(true, Ordering::SeqCst);
}

#[cfg(windows)]
fn wait_shutdown_done() {
    for _ in 0..40 {
        if SHUTDOWN_DONE.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A key press, as the prompts understand it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Ctrl+C or Ctrl+Break.
    CtrlC,
    /// Enter.
    Enter,
    /// Backspace.
    Backspace,
    /// A printable character.
    Char(char),
    /// Anything else (arrows, function keys, ...).
    Other,
}

/// Restores the original console state when dropped.
pub struct ConsoleGuard {
    restore: Option<Box<dyn FnOnce()>>,
}

impl Drop for ConsoleGuard {
    fn drop(&mut self) {
        if let Some(restore) = self.restore.take() {
            restore();
        }
        mark_shutdown_done();
    }
}

/// Enable ANSI colors, turn Ctrl+C into a normal key press, and (where the
/// platform allows) block console close.
///
/// # Errors
/// When stdin/stdout are not an interactive console.
pub fn setup_console() -> crate::Res<ConsoleGuard> {
    imp::setup()
}

/// Non-blocking key read: `None` when no key is waiting.
#[must_use]
pub fn poll_key() -> Option<Key> {
    if INTERRUPTED.swap(false, Ordering::SeqCst) {
        return Some(Key::CtrlC);
    }
    imp::poll_key()
}

/// Ask a yes/no question, one key press. Answers yes when the console is
/// closing, so shutdown is never blocked on a prompt.
#[must_use]
pub fn confirm(question: &str) -> bool {
    confirm_default(question, false)
}

fn confirm_default(question: &str, default: bool) -> bool {
    print!(
        "\x1b[33m[WARN] {question} [{}] {RESET}",
        if default { "Y/n" } else { "y/N" }
    );
    let _ = std::io::stdout().flush();
    let answer = loop {
        if is_closing() {
            break true;
        }
        match poll_key() {
            None => std::thread::sleep(std::time::Duration::from_millis(30)),
            Some(Key::Char(c)) if c.eq_ignore_ascii_case(&'y') => break true,
            Some(Key::Char(c)) if c.eq_ignore_ascii_case(&'n') => break false,
            Some(Key::Enter) => break default,
            Some(_) => {}
        }
    };
    println!("{}", if answer { "y" } else { "n" });
    INTERRUPTED.store(false, Ordering::SeqCst);
    answer
}

/// Read one line with manual echo. `None` means the user confirmed exit
/// (Ctrl+C then yes) or the console is closing.
#[must_use]
pub fn read_line(prompt: &str) -> Option<String> {
    let mut buf = String::new();
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    loop {
        if is_closing() {
            return None;
        }
        match poll_key() {
            None => std::thread::sleep(std::time::Duration::from_millis(30)),
            Some(Key::CtrlC) => {
                println!();
                if confirm_default("Exit the tool?", false) {
                    return None;
                }
                print!("{prompt}{buf}");
                let _ = std::io::stdout().flush();
            }
            Some(Key::Enter) => {
                println!();
                return Some(buf.trim().to_owned());
            }
            Some(Key::Backspace) => {
                if buf.pop().is_some() {
                    print!("\u{8} \u{8}");
                    let _ = std::io::stdout().flush();
                }
            }
            Some(Key::Char(c)) if !c.is_control() => {
                buf.push(c);
                print!("{c}");
                let _ = std::io::stdout().flush();
            }
            Some(_) => {}
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{CLOSING, ConsoleGuard, INTERRUPTED, Key, wait_shutdown_done, warn};
    use std::sync::atomic::Ordering;

    type Handle = isize;

    #[link(name = "kernel32")]
    #[allow(unsafe_code)]
    unsafe extern "system" {
        #[link_name = "GetStdHandle"]
        fn get_std_handle(which: u32) -> Handle;
        #[link_name = "GetConsoleMode"]
        fn get_console_mode(handle: Handle, mode: *mut u32) -> i32;
        #[link_name = "SetConsoleMode"]
        fn set_console_mode(handle: Handle, mode: u32) -> i32;
        #[link_name = "GetConsoleWindow"]
        fn get_console_window() -> Handle;
        #[link_name = "SetConsoleCtrlHandler"]
        fn set_console_ctrl_handler(
            handler: Option<extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    #[link(name = "user32")]
    #[allow(unsafe_code)]
    unsafe extern "system" {
        #[link_name = "GetSystemMenu"]
        fn get_system_menu(hwnd: Handle, revert: i32) -> Handle;
        #[link_name = "DeleteMenu"]
        fn delete_menu(menu: Handle, position: u32, flags: u32) -> i32;
    }

    #[link(name = "msvcrt")]
    #[allow(unsafe_code)]
    unsafe extern "C" {
        #[link_name = "_kbhit"]
        fn kbhit() -> i32;
        #[link_name = "_getwch"]
        fn getwch() -> u16;
    }

    extern "system" fn on_ctrl(event: u32) -> i32 {
        match event {
            0 | 1 => {
                // CTRL_C_EVENT, CTRL_BREAK_EVENT
                INTERRUPTED.store(true, Ordering::SeqCst);
                1
            }
            2 | 5 | 6 => {
                // CLOSE, LOGOFF, SHUTDOWN: the OS kills us seconds later.
                warn("Console close/logoff requested, closing the browser to save cookies ...");
                CLOSING.store(true, Ordering::SeqCst);
                wait_shutdown_done();
                1
            }
            _ => 0,
        }
    }

    pub(super) fn setup() -> crate::Res<ConsoleGuard> {
        #[allow(unsafe_code)]
        // SAFETY: std handles and mode out-parameters are valid locals.
        let (stdin_h, stdout_h, in_mode, out_mode) = unsafe {
            let stdin_h = get_std_handle(0xFFFF_FFF6); // STD_INPUT_HANDLE (-10)
            let stdout_h = get_std_handle(0xFFFF_FFF5); // STD_OUTPUT_HANDLE (-11)
            let (mut in_mode, mut out_mode) = (0u32, 0u32);
            if get_console_mode(stdin_h, &raw mut in_mode) == 0
                || get_console_mode(stdout_h, &raw mut out_mode) == 0
            {
                return Err("Run this tool in an interactive console window.".to_owned());
            }
            // VIRTUAL_TERMINAL_PROCESSING for ANSI colors; without
            // ENABLE_PROCESSED_INPUT, Ctrl+C is a plain key press and no
            // signal is generated for this process or Chrome.
            set_console_mode(stdout_h, out_mode | 0x0004);
            set_console_mode(stdin_h, in_mode & !0x0001);
            set_console_ctrl_handler(Some(on_ctrl), 1);
            (stdin_h, stdout_h, in_mode, out_mode)
        };

        #[allow(unsafe_code)]
        // SAFETY: GetConsoleWindow returns our own console window or null.
        let hwnd = unsafe { get_console_window() };
        let mut close_disabled = false;
        if std::env::var_os("WT_SESSION").is_some() {
            warn("Windows Terminal cannot block tab/window close. If it is closed, the tool will");
            warn("still try to close the browser gracefully, but you will not be asked.");
        } else if hwnd != 0 {
            #[allow(unsafe_code)]
            // SAFETY: hwnd is our console window; SC_CLOSE removal is the
            // documented way to disable its close button.
            unsafe {
                delete_menu(get_system_menu(hwnd, 0), 0xF060, 0);
            }
            close_disabled = true;
            super::info("Console close button disabled. Use Ctrl+C to exit.");
        }

        Ok(ConsoleGuard {
            restore: Some(Box::new(move || {
                #[allow(unsafe_code)]
                // SAFETY: handles/modes captured at setup; restoring them
                // and the default system menu is the documented revert.
                unsafe {
                    set_console_mode(stdin_h, in_mode);
                    set_console_mode(stdout_h, out_mode);
                    if close_disabled {
                        get_system_menu(hwnd, 1);
                    }
                }
            })),
        })
    }

    pub(super) fn poll_key() -> Option<Key> {
        #[allow(unsafe_code)]
        // SAFETY: _kbhit/_getwch are the CRT console input functions; the
        // console mode set at setup makes Ctrl+C arrive as a key.
        let code = unsafe {
            if kbhit() == 0 {
                return None;
            }
            getwch()
        };
        Some(match code {
            0x03 => Key::CtrlC,
            0x0D | 0x0A => Key::Enter,
            0x08 => Key::Backspace,
            0x00 | 0xE0 => {
                // Arrow/function keys send a second code.
                #[allow(unsafe_code)]
                // SAFETY: as above; consumes the second code.
                unsafe {
                    getwch();
                }
                Key::Other
            }
            _ => char::from_u32(u32::from(code)).map_or(Key::Other, Key::Char),
        })
    }
}

#[cfg(unix)]
mod imp {
    use super::{CLOSING, ConsoleGuard, INTERRUPTED, Key};
    use std::io::Read as _;
    use std::sync::atomic::Ordering;

    // struct termios (glibc/musl, all Linux arches): four tcflag_t, c_line,
    // c_cc[32], two speed_t. Only c_lflag (offset 12) and c_cc VMIN/VTIME
    // (cc index 6/5, offset 17) are touched, through a byte buffer.
    const LFLAG_OFFSET: usize = 12;
    const CC_OFFSET: usize = 17;
    const ISIG: u32 = 0x0001;
    const ICANON: u32 = 0x0002;
    const ECHO: u32 = 0x0008;

    #[allow(unsafe_code)]
    unsafe extern "C" {
        fn tcgetattr(fd: i32, termios: *mut u8) -> i32;
        fn tcsetattr(fd: i32, action: i32, termios: *const u8) -> i32;
        fn isatty(fd: i32) -> i32;
        fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
        fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    }

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    extern "C" fn on_term(_signal: i32) {
        CLOSING.store(true, Ordering::SeqCst);
    }

    extern "C" fn on_int(_signal: i32) {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }

    pub(super) fn setup() -> crate::Res<ConsoleGuard> {
        #[allow(unsafe_code)]
        // SAFETY: isatty/tcgetattr on fd 0/1 with a 64-byte buffer, larger
        // than any Linux struct termios (60 bytes).
        let original = unsafe {
            if isatty(0) == 0 || isatty(1) == 0 {
                return Err("Run this tool in an interactive console window.".to_owned());
            }
            let mut buf = [0u8; 64];
            if tcgetattr(0, buf.as_mut_ptr()) != 0 {
                return Err("Run this tool in an interactive console window.".to_owned());
            }
            let mut raw = buf;
            let lflag = u32::from_ne_bytes(raw[LFLAG_OFFSET..LFLAG_OFFSET + 4].try_into().unwrap());
            let cleared = lflag & !(ISIG | ICANON | ECHO);
            raw[LFLAG_OFFSET..LFLAG_OFFSET + 4].copy_from_slice(&cleared.to_ne_bytes());
            raw[CC_OFFSET + 6] = 0; // VMIN: read returns immediately
            raw[CC_OFFSET + 5] = 0; // VTIME
            if tcsetattr(0, 0, raw.as_ptr()) != 0 {
                return Err("Run this tool in an interactive console window.".to_owned());
            }
            // With ISIG off Ctrl+C is a byte; these cover kill/close.
            signal(15, on_term); // SIGTERM
            signal(1, on_term); // SIGHUP
            signal(2, on_int); // SIGINT, if ISIG is ever re-enabled
            buf
        };
        Ok(ConsoleGuard {
            restore: Some(Box::new(move || {
                #[allow(unsafe_code)]
                // SAFETY: restores the termios captured at setup.
                unsafe {
                    tcsetattr(0, 0, original.as_ptr());
                }
            })),
        })
    }

    pub(super) fn poll_key() -> Option<Key> {
        let mut pfd = PollFd {
            fd: 0,
            events: 1, // POLLIN
            revents: 0,
        };
        #[allow(unsafe_code)]
        // SAFETY: one pollfd, zero timeout: a pure readiness check.
        let ready = unsafe { poll(&raw mut pfd, 1, 0) };
        if ready <= 0 || pfd.revents & 1 == 0 {
            return None;
        }
        let mut stdin = std::io::stdin().lock();
        let mut first = [0u8; 1];
        if stdin.read(&mut first).ok()? == 0 {
            return None;
        }
        // Complete a UTF-8 sequence when the first byte starts one.
        let extra = match first[0] {
            0xC0..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF7 => 3,
            _ => 0,
        };
        let mut buf = [0u8; 4];
        buf[0] = first[0];
        let mut n = 1;
        while n <= extra {
            match stdin.read(&mut buf[n..=n]) {
                Ok(1) => n += 1,
                _ => break,
            }
        }
        Some(match buf[0] {
            0x03 => Key::CtrlC,
            b'\r' | b'\n' => Key::Enter,
            0x7F | 0x08 => Key::Backspace,
            0x1B => Key::Other, // escape sequences (arrows etc.)
            _ => std::str::from_utf8(&buf[..n])
                .ok()
                .and_then(|s| s.chars().next())
                .map_or(Key::Other, Key::Char),
        })
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use super::{ConsoleGuard, Key};

    pub(super) fn setup() -> crate::Res<ConsoleGuard> {
        Err("This tool supports Windows and Linux only.".to_owned())
    }

    pub(super) fn poll_key() -> Option<Key> {
        None
    }
}
