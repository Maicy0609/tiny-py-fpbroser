//! Static configuration: paths, locale maps, device labels and font sets.

use std::path::PathBuf;

/// Exit-IP lookup endpoint, queried both directly and through the browser.
pub const IPINFO_URL: &str = "https://ipinfo.io/json";
/// With a proxy, WebRTC must use UDP only through it, otherwise STUN reveals
/// the real IP. Without a proxy the exit IP is the real IP, so only local
/// addresses need hiding.
pub const WEBRTC_POLICY_PROXIED: &str = "disable_non_proxied_udp";
/// WebRTC policy for a confirmed direct connection.
pub const WEBRTC_POLICY_DIRECT: &str = "default_public_interface_only";
/// Top-level keys a profile file must have to be listed.
pub const REQUIRED_KEYS: [&str; 5] = ["name", "created_at", "network", "browser", "fingerprint"];

/// Directory holding `profiles/` and `data/`: `$FPBROWSER_HOME` when set,
/// otherwise the executable's directory (the repository root when running a
/// development build from `target/debug` or `target/release`).
#[must_use]
pub fn base_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FPBROWSER_HOME") {
        return PathBuf::from(dir);
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    let dir = exe
        .parent()
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let in_target = dir
        .file_name()
        .is_some_and(|n| n == "debug" || n == "release")
        && dir
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "target");
    if in_target {
        dir.parent()
            .and_then(|p| p.parent())
            .map_or_else(|| dir.clone(), PathBuf::from)
    } else {
        dir
    }
}

/// Directory with the reusable profile JSON files.
#[must_use]
pub fn profile_dir() -> PathBuf {
    base_dir().join("profiles")
}

/// Directory with the per-profile Chrome user-data dirs.
#[must_use]
pub fn data_dir() -> PathBuf {
    base_dir().join("data")
}

/// Locale for a country code, when one is mapped.
#[must_use]
pub fn country_locale(country: &str) -> Option<&'static str> {
    COUNTRY_LOCALE
        .iter()
        .find(|(c, _)| *c == country)
        .map(|(_, l)| *l)
}

/// Country code to browser locale.
pub const COUNTRY_LOCALE: &[(&str, &str)] = &[
    ("US", "en-US"),
    ("GB", "en-GB"),
    ("CA", "en-CA"),
    ("AU", "en-AU"),
    ("IN", "en-IN"),
    ("SG", "en-SG"),
    ("DE", "de-DE"),
    ("FR", "fr-FR"),
    ("ES", "es-ES"),
    ("MX", "es-MX"),
    ("IT", "it-IT"),
    ("NL", "nl-NL"),
    ("BR", "pt-BR"),
    ("RU", "ru-RU"),
    ("TR", "tr-TR"),
    ("JP", "ja-JP"),
    ("KR", "ko-KR"),
    ("CN", "zh-CN"),
    ("TW", "zh-TW"),
    ("HK", "zh-HK"),
];

/// Microphone labels a stock Windows install might show.
pub const MIC_LABELS: &[&str] = &[
    "Microphone (Realtek High Definition Audio)",
    "Microphone Array (Intel Smart Sound Technology)",
    "Headset Microphone (Logitech USB Headset)",
];

/// Speaker labels a stock Windows install might show.
pub const SPEAKER_LABELS: &[&str] = &[
    "Speakers (Realtek High Definition Audio)",
    "Headphones (Realtek High Definition Audio)",
    "Speakers (Logitech USB Headset)",
];

/// Camera labels a stock Windows install might show.
pub const CAMERA_LABELS: &[&str] = &[
    "Integrated Camera",
    "HD Webcam",
    "Logitech HD Webcam C270 (046d:0825)",
];

/// Default Windows 10/11 speech voices per locale (en-US is always installed).
pub const SPEECH_VOICES: &[(&str, &[&str])] = &[
    (
        "en-US",
        &[
            "Microsoft David - English (United States)",
            "Microsoft Zira - English (United States)",
            "Microsoft Mark - English (United States)",
        ],
    ),
    (
        "en-GB",
        &[
            "Microsoft Hazel - English (United Kingdom)",
            "Microsoft George - English (United Kingdom)",
        ],
    ),
    ("en-CA", &["Microsoft Linda - English (Canada)"]),
    ("en-AU", &["Microsoft Catherine - English (Australia)"]),
    ("en-IN", &["Microsoft Heera - English (India)"]),
    (
        "de-DE",
        &[
            "Microsoft Hedda - German (Germany)",
            "Microsoft Stefan - German (Germany)",
        ],
    ),
    (
        "fr-FR",
        &[
            "Microsoft Hortense - French (France)",
            "Microsoft Paul - French (France)",
        ],
    ),
    (
        "es-ES",
        &[
            "Microsoft Helena - Spanish (Spain)",
            "Microsoft Pablo - Spanish (Spain)",
        ],
    ),
    (
        "es-MX",
        &[
            "Microsoft Sabina - Spanish (Mexico)",
            "Microsoft Raul - Spanish (Mexico)",
        ],
    ),
    (
        "it-IT",
        &[
            "Microsoft Elsa - Italian (Italy)",
            "Microsoft Cosimo - Italian (Italy)",
        ],
    ),
    ("nl-NL", &["Microsoft Frank - Dutch (Netherlands)"]),
    (
        "pt-BR",
        &[
            "Microsoft Maria - Portuguese (Brazil)",
            "Microsoft Daniel - Portuguese (Brazil)",
        ],
    ),
    (
        "ru-RU",
        &[
            "Microsoft Irina - Russian (Russia)",
            "Microsoft Pavel - Russian (Russia)",
        ],
    ),
    ("tr-TR", &["Microsoft Tolga - Turkish (Turkey)"]),
    (
        "ja-JP",
        &[
            "Microsoft Haruka - Japanese (Japan)",
            "Microsoft Ichiro - Japanese (Japan)",
        ],
    ),
    ("ko-KR", &["Microsoft Heami - Korean (Korea)"]),
    (
        "zh-CN",
        &[
            "Microsoft Huihui - Chinese (Simplified, PRC)",
            "Microsoft Kangkang - Chinese (Simplified, PRC)",
            "Microsoft Yaoyao - Chinese (Simplified, PRC)",
        ],
    ),
    (
        "zh-TW",
        &[
            "Microsoft Hanhan - Chinese (Traditional, Taiwan)",
            "Microsoft Zhiwei - Chinese (Traditional, Taiwan)",
        ],
    ),
    (
        "zh-HK",
        &[
            "Microsoft Tracy - Chinese (Traditional, Hong Kong)",
            "Microsoft Danny - Chinese (Traditional, Hong Kong)",
        ],
    ),
];

/// Fonts a stock Windows 10/11 install ships with (all locales).
///
/// Every other installed font is hidden from pages, on either OS: the
/// profile presents a stock Windows fingerprint wherever it runs.
pub const WINDOWS_FONTS: &[&str] = &[
    "Arial",
    "Arial Black",
    "Bahnschrift",
    "Calibri",
    "Cambria",
    "Cambria Math",
    "Candara",
    "Cascadia Code",
    "Cascadia Mono",
    "Comic Sans MS",
    "Consolas",
    "Constantia",
    "Corbel",
    "Courier New",
    "Ebrima",
    "Franklin Gothic Medium",
    "Gabriola",
    "Gadugi",
    "Georgia",
    "HoloLens MDL2 Assets",
    "Impact",
    "Ink Free",
    "Javanese Text",
    "Leelawadee UI",
    "Lucida Console",
    "Lucida Sans Unicode",
    "Malgun Gothic",
    "Marlett",
    "Microsoft Himalaya",
    "Microsoft JhengHei",
    "Microsoft JhengHei UI",
    "Microsoft New Tai Lue",
    "Microsoft PhagsPa",
    "Microsoft Sans Serif",
    "Microsoft Tai Le",
    "Microsoft YaHei",
    "Microsoft YaHei UI",
    "Microsoft Yi Baiti",
    "MingLiU-ExtB",
    "PMingLiU-ExtB",
    "MingLiU_HKSCS-ExtB",
    "Mongolian Baiti",
    "MS Gothic",
    "MS PGothic",
    "MS UI Gothic",
    "MV Boli",
    "Myanmar Text",
    "Nirmala UI",
    "Palatino Linotype",
    "Segoe Fluent Icons",
    "Segoe MDL2 Assets",
    "Segoe Print",
    "Segoe Script",
    "Segoe UI",
    "Segoe UI Emoji",
    "Segoe UI Historic",
    "Segoe UI Symbol",
    "Segoe UI Variable",
    "SimSun",
    "NSimSun",
    "SimSun-ExtB",
    "Sitka",
    "Sitka Banner",
    "Sitka Display",
    "Sitka Heading",
    "Sitka Small",
    "Sitka Subheading",
    "Sitka Text",
    "Sylfaen",
    "Symbol",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
    "Webdings",
    "Wingdings",
    "Yu Gothic",
    "Yu Gothic UI",
];

/// Extra fonts that come with a locale's language pack.
pub const LOCALE_FONTS: &[(&str, &[&str])] = &[
    ("zh-CN", &["SimHei", "KaiTi", "FangSong", "DengXian"]),
    ("zh-TW", &["PMingLiU", "MingLiU", "DFKai-SB"]),
    (
        "zh-HK",
        &["PMingLiU", "MingLiU", "DFKai-SB", "MingLiU_HKSCS"],
    ),
    (
        "ja-JP",
        &[
            "Meiryo",
            "Meiryo UI",
            "MS Mincho",
            "MS PMincho",
            "Yu Mincho",
            "BIZ UDGothic",
            "BIZ UDPGothic",
            "BIZ UDMincho",
            "BIZ UDPMincho",
        ],
    ),
    (
        "ko-KR",
        &[
            "Batang",
            "BatangChe",
            "Dotum",
            "DotumChe",
            "Gulim",
            "GulimChe",
            "Gungsuh",
            "GungsuhChe",
        ],
    ),
];

/// Weight/style words: "Segoe UI Semibold" counts as part of the
/// "Segoe UI" family.
pub const STYLE_WORDS: &[&str] = &[
    "black",
    "bold",
    "condensed",
    "extrabold",
    "extralight",
    "italic",
    "light",
    "medium",
    "oblique",
    "regular",
    "semibold",
    "semicondensed",
    "semilight",
    "thin",
];
