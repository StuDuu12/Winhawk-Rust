// ==WindhawkMod==
// @id              local-dynamic-island
// @name            Dynamic Island + Spotify & YouTube AdShield
// @description     macOS/iOS-style Dynamic Island notch for Windows 11 with Windows Notification Replacement, Notification Center, live Media Controls, System HUD + CPU Sparkline, Pomodoro Focus Timer, Quick Tools, and built-in Spotify & YouTube AdShield.
// @version         1.1.0
// @author          Windhawk Rust Studio
// @include         explorer.exe
// @architecture    x86-64
// @compilerOptions -lole32
// ==/WindhawkMod==

// ==WindhawkModReadme==
/*
# Dynamic Island + Spotify & YouTube AdShield (v1.1.0)

Mang **Dynamic Island** rộng rãi, sắc nét HiDPI (`720×340`) chuẩn phong cách **DesignBookmark Motion + Anime Starlight Glass** lên Windows 11 — chạy thuần Rust (`windhawk-rust-island.exe`), đồng bộ 1:1 `DwmFlush()` VSync (165Hz), siêu nhẹ RAM và 0% CPU khi idle.

A pure-Rust, ultra-lightweight **Dynamic Island** overlay for Windows 11 with tactile spring physics, Windows Notification Replacement, Notification Center, album-art ambient glow, System HUD + CPU Sparkline, Pomodoro timer, Quick Tools, and Cốc Cốc-style Spotify & YouTube AdShield.

---

## Tính năng chính / Key Features

1. **Thay thế thông báo Windows & Notification Center (Mới ở v1.1.0)**
   - Tự động bắt thông báo Windows (App, Tiêu đề, Nội dung) và hiển thị mượt mà ngay trên Dynamic Island (`560×92`) với thanh đếm ngược + nút đóng `×`, đồng thời ẩn popup gốc ở góc phải dưới màn hình khi bật **Replace Windows Notifications**.
   - Tab **Notifications** lưu lịch sử 20 thông báo gần nhất, hiện huy hiệu `🔔 N` chưa đọc ngay trên Idle Pill, hỗ trợ **Test Alert**, **Clear All**, và bật/tắt thay thế thông báo gốc 1 click.
2. **Media & 6-Bar Neon Equalizer (Spotify / YouTube / Chrome / Edge / Brave)**
   - Hiển thị ảnh bìa bo tròn (`40×40` thu gọn / `96×96` mở rộng), tên bài hát, nghệ sĩ, sóng nhạc 6 cột đồng bộ màu chủ đạo của ảnh bìa.
   - Điều khiển **Prev / Play-Pause / Next** và thanh tiến trình `mm:ss / mm:ss` trực tiếp.
3. **Spotify & YouTube AdShield (Chặn quảng cáo kiểu Cốc Cốc)**
   - **Spotify Real-Time Ad-Mute**: Tự động phát hiện quảng cáo Spotify và tắt tiếng riêng `Spotify.exe`, bật lại ngay khi vào bài hát kế tiếp + hiện toast `Spotify Ad Muted ✓`.
   - **YouTube Ad Auto-Skip & Mute**: Tự động bỏ qua quảng cáo YouTube + tạo sẵn **MV3 Browser Extension** tại `C:\ProgramData\WindhawkRust\Extensions\adshield\`.
   - **Safe Managed `hosts` Ad-Shield**: Chặn tên miền quảng cáo an toàn (không bao giờ làm hỏng đăng nhập Spotify hay phát video YouTube).
4. **System HUD + CPU Sparkline**
   - Thanh âm lượng kéo thả trực tiếp + nút Mute.
   - 4 thẻ thông số trực quan: **Battery % + AC**, **CPU % kèm đồ thị Sparkline realtime**, **RAM % (Used/Total GB)**, và **Net ↓/↑ KB/s**.
5. **Focus & Quick Tools (Pomodoro + 6 nút nhanh)**
   - Đồng hồ đếm ngược Pomodoro `25:00` (Focus/Break, Start/Pause/Reset) hiện ngay trên Idle Pill.
   - 6 nút nhanh **2×3**: *Snip Screen*, *Clipboard* (xem nhanh nội dung vừa copy / mở `Win+V`), *Mute Audio*, *Lock PC*, *AdShield*, và *Windhawk UI*.

---

## Ghi chú / Notes
- Bật/tắt mod này sẽ tự động khởi chạy hoặc tắt `C:\ProgramData\WindhawkRust\windhawk-rust-island.exe` một cách an toàn.
- Mọi thay đổi trong tab **Settings** sẽ được áp dụng trực tiếp ngay lập tức (hot-reload).
*/
// ==/WindhawkModReadme==

// ==WindhawkModSettings==
/*
- dockPosition: top_center
  $name: Dynamic Island Position (Vị trí hiển thị)
  $description: Choose where the Dynamic Island docks (Bottom Center above Taskbar never overlaps browser tabs!).
  $options:
  - top_center: Top Center (Mép trên giữa - kiểu MacBook/iPhone)
  - bottom_center: Bottom Center (Đáy giữa ngay trên Taskbar - không đè tab trình duyệt)
  - top_right: Top Right (Góc trên bên phải)
  - bottom_right: Bottom Right (Góc dưới bên phải trên khay hệ thống)
- mediaDisplayMode: auto_peek
  $name: Media Compact Mode (Chế độ hiện khi nghe nhạc)
  $description: Auto-Peek shows track info for 3.5s on song change then tucks into a tiny edge handle with micro equalizer so browser tabs stay 100% clear!
  $options:
  - auto_peek: Auto-Peek 3.5s (Đổi bài mới hiện 3.5s rồi thu thành thanh mảnh 96x10px)
  - ultra_compact: Ultra-Compact iPhone Capsule (Viên siêu nhỏ 164x30px chỉ bìa + sóng nhạc)
  - full_compact: Full Compact Bar (Luôn hiện thanh nhạc đầy đủ 340x48px)
- styleTheme: liquid_glass
  $name: Dynamic Island Visual Style
  $description: Choose the visual theme for the Dynamic Island (updates live immediately on Save!).
  $options:
  - liquid_glass: Liquid Glass (iOS 26 Kính lỏng phản xạ ánh sáng)
  - apple_oled: Apple OLED Titanium (Đen nguyên khối sang trọng)
  - sakura_anime: Sakura Anime Starlight (Hồng Sakura - Tím - Xanh)
  - cyberpunk_neon: Cyberpunk Neon Pulse (Cyber Cyan - Hot Magenta)
  - aurora_glass: Aurora Borealis Glass (Cực quang Lục - Ngọc lam)
  - sunset_amber: Warm Sunset Gold (Hoàng hôn Vàng Cam - San hô)
  - frosted_light: Frosted Light Glass (Kính mờ trắng sáng macOS)
  - minimal_stealth: Pure Minimal Monochrome (Tối giản Trắng - Đen)
- notchShape: macbook_notch
  $name: Dynamic Island Shape
  $description: Choose the hardware silhouette of the Dynamic Island.
  $options:
  - macbook_notch: MacBook Notch (Sát mép trên + tai bo lõm)
  - floating_pill: iPhone Floating Pill (Viên thuốc nổi bo 4 góc)
  - compact_bar: Sleek Top Bar (Thanh bo tròn sát mép trên)
- accentMode: album
  $name: Accent Glow Mode
  $description: Choose how the Dynamic Island border/equalizer accent color is picked.
  $options:
  - album: Dynamic (Match Album Art)
  - cyan: Cyber Cyan
  - emerald: AdShield Emerald
  - violet: Neon Violet
  - monochrome: Pure Monochrome
- idleMode: stealth
  $name: Idle Mode
  $description: Appearance of the Dynamic Island when no media or notification is active.
  $options:
  - stealth: Stealth Bezel (Ẩn hòa vào mép trên laptop)
  - always_clock: Always Visible Pill (Luôn hiện Đồng hồ + Pin)
  - minimal: Minimal Notch Dot
  - hidden: Auto-Hide Completely
- enableMedia: true
  $name: Media Controls & Equalizer
  $description: Show live Spotify / YouTube / browser playback with album art and animated equalizer.
- enableNotifications: true
  $name: Live Notifications Banner & Notification Center
  $description: Display incoming Windows notifications and Windhawk Rust alerts on the Island and store history.
- replaceWindowsNotifications: true
  $name: Replace Native Windows Notifications
  $description: Capture native Windows bottom-right toast popups and display them exclusively on the Dynamic Island instead.
- enableSpotifyAdBlock: true
  $name: Spotify Real-Time Ad Mute
  $description: Automatically mute Spotify.exe during audio ads and unmute instantly when music resumes.
- enableYoutubeAdBlock: true
  $name: YouTube Ad Auto-Skip & MV3 Extension
  $description: Auto-skip/mute YouTube ads and keep the companion MV3 browser extension generated in ProgramData\WindhawkRust\Extensions\adshield.
- enableHostsAdBlock: false
  $name: Safe Managed Hosts Ad-Shield
  $description: Block verified safe Spotify/YouTube ad & telemetry domains in Windows hosts file (requires Administrator; never breaks playback).
- enableSystemHud: true
  $name: System HUD (Volume / Battery / CPU / RAM / Net)
  $description: Show volume change HUD toasts and live System HUD tab in the expanded Island.
- enablePomodoro: true
  $name: Pomodoro Focus Timer
  $description: Enable the built-in 25-minute Pomodoro timer and Focus & Tools tab.
- autoHideFullscreen: true
  $name: Auto-Hide in Fullscreen Apps & Games
  $description: Automatically hide the Dynamic Island when a fullscreen game or video is active.
- offsetX: 0
  $name: Horizontal Offset (px)
  $description: Fine-tune horizontal position from top-center (negative = left, positive = right).
- offsetY: 0
  $name: Top Margin / Vertical Offset (px)
  $description: Distance in pixels from the top edge of the primary monitor.
*/
// ==/WindhawkModSettings==

#include <windows.h>

#include <string>

namespace {

constexpr PCWSTR kIslandExePath = L"C:\\ProgramData\\WindhawkRust\\windhawk-rust-island.exe";
constexpr PCWSTR kIslandMutexName = L"Local\\WindhawkRustIslandMutex";
constexpr PCWSTR kIslandReloadEventName = L"Local\\WindhawkRustIslandReloadEvent";
constexpr PCWSTR kIslandStopEventName = L"Local\\WindhawkRustIslandStopEvent";

bool IsIslandRunning() {
    HANDLE hMutex = OpenMutexW(SYNCHRONIZE, FALSE, kIslandMutexName);
    if (hMutex) {
        CloseHandle(hMutex);
        return true;
    }
    return false;
}

bool SignalNamedEvent(PCWSTR eventName) {
    HANDLE hEvent = OpenEventW(EVENT_MODIFY_STATE, FALSE, eventName);
    if (!hEvent) {
        return false;
    }
    BOOL ok = SetEvent(hEvent);
    CloseHandle(hEvent);
    return ok != FALSE;
}

bool LaunchIslandProcess() {
    if (IsIslandRunning()) {
        Wh_Log(L"Dynamic Island is already running; signaling reload.");
        SignalNamedEvent(kIslandReloadEventName);
        return true;
    }

    DWORD attrs = GetFileAttributesW(kIslandExePath);
    if (attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_DIRECTORY)) {
        Wh_Log(L"Dynamic Island executable not found at %s", kIslandExePath);
        return false;
    }

    STARTUPINFOW si{};
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_SHOWNOACTIVATE;

    PROCESS_INFORMATION pi{};
    std::wstring cmdLine = std::wstring(L"\"") + kIslandExePath + L"\"";

    BOOL created = CreateProcessW(
        kIslandExePath,
        cmdLine.data(),
        nullptr,
        nullptr,
        FALSE,
        CREATE_NO_WINDOW | DETACHED_PROCESS,
        nullptr,
        L"C:\\ProgramData\\WindhawkRust",
        &si,
        &pi
    );

    if (!created) {
        Wh_Log(L"Failed to launch Dynamic Island (error=%lu)", GetLastError());
        return false;
    }

    Wh_Log(L"Launched Dynamic Island process (PID=%lu)", pi.dwProcessId);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return true;
}

}  // namespace

BOOL Wh_ModInit() {
    Wh_Log(L"local-dynamic-island: Wh_ModInit");
    // Launch the standalone Dynamic Island companion process (safe & non-blocking).
    LaunchIslandProcess();
    return TRUE;
}

void Wh_ModSettingsChanged() {
    Wh_Log(L"local-dynamic-island: Wh_ModSettingsChanged");
    if (!SignalNamedEvent(kIslandReloadEventName)) {
        // If the overlay wasn't running yet, start it now.
        LaunchIslandProcess();
    }
}

void Wh_ModBeforeUninit() {
    Wh_Log(L"local-dynamic-island: Wh_ModBeforeUninit -> signaling stop");
    SignalNamedEvent(kIslandStopEventName);
}

void Wh_ModUninit() {
    Wh_Log(L"local-dynamic-island: Wh_ModUninit");
    SignalNamedEvent(kIslandStopEventName);
}
