use crate::events::to_wide_null;
use crate::injector::{run_daemon_loop, DaemonConfig};
use crate::state::{StandalonePaths, SERVICE_NAME};
use anyhow::{bail, Context, Result};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW,
    SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW, SC_HANDLE,
    SC_MANAGER_ALL_ACCESS, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STATUS_HANDLE, SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};

const SERVICE_DISPLAY_NAME: &str = "Windhawk Rust Engine";
const SERVICE_DESCRIPTION_TEXT: &str =
    "Pure-Rust Windhawk mod injection daemon and process watcher service.";
const NO_ERROR: u32 = 0;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

struct ScHandleGuard(SC_HANDLE);

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

/// Global stop flag and status handle used by the Win32 SCM callback.
struct ServiceControlContext {
    stop_flag: Arc<AtomicBool>,
    status_handle: std::sync::atomic::AtomicUsize,
}

static SERVICE_CTX: OnceLock<ServiceControlContext> = OnceLock::new();

fn report_service_status(
    handle: SERVICE_STATUS_HANDLE,
    current_state: u32,
    win32_exit_code: u32,
    wait_hint_ms: u32,
    checkpoint: u32,
) {
    if handle.is_null() {
        return;
    }
    let controls_accepted = if current_state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: current_state,
        dwControlsAccepted: controls_accepted,
        dwWin32ExitCode: win32_exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: checkpoint,
        dwWaitHint: wait_hint_ms,
    };
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn service_ctrl_handler(
    dw_control: u32,
    _dw_event_type: u32,
    _lp_event_data: *mut c_void,
    _lp_context: *mut c_void,
) -> u32 {
    match dw_control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(ctx) = SERVICE_CTX.get() {
                let h = ctx.status_handle.load(Ordering::SeqCst) as SERVICE_STATUS_HANDLE;
                report_service_status(h, SERVICE_STOP_PENDING, NO_ERROR, 5000, 1);
                ctx.stop_flag.store(true, Ordering::SeqCst);
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(
    _dw_num_services_args: u32,
    _lp_service_arg_vectors: *mut *mut u16,
) {
    let svc_name = to_wide_null(SERVICE_NAME);
    let status_handle = RegisterServiceCtrlHandlerExW(
        svc_name.as_ptr(),
        Some(service_ctrl_handler),
        null_mut(),
    );
    if status_handle.is_null() {
        return;
    }

    let ctx = SERVICE_CTX.get_or_init(|| ServiceControlContext {
        stop_flag: Arc::new(AtomicBool::new(false)),
        status_handle: std::sync::atomic::AtomicUsize::new(0),
    });
    ctx.status_handle
        .store(status_handle as usize, Ordering::SeqCst);
    ctx.stop_flag.store(false, Ordering::SeqCst);

    report_service_status(status_handle, SERVICE_START_PENDING, NO_ERROR, 3000, 1);

    let paths = StandalonePaths::discover();
    let cfg = DaemonConfig::service(paths);

    report_service_status(status_handle, SERVICE_RUNNING, NO_ERROR, 0, 0);

    let exit_code = match run_daemon_loop(cfg, ctx.stop_flag.clone()) {
        Ok(()) => NO_ERROR,
        Err(_) => 1,
    };

    report_service_status(status_handle, SERVICE_STOPPED, exit_code, 0, 0);
}

/// Entry point for `--service`: connects to Windows SCM via `StartServiceCtrlDispatcherW`.
pub fn run_as_windows_service() -> Result<()> {
    let mut svc_name = to_wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: svc_name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];

    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        bail!(
            "StartServiceCtrlDispatcherW failed with Win32 error {err} (note: --service must be launched by Windows SCM; use --run for interactive mode)"
        );
    }
    Ok(())
}

fn open_scm(access: u32) -> Result<ScHandleGuard> {
    let h = unsafe { OpenSCManagerW(null(), null(), access) };
    if h.is_null() {
        let err = unsafe { GetLastError() };
        if err == 5 {
            bail!("OpenSCManagerW failed: Access Denied (Administrator privileges required)");
        }
        bail!("OpenSCManagerW failed with Win32 error {err}");
    }
    Ok(ScHandleGuard(h))
}

/// Install (or update) the `WindhawkRust` Windows Service (LocalSystem, Automatic start).
pub fn install_service() -> Result<String> {
    let exe = std::env::current_exe().context("Failed to locate current executable path")?;
    let bin_path = format!("\"{}\" --service", exe.display());

    let scm = open_scm(SC_MANAGER_ALL_ACCESS)?;
    let name_w = to_wide_null(SERVICE_NAME);
    let display_w = to_wide_null(SERVICE_DISPLAY_NAME);
    let bin_w = to_wide_null(&bin_path);

    let svc = unsafe {
        CreateServiceW(
            scm.0,
            name_w.as_ptr(),
            display_w.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            bin_w.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(), // LocalSystem account
            null(),
        )
    };

    if svc.is_null() {
        let err = unsafe { GetLastError() };
        if err == 1073 {
            bail!(
                "Service '{SERVICE_NAME}' already exists. Run --uninstall-service first to reinstall."
            );
        }
        bail!("CreateServiceW failed with Win32 error {err}");
    }
    let svc_guard = ScHandleGuard(svc);

    let mut desc_w = to_wide_null(SERVICE_DESCRIPTION_TEXT);
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: desc_w.as_mut_ptr(),
    };
    unsafe {
        ChangeServiceConfig2W(
            svc_guard.0,
            SERVICE_CONFIG_DESCRIPTION,
            (&desc as *const SERVICE_DESCRIPTIONW).cast(),
        );
    }

    Ok(format!(
        "Installed service '{SERVICE_NAME}' (LocalSystem, Automatic) -> {bin_path}"
    ))
}

/// Stop (if running) and delete the `WindhawkRust` Windows Service.
pub fn uninstall_service() -> Result<String> {
    let scm = open_scm(SC_MANAGER_ALL_ACCESS)?;
    let name_w = to_wide_null(SERVICE_NAME);

    let svc = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(format!("Service '{SERVICE_NAME}' is not installed."));
        }
        bail!("OpenServiceW({SERVICE_NAME}) failed with Win32 error {err}");
    }
    let svc_guard = ScHandleGuard(svc);

    // Attempt clean stop first.
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    unsafe {
        if ControlService(svc_guard.0, SERVICE_CONTROL_STOP, &mut status) != 0 {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if QueryServiceStatus(svc_guard.0, &mut status) != 0
                    && status.dwCurrentState == SERVICE_STOPPED
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    let ok = unsafe { DeleteService(svc_guard.0) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        bail!("DeleteService({SERVICE_NAME}) failed with Win32 error {err}");
    }

    Ok(format!("Uninstalled service '{SERVICE_NAME}'."))
}

/// Start the `WindhawkRust` Windows Service and wait up to 10s for it to enter RUNNING.
pub fn start_service() -> Result<String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name_w = to_wide_null(SERVICE_NAME);

    let svc = unsafe {
        OpenServiceW(
            scm.0,
            name_w.as_ptr(),
            SERVICE_START | SERVICE_QUERY_STATUS,
        )
    };
    if svc.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            bail!("Service '{SERVICE_NAME}' is not installed. Run --install-service first.");
        }
        if err == 5 {
            bail!("OpenServiceW failed: Access Denied (Administrator privileges required)");
        }
        bail!("OpenServiceW({SERVICE_NAME}) failed with Win32 error {err}");
    }
    let svc_guard = ScHandleGuard(svc);

    let ok = unsafe { StartServiceW(svc_guard.0, 0, null()) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_ALREADY_RUNNING {
            return Ok(format!("Service '{SERVICE_NAME}' is already running."));
        }
        bail!("StartServiceW({SERVICE_NAME}) failed with Win32 error {err}");
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    while Instant::now() < deadline {
        if unsafe { QueryServiceStatus(svc_guard.0, &mut status) } != 0
            && status.dwCurrentState == SERVICE_RUNNING
        {
            return Ok(format!("Service '{SERVICE_NAME}' started and running."));
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    Ok(format!("Service '{SERVICE_NAME}' start requested."))
}

/// Stop the `WindhawkRust` Windows Service cleanly (triggering mod unload) and wait up to 10s.
pub fn stop_service() -> Result<String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name_w = to_wide_null(SERVICE_NAME);

    let svc = unsafe {
        OpenServiceW(
            scm.0,
            name_w.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        )
    };
    if svc.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            bail!("Service '{SERVICE_NAME}' is not installed.");
        }
        if err == 5 {
            bail!("OpenServiceW failed: Access Denied (Administrator privileges required)");
        }
        bail!("OpenServiceW({SERVICE_NAME}) failed with Win32 error {err}");
    }
    let svc_guard = ScHandleGuard(svc);

    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { ControlService(svc_guard.0, SERVICE_CONTROL_STOP, &mut status) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_NOT_ACTIVE {
            return Ok(format!("Service '{SERVICE_NAME}' is already stopped."));
        }
        bail!("ControlService(STOP, {SERVICE_NAME}) failed with Win32 error {err}");
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if unsafe { QueryServiceStatus(svc_guard.0, &mut status) } != 0
            && status.dwCurrentState == SERVICE_STOPPED
        {
            return Ok(format!("Service '{SERVICE_NAME}' stopped cleanly."));
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    Ok(format!("Service '{SERVICE_NAME}' stop requested."))
}

/// Query current status string and running flag of `WindhawkRust` service (no admin required).
pub fn query_service_status() -> (String, bool) {
    let Ok(scm) = open_scm(SC_MANAGER_CONNECT) else {
        return ("Unknown".to_string(), false);
    };
    let name_w = to_wide_null(SERVICE_NAME);
    let svc = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), SERVICE_QUERY_STATUS) };
    if svc.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return ("Not Installed".to_string(), false);
        }
        return ("Unknown".to_string(), false);
    }
    let svc_guard = ScHandleGuard(svc);

    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { QueryServiceStatus(svc_guard.0, &mut status) } == 0 {
        return ("Unknown".to_string(), false);
    }

    match status.dwCurrentState {
        SERVICE_RUNNING => ("Running".to_string(), true),
        SERVICE_STOPPED => ("Stopped".to_string(), false),
        SERVICE_START_PENDING => ("Starting".to_string(), false),
        SERVICE_STOP_PENDING => ("Stopping".to_string(), false),
        _ => ("Other".to_string(), false),
    }
}
