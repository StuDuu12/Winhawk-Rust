//! Hourly unattended Windhawk Rust update check, run by the Windows service.

use crate::events::OwnedHandle;
use crate::state::DEFAULT_APPDATA_DIR;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FIRST_CHECK_MS: u32 = 5 * 60 * 1000;
const CHECK_INTERVAL_MS: u32 = 60 * 60 * 1000;

/// Starts `WindhawkRust.exe --auto-update`, which checks, verifies and installs new releases.
/// Never waits for it: the installer it launches stops this service.
pub fn spawn_app_update_thread(shutdown_event: Arc<OwnedHandle>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let app = Path::new(DEFAULT_APPDATA_DIR).join("WindhawkRust.exe");
        let mut wait_ms = FIRST_CHECK_MS;
        while unsafe { WaitForSingleObject(shutdown_event.raw(), wait_ms) } != WAIT_OBJECT_0 {
            let _ = Command::new(&app)
                .arg("--auto-update")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            wait_ms = CHECK_INTERVAL_MS;
        }
    })
}
