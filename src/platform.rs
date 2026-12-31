//! The few OS services std does not cover, declared directly against the
//! platform APIs so no platform crate is needed: OS randomness, local time
//! formatting, and (on Windows) registry reads.

use std::path::{Path, PathBuf};

/// Fill `buf` with OS randomness (`/dev/urandom`, `BCryptGenRandom`).
pub fn random_bytes(buf: &mut [u8]) {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        let filled = std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(buf))
            .is_ok();
        if filled {
            return;
        }
    }
    #[cfg(windows)]
    {
        #[allow(unsafe_code)]
        // SAFETY: null algorithm handle with BCRYPT_USE_SYSTEM_PREFERRED_RNG
        // is the documented way to get system randomness; buf/len are ours.
        let status = unsafe {
            bcrypt_gen_random(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                u32::try_from(buf.len()).unwrap_or(u32::MAX),
                0x0000_0002, // BCRYPT_USE_SYSTEM_PREFERRED_RNG
            )
        };
        if status == 0 {
            return;
        }
    }
    // Last resort (never expected): time/pid-mixed xorshift. The values are
    // fingerprint noise and device ids, not keys, so this only has to be
    // unpredictable enough to differ between profiles.
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x9E37_79B9_7F4A_7C15, |d| {
            u64::from_le_bytes(d.as_nanos().to_le_bytes()[..8].try_into().unwrap())
        })
        ^ u64::from(std::process::id()) << 32
        | 1;
    for byte in buf {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = u8::try_from(state & 0xFF).unwrap_or(0);
    }
}

#[cfg(windows)]
#[link(name = "bcrypt")]
#[allow(unsafe_code)]
unsafe extern "system" {
    #[link_name = "BCryptGenRandom"]
    fn bcrypt_gen_random(
        algorithm: *mut std::ffi::c_void,
        buffer: *mut u8,
        len: u32,
        flags: u32,
    ) -> i32;
}

/// A random `u32` (canvas/audio seeds).
pub fn random_u32() -> u32 {
    let mut buf = [0u8; 4];
    random_bytes(&mut buf);
    u32::from_le_bytes(buf)
}

/// Lowercase hex of `n` random bytes (profile name suffix, device ids).
pub fn token_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    random_bytes(&mut buf);
    buf.iter().fold(String::with_capacity(n * 2), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Pick a random element (device labels).
pub fn choose<T>(items: &[T]) -> &T {
    let mut buf = [0u8; 8];
    random_bytes(&mut buf);
    let idx = usize::try_from(u64::from_le_bytes(buf) % items.len() as u64).unwrap_or(0);
    &items[idx]
}

/// Local time as ISO 8601 with offset, seconds precision
/// (`2026-12-31T09:53:48-05:00`), matching Python's
/// `datetime.now().astimezone().isoformat(timespec="seconds")`.
pub fn local_iso_now() -> String {
    let (y, mo, d, h, mi, s, offset_min) = local_parts();
    let sign = if offset_min < 0 { '-' } else { '+' };
    let abs = offset_min.abs();
    format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{sign}{:02}:{:02}",
        abs / 60,
        abs % 60
    )
}

#[cfg(unix)]
fn local_parts() -> (i32, u32, u32, u32, u32, u32, i32) {
    // struct tm: nine i32 fields, then tm_gmtoff (long) and tm_zone (ptr)
    // on glibc/musl. Only the first nine fields and gmtoff are read.
    #[repr(C)]
    struct Tm {
        fields: [i32; 9],
        gmtoff: i64,
        zone: *const std::ffi::c_char,
    }
    #[allow(unsafe_code)]
    unsafe extern "C" {
        fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().cast_signed());
    let mut tm = Tm {
        fields: [0; 9],
        gmtoff: 0,
        zone: std::ptr::null(),
    };
    #[allow(unsafe_code)]
    // SAFETY: secs and tm are valid local values for the call's duration.
    let ok = unsafe { !localtime_r(&raw const secs, &raw mut tm).is_null() };
    if !ok {
        return (1970, 1, 1, 0, 0, 0, 0);
    }
    let f = tm.fields;
    (
        f[5] + 1900,
        (f[4] + 1).cast_unsigned(),
        f[3].cast_unsigned(),
        f[2].cast_unsigned(),
        f[1].cast_unsigned(),
        f[0].cast_unsigned(),
        i32::try_from(tm.gmtoff / 60).unwrap_or(0),
    )
}

#[cfg(windows)]
fn local_parts() -> (i32, u32, u32, u32, u32, u32, i32) {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[repr(C)]
    #[derive(Default)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    #[allow(unsafe_code)]
    unsafe extern "system" {
        #[link_name = "GetLocalTime"]
        fn get_local_time(out: *mut SystemTime);
        #[link_name = "GetTimeZoneInformation"]
        fn get_time_zone_information(out: *mut TimeZoneInformation) -> u32;
    }
    let mut now = SystemTime::default();
    let mut tz = TimeZoneInformation::default();
    #[allow(unsafe_code)]
    // SAFETY: both out-parameters point at valid local structs.
    let kind = unsafe {
        get_local_time(&raw mut now);
        get_time_zone_information(&raw mut tz)
    };
    // Bias is minutes west of UTC; daylight (2) adds daylight_bias.
    let bias = tz.bias
        + match kind {
            1 => tz.standard_bias,
            2 => tz.daylight_bias,
            _ => 0,
        };
    (
        i32::from(now.year),
        u32::from(now.month),
        u32::from(now.day),
        u32::from(now.hour),
        u32::from(now.minute),
        u32::from(now.second),
        -bias,
    )
}

#[cfg(not(any(unix, windows)))]
fn local_parts() -> (i32, u32, u32, u32, u32, u32, i32) {
    (1970, 1, 1, 0, 0, 0, 0)
}

/// True when `path` is a file we could execute.
pub fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// First executable named `name` on `PATH`, if any.
pub fn which(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Windows registry access (Chrome path, proxy settings, font list).
#[cfg(windows)]
pub mod registry {
    /// `HKEY_CURRENT_USER`.
    pub const HKCU: isize = 0x8000_0001u32.cast_signed() as isize;
    /// `HKEY_LOCAL_MACHINE`.
    pub const HKLM: isize = 0x8000_0002u32.cast_signed() as isize;

    const KEY_READ: u32 = 0x0002_0019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;

    #[link(name = "advapi32")]
    #[allow(unsafe_code)]
    unsafe extern "system" {
        #[link_name = "RegOpenKeyExW"]
        fn reg_open_key_ex_w(
            key: isize,
            sub_key: *const u16,
            options: u32,
            sam: u32,
            result: *mut isize,
        ) -> i32;
        #[link_name = "RegQueryValueExW"]
        fn reg_query_value_ex_w(
            key: isize,
            name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            len: *mut u32,
        ) -> i32;
        #[link_name = "RegEnumValueW"]
        fn reg_enum_value_w(
            key: isize,
            index: u32,
            name: *mut u16,
            name_len: *mut u32,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> i32;
        #[link_name = "RegCloseKey"]
        fn reg_close_key(key: isize) -> i32;
        #[link_name = "ExpandEnvironmentStringsW"]
        fn expand_environment_strings_w(src: *const u16, dst: *mut u16, size: u32) -> u32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    struct Key(isize);

    impl Drop for Key {
        fn drop(&mut self) {
            #[allow(unsafe_code)]
            // SAFETY: the handle came from RegOpenKeyExW and is closed once.
            unsafe {
                reg_close_key(self.0);
            }
        }
    }

    fn open(root: isize, path: &str) -> Option<Key> {
        let path = wide(path);
        let mut handle: isize = 0;
        #[allow(unsafe_code)]
        // SAFETY: path is NUL-terminated; handle is a valid out-parameter.
        let status =
            unsafe { reg_open_key_ex_w(root, path.as_ptr(), 0, KEY_READ, &raw mut handle) };
        (status == 0).then_some(Key(handle))
    }

    fn expand(s: &str) -> String {
        let src = wide(s);
        #[allow(unsafe_code)]
        // SAFETY: src is NUL-terminated; null dst queries the needed size.
        let needed = unsafe { expand_environment_strings_w(src.as_ptr(), std::ptr::null_mut(), 0) };
        if needed == 0 {
            return s.to_owned();
        }
        let mut buf = vec![0u16; needed as usize];
        #[allow(unsafe_code)]
        // SAFETY: buf has the size the first call asked for.
        let written =
            unsafe { expand_environment_strings_w(src.as_ptr(), buf.as_mut_ptr(), needed) };
        if written == 0 {
            return s.to_owned();
        }
        buf.truncate(written.saturating_sub(1) as usize);
        String::from_utf16_lossy(&buf)
    }

    /// A `REG_SZ`/`REG_EXPAND_SZ` value (environment variables expanded),
    /// or `None` when the key/value is missing or has another type.
    /// An empty `name` reads the key's default value.
    pub fn string_value(root: isize, path: &str, name: &str) -> Option<String> {
        let key = open(root, path)?;
        let name = wide(name);
        let mut kind = 0u32;
        let mut len = 0u32;
        #[allow(unsafe_code)]
        // SAFETY: null data queries the value size; name is NUL-terminated.
        let status = unsafe {
            reg_query_value_ex_w(
                key.0,
                name.as_ptr(),
                std::ptr::null_mut(),
                &raw mut kind,
                std::ptr::null_mut(),
                &raw mut len,
            )
        };
        if status != 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        #[allow(unsafe_code)]
        // SAFETY: buf holds at least len bytes.
        let status = unsafe {
            reg_query_value_ex_w(
                key.0,
                name.as_ptr(),
                std::ptr::null_mut(),
                &raw mut kind,
                buf.as_mut_ptr().cast::<u8>(),
                &raw mut len,
            )
        };
        if status != 0 {
            return None;
        }
        buf.truncate((len as usize) / 2);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        Some(expand(&String::from_utf16_lossy(&buf)))
    }

    /// A `REG_DWORD` value, or `None` when missing or of another type.
    pub fn dword_value(root: isize, path: &str, name: &str) -> Option<u32> {
        let key = open(root, path)?;
        let name = wide(name);
        let mut kind = 0u32;
        let mut value = 0u32;
        let mut len = 4u32;
        #[allow(unsafe_code)]
        // SAFETY: value/len are valid out-parameters of the right size.
        let status = unsafe {
            reg_query_value_ex_w(
                key.0,
                name.as_ptr(),
                std::ptr::null_mut(),
                &raw mut kind,
                (&raw mut value).cast::<u8>(),
                &raw mut len,
            )
        };
        (status == 0 && kind == REG_DWORD).then_some(value)
    }

    /// Names of every value under a key (the font list).
    pub fn value_names(root: isize, path: &str) -> Vec<String> {
        let Some(key) = open(root, path) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        for index in 0.. {
            let mut buf = vec![0u16; 1024];
            let mut name_len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let mut data_len = 0u32;
            #[allow(unsafe_code)]
            // SAFETY: buf/name_len describe the name buffer; data is not read.
            let status = unsafe {
                reg_enum_value_w(
                    key.0,
                    index,
                    buf.as_mut_ptr(),
                    &raw mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut data_len,
                )
            };
            if status != 0 {
                break;
            }
            buf.truncate(name_len as usize);
            names.push(String::from_utf16_lossy(&buf));
        }
        names
    }
}
