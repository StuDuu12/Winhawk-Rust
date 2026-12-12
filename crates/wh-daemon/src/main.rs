use anyhow::{bail, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use wh_daemon::events::signal_eject_all;
use wh_daemon::injector::{
    enable_debug_privilege, inject_dll_into_pid, run_daemon_loop, DaemonConfig,
    DEFAULT_INJECT_TIMEOUT_MS,
};
use wh_daemon::migrator::{run_migration, MigrationOptions};
use wh_daemon::origin_sync::run_origin_sync_cycle;
use wh_daemon::service::{
    install_service, query_service_status, run_as_windows_service, start_service, stop_service,
    uninstall_service,
};
use wh_daemon::state::{read_daemon_state, StandalonePaths};
use wh_daemon::tray::run_tray;
use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_SHUTDOWN_EVENT,
};

static CTRL_STOP_FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_SHUTDOWN_EVENT => {
            if let Some(flag) = CTRL_STOP_FLAG.get() {
                flag.store(true, Ordering::SeqCst);
            }
            1
        }
        _ => 0,
    }
}

fn print_usage() {
    println!(
        r#"windhawk-rust-daemon — Pure-Rust Windhawk Engine Daemon, Service, Tray & Migrator

USAGE:
  windhawk-rust-daemon.exe <MODE> [OPTIONS]

MODES:
  --service                 Run as Windows Service (WindhawkRust) via SCM
  --run                     Run injector daemon in foreground (Ctrl+C to eject & stop)
  --tray                    Run native Win32 System Tray icon & control menu
  --install-service         Install WindhawkRust Windows Service (LocalSystem, Automatic)
  --uninstall-service       Stop and uninstall WindhawkRust Windows Service
  --start-service           Start WindhawkRust Windows Service
  --stop-service            Stop WindhawkRust Windows Service
  --inject <pid>            Inject windhawk.dll into a single target 64-bit PID
  --eject-all               Signal all injected processes to unload mods cleanly
  --migrate                 Non-destructively migrate mods, headers, registry & engine DLL
  --sync-origin             Run one Realtime Origin Sync cycle (conditional WinHTTP ETag)
  --status                  Print current WindhawkRust service & daemon_state.json status
  --help, -h                Show this help text

OPTIONS:
  --dll <path>              Override windhawk.dll path (for --run or --inject)
  --poll-ms <ms>            Process watch interval in ms (default: 500, for --run)
  --once                    Run a single scan pass and exit (for --run testing)
  --check-only              Check Origin catalog without auto-updating mods (--sync-origin)
  --dry-run                 Preview migration without modifying target files/registry (--migrate)
  --skip-registry           Skip HKLM registry copy during --migrate (files only)
  --dll-source <dir>        Directory containing freshly built windhawk.dll/.lib (--migrate)
  --appdata <dir>           Override standalone AppData root (default: C:\ProgramData\WindhawkRust)
  --registry-root <subkey>  Override HKLM subkey root (default: SOFTWARE\WindhawkRust)
"#
    );
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Missing value for {flag}"))
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return Ok(());
    }

    let mut mode: Option<String> = None;
    let mut inject_pid: Option<u32> = None;
    let mut dll_override: Option<PathBuf> = None;
    let mut poll_ms: u64 = 500;
    let mut run_once = false;
    let mut check_only = false;
    let mut dry_run = false;
    let mut skip_registry = false;
    let mut dll_source: Option<PathBuf> = None;
    let mut appdata_override: Option<PathBuf> = None;
    let mut reg_root_override: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            "--service"
            | "--run"
            | "--tray"
            | "--install-service"
            | "--uninstall-service"
            | "--start-service"
            | "--stop-service"
            | "--eject-all"
            | "--migrate"
            | "--sync-origin"
            | "--status" => {
                mode = Some(arg.to_string());
            }
            "--inject" => {
                mode = Some("--inject".to_string());
                let pid_str = next_arg(&args, &mut i, "--inject")?;
                let pid: u32 = pid_str
                    .parse()
                    .map_err(|_| anyhow::anyhow!("Invalid PID for --inject: '{pid_str}'"))?;
                inject_pid = Some(pid);
            }
            "--dll" => {
                dll_override = Some(PathBuf::from(next_arg(&args, &mut i, "--dll")?));
            }
            "--poll-ms" => {
                let v = next_arg(&args, &mut i, "--poll-ms")?;
                poll_ms = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("Invalid --poll-ms value: '{v}'"))?;
            }
            "--once" => {
                run_once = true;
            }
            "--check-only" => {
                check_only = true;
            }
            "--dry-run" => {
                dry_run = true;
            }
            "--skip-registry" => {
                skip_registry = true;
            }
            "--dll-source" => {
                dll_source = Some(PathBuf::from(next_arg(&args, &mut i, "--dll-source")?));
            }
            "--appdata" => {
                appdata_override = Some(PathBuf::from(next_arg(&args, &mut i, "--appdata")?));
            }
            "--registry-root" => {
                reg_root_override = Some(next_arg(&args, &mut i, "--registry-root")?);
            }
            other => {
                bail!("Unknown argument: '{other}'. Run with --help for usage.");
            }
        }
        i += 1;
    }

    let mut paths = StandalonePaths::discover();
    if let Some(dir) = appdata_override {
        paths = StandalonePaths::from_root(
            dir,
            reg_root_override
                .clone()
                .unwrap_or_else(|| paths.registry_root.clone()),
        );
    } else if let Some(root) = reg_root_override {
        paths.registry_root = root;
    }

    match mode.as_deref() {
        Some("--service") => run_as_windows_service(),
        Some("--run") => {
            let stop_flag = Arc::new(AtomicBool::new(false));
            let _ = CTRL_STOP_FLAG.set(stop_flag.clone());
            unsafe {
                SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
            }
            let mut cfg = DaemonConfig::foreground(paths);
            cfg.dll_override = dll_override;
            cfg.poll_interval = Duration::from_millis(poll_ms.max(50));
            cfg.run_once = run_once;
            run_daemon_loop(cfg, stop_flag)
        }
        Some("--tray") => run_tray(),
        Some("--install-service") => {
            let msg = install_service()?;
            println!("{msg}");
            Ok(())
        }
        Some("--uninstall-service") => {
            let msg = uninstall_service()?;
            println!("{msg}");
            Ok(())
        }
        Some("--start-service") => {
            let msg = start_service()?;
            println!("{msg}");
            Ok(())
        }
        Some("--stop-service") => {
            let msg = stop_service()?;
            println!("{msg}");
            Ok(())
        }
        Some("--inject") => {
            let pid = inject_pid.ok_or_else(|| anyhow::anyhow!("--inject requires a <pid>"))?;
            let _ = enable_debug_privilege();
            let dll = paths.resolve_engine_dll(dll_override.as_deref());
            let outcome = inject_dll_into_pid(pid, &dll, DEFAULT_INJECT_TIMEOUT_MS)?;
            if outcome.already_loaded {
                println!(
                    "Engine DLL already loaded in {} (PID {}): {}",
                    outcome.exe_name,
                    outcome.pid,
                    dll.display()
                );
            } else {
                println!(
                    "Successfully injected {} into {} (PID {}) [path={}]",
                    dll.display(),
                    outcome.exe_name,
                    outcome.pid,
                    outcome.exe_path
                );
            }
            Ok(())
        }
        Some("--eject-all") => {
            let events = signal_eject_all(Duration::from_millis(1200))?;
            println!("Signaled unload events cleanly: {}", events.join(", "));
            Ok(())
        }
        Some("--migrate") => {
            let mut opts = MigrationOptions::default();
            opts.target = paths;
            opts.engine_artifact_dir = dll_source;
            opts.dry_run = dry_run;
            opts.skip_registry = skip_registry;

            let report = run_migration(&opts)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(())
        }
        Some("--sync-origin") => {
            let report = run_origin_sync_cycle(&paths, check_only)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(())
        }
        Some("--status") => {
            let (svc_status, svc_running) = query_service_status();
            let state = read_daemon_state(&paths.state_file_path);
            let out = serde_json::json!({
                "service_name": "WindhawkRust",
                "service_status": svc_status,
                "service_running": svc_running,
                "state_file": paths.state_file_path.display().to_string(),
                "daemon_state": state,
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        _ => {
            print_usage();
            bail!("No mode specified.");
        }
    }
}
