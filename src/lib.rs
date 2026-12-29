pub mod catalog;
pub mod compiler;
pub mod engine;
#[cfg(target_os = "windows")]
pub mod install_acl;
pub mod mod_parser;
pub mod models;
pub mod origin_sync;
pub mod self_update;
#[cfg(target_os = "windows")]
pub mod windhawk_store;
#[cfg(not(target_os = "windows"))]
#[path = "windhawk_store_unix.rs"]
pub mod windhawk_store;

pub use models::*;

#[cfg(test)]
mod integration_tests {
    use super::*;

    #[test]
    fn test_standalone_paths_and_daemon_state_parsing() {
        let sp = windhawk_store::discover_paths_for_mode(RuntimeMode::Standalone);
        assert_eq!(sp.mode, RuntimeMode::Standalone);
        assert_eq!(sp.registry_root, windhawk_store::STANDALONE_REGISTRY_ROOT);
        assert!(sp.app_data_dir.ends_with("WindhawkRust"));
        assert!(sp.include_dir.ends_with("Include"));
        assert!(sp.daemon_state_path.ends_with("daemon_state.json"));

        let lp = windhawk_store::discover_paths_for_mode(RuntimeMode::Legacy);
        assert_eq!(lp.mode, RuntimeMode::Legacy);
        assert!(lp.install_dir.exists());

        // Verify DaemonState JSON deserializes cleanly matching wh-daemon's exact schema.
        let sample_json = r#"{
            "daemon_pid": 1234,
            "mode": "service",
            "status": "running",
            "safe_mode": false,
            "engine_dll_path": "C:\\ProgramData\\WindhawkRust\\Engine\\64\\windhawk.dll",
            "engine_dll_exists": true,
            "active_mod_count": 7,
            "injected_processes": [
                { "pid": 5678, "exe_name": "explorer.exe", "exe_path": "C:\\Windows\\explorer.exe", "injected_at": "2026-12-11T01:00:00Z", "matched_mods": ["taskbar-dock-animation"] }
            ],
            "recent_logs": [
                { "timestamp": "2026-12-11T01:00:00Z", "level": "INFO", "message": "Injected explorer.exe (PID 5678)" }
            ]
        }"#;
        let ds: DaemonState = serde_json::from_str(sample_json).expect("parse DaemonState");
        assert_eq!(ds.daemon_pid, 1234);
        assert_eq!(ds.injected_processes.len(), 1);
        assert_eq!(ds.injected_processes[0].name, "explorer.exe");
        assert_eq!(ds.injected_processes[0].mods, vec!["taskbar-dock-animation"]);
        assert_eq!(ds.recent_logs.len(), 1);
        assert!(ds.recent_logs[0].format_line().contains("Injected explorer.exe"));
    }

    #[test]
    fn test_discover_paths_and_list_installed_mods() {
        let paths = windhawk_store::discover_paths();
        assert!(
            paths.mods_source_dir.exists(),
            "Windhawk ModsSource dir should exist: {}",
            paths.mods_source_dir.display()
        );

        let mods = windhawk_store::list_installed_mods(&paths)
            .expect("list_installed_mods should succeed");
        assert!(
            !mods.is_empty(),
            "Expected at least one installed Windhawk mod on this machine"
        );

        for m in &mods {
            assert!(!m.id.is_empty());
            assert!(!m.display_name().is_empty());
            assert!(!m.version.is_empty(), "Mod {} missing version", m.id);
            if let Some(src_path) = &m.source_path {
                assert!(src_path.exists());
                let raw = std::fs::read_to_string(src_path).expect("read .wh.cpp");
                let parsed = mod_parser::parse_mod_source(&raw);
                assert_eq!(parsed.metadata.id, m.id);
                assert!(
                    !parsed.settings_schema.is_empty(),
                    "Expected settings schema for installed mod {}",
                    m.id
                );
            }
        }
    }

    #[test]
    fn test_engine_status_and_processes() {
        let paths = windhawk_store::discover_paths();
        let status = engine::get_engine_status(&paths);
        assert!(!status.service_status.is_empty());
        let all_procs = engine::list_running_processes();
        assert!(!all_procs.is_empty(), "Expected running processes list");
        engine::trim_process_working_set();
    }

    #[test]
    fn test_live_catalog_fetch() {
        let cat = catalog::fetch_catalog().expect("fetch_catalog should succeed");
        assert!(
            cat.mods.len() > 500,
            "Expected full Windhawk catalog (>500 mods), got {}",
            cat.mods.len()
        );
        assert!(!cat.app_version.is_empty());
        // Verify cache was saved and can be loaded.
        let cached = catalog::load_cached_catalog().expect("cached catalog should exist");
        assert_eq!(cached.mods.len(), cat.mods.len());
    }

    /// The app only accepts a compiler in a protected folder; a developer's own may be anywhere on PATH.
    fn use_compiler_on_path(paths: &mut models::WindhawkPaths) {
        if paths.compiler_exe.exists() {
            return;
        }
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        if let Some(exe) = std::env::split_paths(&path_var)
            .map(|dir| dir.join("clang++.exe"))
            .find(|exe| exe.exists())
        {
            paths.compiler_exe = exe;
        }
    }

    #[test]
    fn test_dry_run_compile_installed_mod() {
        let mut paths = windhawk_store::discover_paths();
        use_compiler_on_path(&mut paths);
        let mod_id = "taskbar-dock-animation";
        let src = windhawk_store::read_mod_source(&paths, mod_id)
            .expect("read taskbar-dock-animation.wh.cpp");
        let res = compiler::compile_mod(&paths, mod_id, &src, true)
            .expect("compile_mod dry_run should execute");
        assert!(
            res.success,
            "Dry-run compile failed: stdout={} stderr={}",
            res.stdout, res.stderr
        );
        assert!(!res.output_files.is_empty());
        for f in &res.output_files {
            assert!(f.exists(), "Compiled DLL missing: {}", f.display());
            let meta = std::fs::metadata(f).expect("stat DLL");
            assert!(meta.len() > 10_000, "Compiled DLL unexpectedly small");
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    fn test_origin_sync_conditional_etag_200_then_304() {
        let mut paths = windhawk_store::discover_paths_for_mode(RuntimeMode::Standalone);
        paths.app_data_dir = std::env::temp_dir().join("winhawk_rust_etag_test");
        let _ = std::fs::create_dir_all(&paths.app_data_dir);

        let mut cfg = OriginSyncConfig::default();
        let first = origin_sync::check_origin_updates(&paths, &mut cfg)
            .expect("first origin check should succeed");
        assert!(!first.not_modified);
        assert!(first.catalog_mod_count > 500);

        if cfg.last_etag.is_some() {
            let second = origin_sync::check_origin_updates(&paths, &mut cfg)
                .expect("second conditional ETag check should succeed");
            assert!(
                second.not_modified,
                "Expected 304 Not Modified on second check with same ETag"
            );
        }
        let _ = std::fs::remove_dir_all(&paths.app_data_dir);
    }

    #[test]
    fn test_custom_mod_templates_parse_and_dry_run_compile() {
        assert_eq!(
            windhawk_store::sanitize_custom_mod_id("My Cool Mod!"),
            "local-my-cool-mod"
        );
        assert_eq!(
            windhawk_store::sanitize_custom_mod_id("local-already"),
            "local-already"
        );

        let mut paths = windhawk_store::discover_paths_for_mode(RuntimeMode::Standalone);
        use_compiler_on_path(&mut paths);
        for tmpl in ModTemplate::all() {
            let src = windhawk_store::generate_custom_mod_source(
                "studio-test",
                "Studio Test",
                "Starter template test",
                "Tester",
                &["explorer.exe".to_string()],
                *tmpl,
            );
            let parsed = mod_parser::parse_mod_source(&src);
            assert_eq!(parsed.metadata.id, "local-studio-test");
            assert_eq!(parsed.settings_schema.len(), 2);

            if paths.engine_path.join("64").join("windhawk.lib").exists() {
                let res = compiler::compile_mod(&paths, "local-studio-test", &src, true)
                    .expect("dry-run compile custom template");
                assert!(
                    res.success,
                    "Template {:?} failed to compile:\n{}",
                    tmpl, res.stderr
                );
                for f in &res.output_files {
                    let _ = std::fs::remove_file(f);
                }
            }
        }
    }
}
