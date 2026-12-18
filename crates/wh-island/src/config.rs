use crate::state::IslandSettings;
#[cfg(target_os = "windows")]
use winreg::enums::HKEY_LOCAL_MACHINE;
#[cfg(target_os = "windows")]
use winreg::RegKey;

pub const MOD_REG_PATH: &str =
    r"SOFTWARE\WindhawkRust\Engine\Mods\local-dynamic-island";
pub const SETTINGS_REG_PATH: &str =
    r"SOFTWARE\WindhawkRust\Engine\Mods\local-dynamic-island\Settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentMode {
    AlbumArt,
    Emerald,
    Ocean,
    Violet,
    Mono,
}

impl AccentMode {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "emerald" | "green" => Self::Emerald,
            "ocean" | "blue" | "cyan" => Self::Ocean,
            "violet" | "purple" => Self::Violet,
            "mono" | "monochrome" | "neutral" | "white" => Self::Mono,
            _ => Self::AlbumArt,
        }
    }

    pub fn resolve_rgb(self, album_rgb: [u8; 3]) -> [u8; 3] {
        match self {
            Self::AlbumArt => album_rgb,
            Self::Emerald => [29, 185, 84],
            Self::Ocean => [56, 189, 248],
            Self::Violet => [167, 139, 250],
            Self::Mono => [226, 232, 240],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandStyle {
    LiquidGlass,
    AppleOled,
    SakuraAnime,
    CyberpunkNeon,
    AuroraGlass,
    SunsetAmber,
    FrostedLight,
    MinimalStealth,
}

impl IslandStyle {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "liquid_glass" | "liquid" | "glass" => Self::LiquidGlass,
            "sakura_anime" | "sakura" | "anime" => Self::SakuraAnime,
            "cyberpunk_neon" | "cyberpunk" | "neon" => Self::CyberpunkNeon,
            "aurora_glass" | "aurora" => Self::AuroraGlass,
            "sunset_amber" | "sunset" | "amber" | "gold" => Self::SunsetAmber,
            "frosted_light" | "light" | "macos_light" => Self::FrostedLight,
            "minimal_stealth" | "minimal" | "monochrome" => Self::MinimalStealth,
            _ => Self::AppleOled,
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::FrostedLight)
    }

    pub fn is_liquid_glass(self) -> bool {
        matches!(self, Self::LiquidGlass)
    }

    /// Returns `(body_top_rgb, body_bottom_rgb, rim_c1, rim_c2, rim_c3, rim_alpha_max, tab_fill, tab_border)`.
    pub fn visual_tokens(
        self,
    ) -> (
        [f32; 3],
        [f32; 3],
        [u8; 3],
        [u8; 3],
        [u8; 3],
        f32,
        [u8; 3],
        [u8; 3],
    ) {
        match self {
            Self::LiquidGlass => (
                [22.0, 28.0, 44.0],
                [10.0, 14.0, 26.0],
                [215, 238, 255],
                [135, 210, 255],
                [224, 198, 255],
                235.0,
                [48, 62, 92],
                [185, 224, 255],
            ),
            Self::AppleOled => (
                [4.0, 5.0, 8.0],
                [11.0, 13.0, 20.0],
                [84, 90, 112],
                [110, 118, 146],
                [76, 82, 102],
                165.0,
                [42, 46, 62],
                [92, 100, 128],
            ),
            Self::SakuraAnime => (
                [8.0, 10.0, 24.0],
                [19.0, 24.0, 50.0],
                [255, 107, 157],
                [168, 85, 247],
                [56, 189, 248],
                215.0,
                [64, 42, 86],
                [214, 114, 178],
            ),
            Self::CyberpunkNeon => (
                [5.0, 7.0, 18.0],
                [13.0, 16.0, 36.0],
                [0, 240, 255],
                [255, 42, 133],
                [124, 58, 237],
                225.0,
                [20, 58, 78],
                [0, 215, 235],
            ),
            Self::AuroraGlass => (
                [4.0, 14.0, 20.0],
                [11.0, 30.0, 40.0],
                [16, 185, 129],
                [45, 212, 191],
                [56, 189, 248],
                210.0,
                [20, 62, 66],
                [45, 200, 182],
            ),
            Self::SunsetAmber => (
                [15.0, 9.0, 8.0],
                [28.0, 18.0, 14.0],
                [245, 158, 11],
                [251, 113, 133],
                [253, 224, 71],
                210.0,
                [72, 44, 28],
                [235, 154, 48],
            ),
            Self::FrostedLight => (
                [236.0, 240.0, 248.0],
                [248.0, 250.0, 253.0],
                [188, 198, 216],
                [206, 214, 228],
                [180, 192, 212],
                215.0,
                [214, 222, 236],
                [160, 174, 198],
            ),
            Self::MinimalStealth => (
                [0.0, 0.0, 0.0],
                [6.0, 6.0, 8.0],
                [44, 44, 48],
                [62, 62, 68],
                [44, 44, 48],
                145.0,
                [30, 30, 34],
                [74, 74, 82],
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotchShape {
    MacbookNotch,
    FloatingPill,
    CompactBar,
}

impl NotchShape {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "floating_pill" | "floating" | "pill" | "iphone" => Self::FloatingPill,
            "compact_bar" | "bar" | "flat" => Self::CompactBar,
            _ => Self::MacbookNotch,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockPosition {
    TopCenter,
    BottomCenter,
    TopRight,
    BottomRight,
}

impl DockPosition {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bottom_center" | "bottom" | "taskbar" => Self::BottomCenter,
            "top_right" | "right" => Self::TopRight,
            "bottom_right" | "tray" => Self::BottomRight,
            _ => Self::TopCenter,
        }
    }

    pub fn is_bottom(self) -> bool {
        matches!(self, Self::BottomCenter | Self::BottomRight)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaDisplayMode {
    AutoPeek,
    UltraCompact,
    FullCompact,
}

impl MediaDisplayMode {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ultra_compact" | "mini" | "iphone" => Self::UltraCompact,
            "full_compact" | "always" | "full" => Self::FullCompact,
            _ => Self::AutoPeek,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleMode {
    StealthBezel,
    ClockAndStatus,
    MinimalDot,
    AutoHide,
}

impl IdleMode {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "always_clock" | "always" => Self::ClockAndStatus,
            "minimal" | "minimal_dot" | "dot" => Self::MinimalDot,
            "autohide" | "auto_hide" | "hidden" => Self::AutoHide,
            // Default (including legacy "clock"): stay whisper-thin & hidden in the top bezel
            // so browser tabs stay 100% unobstructed; emerge smoothly only on notifications/media/hover!
            _ => Self::StealthBezel,
        }
    }
}

#[cfg(target_os = "windows")]
pub fn load_settings_from_registry() -> IslandSettings {
    let mut cfg = IslandSettings::default();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(key) = hklm.open_subkey(SETTINGS_REG_PATH) else {
        return cfg;
    };

    cfg.enable_media = read_bool(&key, "enableMedia", cfg.enable_media);
    cfg.enable_notifications = read_bool(&key, "enableNotifications", cfg.enable_notifications);
    cfg.replace_windows_notifications = read_bool(
        &key,
        "replaceWindowsNotifications",
        cfg.replace_windows_notifications,
    );
    cfg.enable_spotify_adblock =
        read_bool(&key, "enableSpotifyAdBlock", cfg.enable_spotify_adblock);
    cfg.enable_youtube_adblock =
        read_bool(&key, "enableYoutubeAdBlock", cfg.enable_youtube_adblock);
    cfg.enable_hosts_adblock = read_bool(&key, "enableHostsAdBlock", cfg.enable_hosts_adblock);
    cfg.enable_system_hud = read_bool(&key, "enableSystemHud", cfg.enable_system_hud);
    cfg.enable_pomodoro = read_bool(&key, "enablePomodoro", cfg.enable_pomodoro);
    cfg.auto_hide_fullscreen = read_bool(&key, "autoHideFullscreen", cfg.auto_hide_fullscreen);
    cfg.offset_x = read_i32(&key, "offsetX", cfg.offset_x).clamp(-1000, 1000);
    cfg.offset_y = read_i32(&key, "offsetY", cfg.offset_y).clamp(0, 400);

    if let Ok(s) = key.get_value::<String, _>("accentMode") {
        if !s.trim().is_empty() {
            cfg.accent_mode = s.trim().to_string();
        }
    }
    if let Ok(s) = key.get_value::<String, _>("idleMode") {
        if !s.trim().is_empty() {
            cfg.idle_mode = s.trim().to_string();
        }
    }
    if let Ok(s) = key.get_value::<String, _>("styleTheme") {
        if !s.trim().is_empty() {
            cfg.style_theme = s.trim().to_string();
        }
    }
    if let Ok(s) = key.get_value::<String, _>("notchShape") {
        if !s.trim().is_empty() {
            cfg.notch_shape = s.trim().to_string();
        }
    }
    if let Ok(s) = key.get_value::<String, _>("dockPosition") {
        if !s.trim().is_empty() {
            cfg.dock_position = s.trim().to_string();
        }
    }
    if let Ok(s) = key.get_value::<String, _>("mediaDisplayMode") {
        if !s.trim().is_empty() {
            cfg.media_display_mode = s.trim().to_string();
        }
    }

    cfg
}

#[cfg(target_os = "windows")]
fn read_bool(key: &RegKey, name: &str, default: bool) -> bool {
    if let Ok(v) = key.get_value::<u32, _>(name) {
        return v != 0;
    }
    if let Ok(s) = key.get_value::<String, _>(name) {
        match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => return true,
            "0" | "false" | "no" | "off" => return false,
            _ => {}
        }
    }
    default
}

#[cfg(target_os = "windows")]
fn read_i32(key: &RegKey, name: &str, default: i32) -> i32 {
    if let Ok(v) = key.get_value::<u32, _>(name) {
        return v as i32;
    }
    if let Ok(s) = key.get_value::<String, _>(name) {
        if let Ok(parsed) = s.trim().parse::<i32>() {
            return parsed;
        }
    }
    default
}

#[cfg(not(target_os = "windows"))]
pub fn unix_settings_path() -> std::path::PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return std::path::PathBuf::from(xdg)
                .join("windhawk-rust")
                .join("island_settings.json");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    std::path::PathBuf::from(home)
        .join(".config")
        .join("windhawk-rust")
        .join("island_settings.json")
}

#[cfg(not(target_os = "windows"))]
pub fn load_settings_from_unix_json() -> IslandSettings {
    let mut cfg = IslandSettings::default();
    let Ok(text) = std::fs::read_to_string(unix_settings_path()) else {
        return cfg;
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&text) else {
        return cfg;
    };
    let get_bool = |k: &str, def: bool| -> bool {
        match map.get(k) {
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0) != 0,
            Some(serde_json::Value::String(s)) => matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            _ => def,
        }
    };
    let get_i32 = |k: &str, def: i32| -> i32 {
        match map.get(k) {
            Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(def as i64) as i32,
            Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(def),
            _ => def,
        }
    };
    let get_str = |k: &str, def: &str| -> String {
        map.get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| def.to_string())
    };

    cfg.enable_media = get_bool("enableMedia", cfg.enable_media);
    cfg.enable_notifications = get_bool("enableNotifications", cfg.enable_notifications);
    cfg.replace_windows_notifications = get_bool(
        "replaceWindowsNotifications",
        cfg.replace_windows_notifications,
    );
    cfg.enable_spotify_adblock = get_bool("enableSpotifyAdBlock", cfg.enable_spotify_adblock);
    cfg.enable_youtube_adblock = get_bool("enableYoutubeAdBlock", cfg.enable_youtube_adblock);
    cfg.enable_hosts_adblock = get_bool("enableHostsAdBlock", cfg.enable_hosts_adblock);
    cfg.enable_system_hud = get_bool("enableSystemHud", cfg.enable_system_hud);
    cfg.enable_pomodoro = get_bool("enablePomodoro", cfg.enable_pomodoro);
    cfg.auto_hide_fullscreen = get_bool("autoHideFullscreen", cfg.auto_hide_fullscreen);
    cfg.offset_x = get_i32("offsetX", cfg.offset_x).clamp(-1000, 1000);
    cfg.offset_y = get_i32("offsetY", cfg.offset_y).clamp(0, 400);
    cfg.accent_mode = get_str("accentMode", &cfg.accent_mode);
    cfg.idle_mode = get_str("idleMode", &cfg.idle_mode);
    cfg.style_theme = get_str("styleTheme", &cfg.style_theme);
    cfg.notch_shape = get_str("notchShape", &cfg.notch_shape);
    cfg.dock_position = get_str("dockPosition", &cfg.dock_position);
    cfg.media_display_mode = get_str("mediaDisplayMode", &cfg.media_display_mode);
    cfg
}
