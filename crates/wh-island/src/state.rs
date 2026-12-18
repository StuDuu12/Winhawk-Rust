use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_NOTIFICATION_HISTORY: usize = 20;
pub const MAX_CPU_HISTORY_SAMPLES: usize = 24;

/// Returns current Unix timestamp in milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaPlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone)]
pub struct MediaState {
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source_app: String,
    pub status: MediaPlaybackStatus,
    pub position_secs: f64,
    pub duration_secs: f64,
    /// Decoded RGBA8 album art pixels (width * height * 4 bytes).
    pub thumbnail_rgba: Option<Vec<u8>>,
    pub thumbnail_width: u32,
    pub thumbnail_height: u32,
    /// Monotonically incremented whenever thumbnail bytes change.
    pub thumbnail_id: u64,
    /// Dominant RGB accent color extracted from album art.
    pub accent_color: [u8; 3],
    /// True when the active session is currently playing an ad.
    pub is_ad: bool,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            active: false,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            source_app: String::new(),
            status: MediaPlaybackStatus::Stopped,
            position_secs: 0.0,
            duration_secs: 0.0,
            thumbnail_rgba: None,
            thumbnail_width: 0,
            thumbnail_height: 0,
            thumbnail_id: 0,
            accent_color: [29, 185, 84],
            is_ad: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AdBlockState {
    pub spotify_ad_muted: bool,
    pub youtube_ad_active: bool,
    pub hosts_shield_enabled: bool,
    pub hosts_shield_error: Option<String>,
    pub extension_installed: bool,
    pub extension_path: String,
    pub ads_blocked_count: u64,
    pub last_ad_event: Option<String>,
}

impl Default for AdBlockState {
    fn default() -> Self {
        Self {
            spotify_ad_muted: false,
            youtube_ad_active: false,
            hosts_shield_enabled: false,
            hosts_shield_error: None,
            extension_installed: false,
            extension_path: r"C:\ProgramData\WindhawkRust\Extensions\adshield".to_string(),
            ads_blocked_count: 0,
            last_ad_event: None,
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct NotificationBanner {
    pub id: u64,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: i64,
    pub accent_color: [u8; 3],
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SystemTelemetry {
    pub volume_percent: u8,
    pub is_muted: bool,
    pub volume_changed_at_ms: i64,
    pub battery_percent: Option<u8>,
    pub is_charging: bool,
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    /// Last 24 CPU % samples for live sparkline rendering.
    pub cpu_history: Vec<f32>,
    pub net_down_kbps: f32,
    pub net_up_kbps: f32,
}

impl Default for SystemTelemetry {
    fn default() -> Self {
        Self {
            volume_percent: 50,
            is_muted: false,
            volume_changed_at_ms: 0,
            battery_percent: None,
            is_charging: false,
            cpu_percent: 0.0,
            ram_percent: 0.0,
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            cpu_history: Vec::with_capacity(MAX_CPU_HISTORY_SAMPLES),
            net_down_kbps: 0.0,
            net_up_kbps: 0.0,
        }
    }
}

impl SystemTelemetry {
    /// Appends a CPU % sample to the 24-sample sparkline ring buffer.
    pub fn push_cpu_sample(&mut self, pct: f32) {
        let clamped = pct.clamp(0.0, 100.0);
        if self.cpu_history.len() >= MAX_CPU_HISTORY_SAMPLES {
            let overflow = self.cpu_history.len() + 1 - MAX_CPU_HISTORY_SAMPLES;
            self.cpu_history.drain(0..overflow);
        }
        self.cpu_history.push(clamped);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub enum PomodoroPhase {
    #[default]
    Idle,
    Focus,
    ShortBreak,
    LongBreak,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct PomodoroState {
    pub phase: PomodoroPhase,
    pub running: bool,
    pub remaining_secs: u32,
    pub total_secs: u32,
    pub completed_sessions: u32,
}

impl Default for PomodoroState {
    fn default() -> Self {
        Self {
            phase: PomodoroPhase::Idle,
            running: false,
            remaining_secs: 25 * 60,
            total_secs: 25 * 60,
            completed_sessions: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct IslandSettings {
    pub enable_media: bool,
    pub enable_notifications: bool,
    pub replace_windows_notifications: bool,
    pub enable_spotify_adblock: bool,
    pub enable_youtube_adblock: bool,
    pub enable_hosts_adblock: bool,
    pub enable_system_hud: bool,
    pub enable_pomodoro: bool,
    pub auto_hide_fullscreen: bool,
    pub offset_x: i32,
    pub offset_y: i32,
    pub accent_mode: String,
    pub idle_mode: String,
    pub style_theme: String,
    pub notch_shape: String,
    pub dock_position: String,
    pub media_display_mode: String,
}

impl Default for IslandSettings {
    fn default() -> Self {
        Self {
            enable_media: true,
            enable_notifications: true,
            replace_windows_notifications: true,
            enable_spotify_adblock: true,
            enable_youtube_adblock: true,
            enable_hosts_adblock: false,
            enable_system_hud: true,
            enable_pomodoro: true,
            auto_hide_fullscreen: true,
            offset_x: 0,
            offset_y: 0,
            accent_mode: "album".to_string(),
            idle_mode: "stealth".to_string(),
            style_theme: "liquid_glass".to_string(),
            notch_shape: "macbook_notch".to_string(),
            dock_position: "top_center".to_string(),
            media_display_mode: "auto_peek".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct IslandSnapshot {
    pub media: MediaState,
    pub adblock: AdBlockState,
    /// Legacy alias kept in sync with `notification_history`.
    pub notifications: Vec<NotificationBanner>,
    /// Captured Windows & Windhawk notification history (capped at 20, newest-first).
    pub notification_history: Vec<NotificationBanner>,
    pub unread_notifications: usize,
    pub active_toast: Option<NotificationBanner>,
    /// Duration (ms) of the currently active toast for smooth countdown progress bar rendering.
    pub toast_duration_ms: i64,
    /// Latest short single-line text snippet copied to the Windows clipboard.
    pub clipboard_preview: String,
    pub sysinfo: SystemTelemetry,
    pub pomodoro: PomodoroState,
    pub settings: IslandSettings,
    pub fullscreen_active: bool,
    pub revision: u64,
    next_notification_id: u64,
}

#[allow(dead_code)]
impl IslandSnapshot {
    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Pushes a notification into `notification_history` (capped at 20), increments unread count,
    /// and sets it as the active toast banner with `toast_duration_ms`.
    pub fn push_notification(
        &mut self,
        app_name: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
        accent_color: [u8; 3],
        ttl_ms: i64,
    ) -> u64 {
        self.next_notification_id = self.next_notification_id.wrapping_add(1);
        let id = self.next_notification_id;
        let now = now_ms();
        let duration = ttl_ms.max(1500);
        let banner = NotificationBanner {
            id,
            app_name: app_name.into(),
            title: title.into(),
            body: body.into(),
            timestamp_ms: now,
            accent_color,
            expires_at_ms: now + duration,
        };
        self.active_toast = Some(banner.clone());
        self.toast_duration_ms = duration;
        self.notification_history.insert(0, banner.clone());
        if self.notification_history.len() > MAX_NOTIFICATION_HISTORY {
            self.notification_history.truncate(MAX_NOTIFICATION_HISTORY);
        }
        self.notifications = self.notification_history.clone();
        self.unread_notifications = self
            .unread_notifications
            .saturating_add(1)
            .min(MAX_NOTIFICATION_HISTORY);
        self.bump_revision();
        id
    }

    /// Emits a lightweight transient toast (e.g., "Spotify Ad Muted ✓") without cluttering history.
    pub fn push_toast(
        &mut self,
        app_name: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
        accent_color: [u8; 3],
        ttl_ms: i64,
    ) -> u64 {
        self.next_notification_id = self.next_notification_id.wrapping_add(1);
        let id = self.next_notification_id;
        let now = now_ms();
        let duration = ttl_ms.max(1500);
        self.active_toast = Some(NotificationBanner {
            id,
            app_name: app_name.into(),
            title: title.into(),
            body: body.into(),
            timestamp_ms: now,
            accent_color,
            expires_at_ms: now + duration,
        });
        self.toast_duration_ms = duration;
        self.bump_revision();
        id
    }

    /// Emits a realistic sample notification for testing Windows Notification Replacement.
    pub fn push_test_notification(&mut self) -> u64 {
        self.push_notification(
            "Windhawk Rust",
            "Thông báo mới từ Windows",
            "Dynamic Island đã thay thế thông báo gốc mượt mà ở 165Hz!",
            [255, 107, 157],
            5000,
        )
    }

    pub fn dismiss_active_toast(&mut self) {
        if self.active_toast.is_some() {
            self.active_toast = None;
            self.toast_duration_ms = 0;
            self.bump_revision();
        }
    }

    pub fn mark_notifications_read(&mut self) {
        if self.unread_notifications > 0 {
            self.unread_notifications = 0;
            self.bump_revision();
        }
    }

    pub fn dismiss_notification(&mut self, id: u64) {
        if self.active_toast.as_ref().map(|t| t.id) == Some(id) {
            self.active_toast = None;
            self.toast_duration_ms = 0;
        }
        self.notification_history.retain(|n| n.id != id);
        self.notifications.retain(|n| n.id != id);
        if self.unread_notifications > self.notification_history.len() {
            self.unread_notifications = self.notification_history.len();
        }
        self.bump_revision();
    }

    pub fn clear_notifications(&mut self) {
        self.active_toast = None;
        self.toast_duration_ms = 0;
        self.notification_history.clear();
        self.notifications.clear();
        self.unread_notifications = 0;
        self.bump_revision();
    }

    /// Expires active_toast if past its deadline. Returns true if state changed.
    pub fn expire_toast_if_needed(&mut self, current_ms: i64) -> bool {
        if let Some(toast) = &self.active_toast {
            if current_ms >= toast.expires_at_ms {
                self.active_toast = None;
                self.toast_duration_ms = 0;
                self.bump_revision();
                return true;
            }
        }
        false
    }
}

/// Commands dispatched from the Dynamic Island UI to background service threads.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum IslandCommand {
    MediaPlayPause,
    MediaNext,
    MediaPrevious,
    SetMasterVolume(u8),
    ToggleMasterMute,
    ToggleSpotifyAdBlock(bool),
    ToggleYoutubeAdBlock(bool),
    ToggleHostsAdBlock(bool),
    GenerateAdShieldExtension,
    DismissActiveToast,
    DismissNotification(u64),
    ClearNotifications,
    ToggleReplaceWinNotif,
    SendTestNotification,
    LockWorkstation,
    OpenClipboardHistory,
    ReloadSettings(IslandSettings),
    Shutdown,
}

pub type SharedIslandState = Arc<RwLock<IslandSnapshot>>;

pub fn new_shared_state(settings: IslandSettings) -> SharedIslandState {
    let mut snap = IslandSnapshot::default();
    snap.settings = settings;
    Arc::new(RwLock::new(snap))
}
