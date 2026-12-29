<p align="center">
  <img src="assets/icon.png" alt="Windhawk Rust Icon" width="128" height="128" />
</p>

<h1 align="center">Windhawk Rust</h1>

<p align="center">
  <strong>Pure-Rust Standalone Windhawk Engine + Cross-Platform Dynamic Island</strong><br/>
  Native Windows 11 Mod Engine &amp; Manager &bull; macOS &amp; Ubuntu/Linux Dynamic Island + Studio
</p>

<p align="center">
  <a href="https://github.com/StuDuu12/Winhawk-Rust/actions/workflows/release.yml">
    <img src="https://github.com/StuDuu12/Winhawk-Rust/actions/workflows/release.yml/badge.svg" alt="Cross-Platform Build" />
  </a>
</p>

---

## Features

- **Pure-Rust Standalone Engine (Windows 11)**:
  - `wh-engine` (`windhawk.dll` + `windhawk.lib`): 29 C ABI exports, `iced-x86` x64 hooking, streaming PDB resolver, kernel-blocking `RegNotifyChangeKeyValue` live reload, and clean `FreeLibraryAndExitThread` self-unload.
  - `wh-daemon` (`windhawk-rust-daemon.exe`): Windows Service + System Tray + 24/7 Realtime Origin Sync (`ETag` conditional requests) + Custom Mod Studio (`local-*` protected mods).
  - `winhawk-rust` (`WindhawkRust.exe`): Modern Obsidian Dark / Crisp Light `egui` desktop UI with Always-Admin manifest, live search, Settings editor, and Source editor.
- **Dynamic Island (`wh-island` — Windows, macOS, Ubuntu/Linux)**:
  - **7 Visual Styles**: Apple OLED Titanium, Sakura Anime Starlight, Cyberpunk Neon Pulse, Aurora Borealis Glass, Warm Sunset Gold, Frosted Light Glass, Pure Minimal Monochrome.
  - **3 Hardware Shapes**: MacBook Notch (concave top ears), iPhone Floating Pill, Sleek Top Bar — all with plush analytical SDF rounding and 60–165Hz spring physics.
  - **3-Stage Thumbnail Catcher**: Instant GSMTC artwork → late-arriving retry → WinHTTP iTunes/Deezer online fallback.
  - **Spotify & YouTube AdShield**: Real-time per-process Core Audio ad-mute (Windows), YouTube auto-skip, and companion MV3 browser extension.
  - **System HUD & Focus**: Live Volume, Battery + AC charge toast, CPU sparkline, RAM, Network, Pomodoro timer, and Notification Center.
  - **Multi-Language Typography**: Automatic fallback for Vietnamese, Japanese, Chinese, Korean, Thai, and Emoji.

---

## Platform Downloads (GitHub Actions / Releases)

Every push to `main` and every `v*` tag automatically builds native packages via [`.github/workflows/release.yml`](.github/workflows/release.yml):

| Platform | Artifact | Contents |
| :--- | :--- | :--- |
| **Windows 11 (x64)** | `WindhawkRust-windows-x64.zip` | `WindhawkRust.exe`, `windhawk-rust-island.exe`, `windhawk-rust-daemon.exe`, `windhawk.dll`, `windhawk.lib` |
| **macOS (Apple Silicon)** | `WindhawkRust-macos-arm64.dmg` | `Windhawk Rust.app` (with `.icns` icon) + `windhawk-rust-island` |
| **Ubuntu / Linux (x64)** | `windhawk-rust_<version>_amd64.deb` & `.tar.gz` | `/usr/bin/winhawk-rust`, `/usr/bin/windhawk-rust-island`, `.desktop` entry & 512×512 icon |

---

## Building From Source

### Windows (Full Workspace)
```powershell
cargo build --release --workspace
```

### macOS
```bash
cargo build --release -p winhawk-rust -p wh-island
```

### Ubuntu / Linux
```bash
sudo apt-get update && sudo apt-get install -y \
  libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libssl-dev pkg-config playerctl
cargo build --release -p winhawk-rust -p wh-island
```
