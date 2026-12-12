use anyhow::{bail, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ACCESS_DENIED, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    InitializeSecurityDescriptor, SetSecurityDescriptorDacl, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    EVENT_ALL_ACCESS, EVENT_MODIFY_STATE,
};

pub const SYNCHRONIZE: u32 = 0x0010_0000;

pub const GLOBAL_UNLOAD_EVENT: &str = r"Global\WindhawkRustUnloadEvent";
pub const LOCAL_UNLOAD_EVENT: &str = r"Local\WindhawkRustUnloadEvent";

pub const GLOBAL_PAUSE_EVENT: &str = r"Global\WindhawkRustPauseEvent";
pub const LOCAL_PAUSE_EVENT: &str = r"Local\WindhawkRustPauseEvent";

pub const GLOBAL_RELOAD_EVENT: &str = r"Global\WindhawkRustReloadEvent";
pub const LOCAL_RELOAD_EVENT: &str = r"Local\WindhawkRustReloadEvent";

pub const GLOBAL_STOP_EVENT: &str = r"Global\WindhawkRustStopEvent";
pub const LOCAL_STOP_EVENT: &str = r"Local\WindhawkRustStopEvent";

const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// RAII wrapper for a Win32 `HANDLE`.
pub struct OwnedHandle(HANDLE);

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    pub fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }

    pub fn is_signaled(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }

    pub fn set(&self) -> Result<()> {
        let ok = unsafe { SetEvent(self.0) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            bail!("SetEvent failed with Win32 error {err}");
        }
        Ok(())
    }

    pub fn reset(&self) -> Result<()> {
        let ok = unsafe { ResetEvent(self.0) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            bail!("ResetEvent failed with Win32 error {err}");
        }
        Ok(())
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Create or open a named Win32 event with a permissive NULL DACL so both Session 0
/// LocalSystem services and Session 1 user-mode injected processes/tray apps can access it.
pub fn create_permissive_event(
    name: &str,
    manual_reset: bool,
    initial_state: bool,
) -> Result<OwnedHandle> {
    let wide = to_wide_null(name);
    let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let init_ok = unsafe {
        InitializeSecurityDescriptor(
            (&mut sd as *mut SECURITY_DESCRIPTOR).cast(),
            SECURITY_DESCRIPTOR_REVISION,
        )
    };
    if init_ok == 0 {
        let err = unsafe { GetLastError() };
        bail!("InitializeSecurityDescriptor failed: Win32 error {err}");
    }

    let dacl_ok = unsafe {
        SetSecurityDescriptorDacl(
            (&mut sd as *mut SECURITY_DESCRIPTOR).cast(),
            1 as BOOL,
            null_mut(),
            0 as BOOL,
        )
    };
    if dacl_ok == 0 {
        let err = unsafe { GetLastError() };
        bail!("SetSecurityDescriptorDacl failed: Win32 error {err}");
    }

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: (&mut sd as *mut SECURITY_DESCRIPTOR).cast(),
        bInheritHandle: 0,
    };

    let handle = unsafe {
        CreateEventW(
            &sa,
            if manual_reset { 1 } else { 0 },
            if initial_state { 1 } else { 0 },
            wide.as_ptr(),
        )
    };

    if let Some(owned) = OwnedHandle::new(handle) {
        return Ok(owned);
    }

    let err = unsafe { GetLastError() };
    if err == ERROR_ACCESS_DENIED {
        // Fallback: try opening existing event with modify/sync permissions.
        let opened = unsafe {
            OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZE, 0, wide.as_ptr())
        };
        if let Some(owned) = OwnedHandle::new(opened) {
            return Ok(owned);
        }
    }

    bail!("CreateEventW({name}) failed with Win32 error {err}")
}

/// Open an existing named Win32 event if present.
pub fn open_event(name: &str, access: u32) -> Option<OwnedHandle> {
    let wide = to_wide_null(name);
    let handle = unsafe { OpenEventW(access, 0, wide.as_ptr()) };
    OwnedHandle::new(handle)
}

/// Holds the pair of Global + Local events for seamless Session 0 <-> Session 1 and non-admin testing.
pub struct DualEvent {
    global: Option<OwnedHandle>,
    local: Option<OwnedHandle>,
}

impl DualEvent {
    pub fn create_or_open(
        global_name: &str,
        local_name: &str,
        manual_reset: bool,
        initial_state: bool,
    ) -> Self {
        let global = create_permissive_event(global_name, manual_reset, initial_state).ok();
        let local = create_permissive_event(local_name, manual_reset, initial_state).ok();
        Self { global, local }
    }

    pub fn is_signaled(&self) -> bool {
        self.global.as_ref().is_some_and(|h| h.is_signaled())
            || self.local.as_ref().is_some_and(|h| h.is_signaled())
    }

    pub fn set(&self) {
        if let Some(h) = &self.global {
            let _ = h.set();
        }
        if let Some(h) = &self.local {
            let _ = h.set();
        }
    }

    pub fn reset(&self) {
        if let Some(h) = &self.global {
            let _ = h.reset();
        }
        if let Some(h) = &self.local {
            let _ = h.reset();
        }
    }

    pub fn has_any(&self) -> bool {
        self.global.is_some() || self.local.is_some()
    }

    pub fn push_handles(&self, out: &mut Vec<HANDLE>) {
        if let Some(h) = &self.global {
            out.push(h.raw());
        }
        if let Some(h) = &self.local {
            out.push(h.raw());
        }
    }
}

/// Kernel-block until any handle in `handles` is signaled or `timeout` elapses (0% CPU idle).
/// Returns `true` if one of the handles woke the wait, `false` on timeout.
pub fn wait_any_handles(handles: &[HANDLE], timeout: Duration) -> bool {
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    if handles.is_empty() {
        std::thread::sleep(timeout);
        return false;
    }
    let count = handles.len().min(64) as u32;
    let res = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, ms) };
    res >= WAIT_OBJECT_0 && res < WAIT_OBJECT_0 + count
}

/// Signal all injected `windhawk.dll` instances to cleanly unload mods and detach.
/// Holds the manual-reset event signaled for `hold_duration` so every watcher thread observes it,
/// then resets it so future injections start clean.
pub fn signal_eject_all(hold_duration: Duration) -> Result<Vec<String>> {
    let mut signaled = Vec::new();

    let global = create_permissive_event(GLOBAL_UNLOAD_EVENT, true, false).ok();
    let local = create_permissive_event(LOCAL_UNLOAD_EVENT, true, false).ok();

    if let Some(h) = &global {
        h.set()?;
        signaled.push(GLOBAL_UNLOAD_EVENT.to_string());
    }
    if let Some(h) = &local {
        h.set()?;
        signaled.push(LOCAL_UNLOAD_EVENT.to_string());
    }

    if signaled.is_empty() {
        bail!("Failed to create or open either Global or Local WindhawkRust unload event");
    }

    if !hold_duration.is_zero() {
        std::thread::sleep(hold_duration);
    }

    if let Some(h) = &global {
        let _ = h.reset();
    }
    if let Some(h) = &local {
        let _ = h.reset();
    }

    Ok(signaled)
}

/// Set or clear the global/local engine pause event.
pub fn set_engine_paused(paused: bool) -> Result<()> {
    let ev = DualEvent::create_or_open(GLOBAL_PAUSE_EVENT, LOCAL_PAUSE_EVENT, true, paused);
    if !ev.has_any() {
        bail!("Failed to create or open WindhawkRust pause event");
    }
    if paused {
        ev.set();
    } else {
        ev.reset();
    }
    Ok(())
}

/// Check whether the engine pause event is currently signaled.
pub fn is_engine_paused() -> bool {
    let global_sig = open_event(GLOBAL_PAUSE_EVENT, SYNCHRONIZE)
        .is_some_and(|h| h.is_signaled());
    let local_sig = open_event(LOCAL_PAUSE_EVENT, SYNCHRONIZE)
        .is_some_and(|h| h.is_signaled());
    global_sig || local_sig
}

/// Signal the running daemon and injected DLLs to reload mod rules/settings.
pub fn signal_reload_all() -> Result<()> {
    let ev = DualEvent::create_or_open(GLOBAL_RELOAD_EVENT, LOCAL_RELOAD_EVENT, true, false);
    if !ev.has_any() {
        bail!("Failed to create or open WindhawkRust reload event");
    }
    ev.set();
    std::thread::sleep(Duration::from_millis(250));
    ev.reset();
    Ok(())
}

/// Signal any foreground `--run` daemon to stop gracefully.
pub fn signal_stop_daemon() -> Result<()> {
    let mut any = false;
    if let Some(h) = open_event(GLOBAL_STOP_EVENT, EVENT_ALL_ACCESS)
        .or_else(|| open_event(GLOBAL_STOP_EVENT, EVENT_MODIFY_STATE))
    {
        let _ = h.set();
        any = true;
    }
    if let Some(h) = open_event(LOCAL_STOP_EVENT, EVENT_ALL_ACCESS)
        .or_else(|| open_event(LOCAL_STOP_EVENT, EVENT_MODIFY_STATE))
    {
        let _ = h.set();
        any = true;
    }
    if !any {
        let _ = null::<u16>();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_permissive_local_event_lifecycle() {
        let name = format!(r"Local\WindhawkRustTestEvent_{}", std::process::id());
        let ev = create_permissive_event(&name, true, false).expect("create event");
        assert!(!ev.is_signaled());
        ev.set().expect("set event");
        assert!(ev.is_signaled());

        let opened = open_event(&name, SYNCHRONIZE).expect("open event");
        assert!(opened.is_signaled());

        ev.reset().expect("reset event");
        assert!(!opened.is_signaled());
    }
}
