pub mod app_settings;
pub mod explore;
pub mod installed;
pub mod mod_detail;
pub mod settings_editor;
pub mod source_editor;
pub mod theme;

use app_settings::{render_app_settings_view, AppSettingsAction, AppSettingsState};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Key, Layout, Margin,
    Order, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use explore::{render_explore_view, ExploreAction, ExploreState};
use installed::{render_installed_view, InstalledAction, NewModModalState};
use mod_detail::{render_mod_detail_view, DetailTab, ModDetailAction, ModDetailState, ReturnTab};
use std::collections::{HashMap, HashSet};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use theme::ThemeMode;
use winhawk_rust::{
    catalog, compiler, engine, mod_parser, origin_sync, self_update, windhawk_store, CatalogData,
    CatalogMod, CompileResult, EngineStatus, InstalledMod, ModTemplate, OriginCheckReport,
    OriginSyncConfig, RuntimeMode, WindhawkPaths,
};

const SIDEBAR_WIDTH: f32 = 224.0;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Installed,
    Explore,
    Settings,
    ModDetail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    message: String,
    level: ToastLevel,
    created_at: Instant,
    duration_secs: f32,
}

enum BgEvent {
    InstalledLoaded(Result<Vec<InstalledMod>, String>),
    CatalogLoaded {
        result: Result<CatalogData, String>,
        from_cache: bool,
    },
    EngineStatusLoaded(EngineStatus),
    ModSourceLoaded {
        mod_id: String,
        result: Result<String, String>,
    },
    ModToggled {
        mod_id: String,
        enabled: bool,
        result: Result<(), String>,
    },
    SettingsSaved {
        mod_id: String,
        result: Result<(), String>,
    },
    AdvancedSaved {
        mod_id: String,
        result: Result<(), String>,
    },
    SourceSaved {
        mod_id: String,
        result: Result<String, String>,
    },
    CompileFinished {
        mod_id: String,
        dry_run: bool,
        result: Result<CompileResult, String>,
    },
    InstallProgress {
        mod_id: String,
        stage: String,
        progress: f32,
    },
    InstallFinished {
        mod_id: String,
        is_update: bool,
        result: Result<CompileResult, String>,
    },
    UninstallFinished {
        mod_id: String,
        result: Result<(), String>,
    },
    AppSettingsSaved(Result<(), String>),
    EngineSettingsSaved(Result<(), String>),
    MigrationFinished(Result<String, String>),
    EngineActionFinished {
        action: String,
        result: Result<String, String>,
    },
    OriginCheckFinished(Result<(OriginSyncConfig, OriginCheckReport), String>),
    OriginApplyFinished(Result<(OriginSyncConfig, usize, usize), String>),
    OriginHeadersSynced(Result<String, String>),
    CustomModCreated(Result<String, String>),
    OriginProtectedChanged {
        mod_id: String,
        protected: bool,
        result: Result<(), String>,
    },
    ResetToOriginFinished {
        mod_id: String,
        result: Result<CompileResult, String>,
    },
    AppUpdateChecked(Option<self_update::AppUpdateInfo>),
    AppUpdateApplied(Result<String, String>),
}

pub struct WindhawkApp {
    paths: WindhawkPaths,
    theme_mode: ThemeMode,
    active_view: ActiveView,

    installed_mods: Vec<InstalledMod>,
    installed_ids: HashSet<String>,
    catalog: Option<CatalogData>,
    engine_status: EngineStatus,
    origin_sync_cfg: OriginSyncConfig,
    origin_sync_dirty: bool,
    origin_sync_busy: bool,

    loading_installed: bool,
    loading_catalog: bool,
    loading_engine: bool,
    engine_action_busy: bool,
    busy_mods: HashSet<String>,
    active_install_progress: Option<(String, String, f32)>,
    error_logs: Vec<String>,
    available_app_update: Option<self_update::AppUpdateInfo>,
    app_update_busy: bool,
    app_update_dismissed: bool,

    installed_search: String,
    new_mod_modal: NewModModalState,
    explore_state: ExploreState,
    detail_state: Option<ModDetailState>,
    app_settings_state: AppSettingsState,

    toasts: Vec<Toast>,
    last_interaction: Instant,
    last_trim: Option<Instant>,
    trimmed_since_interaction: bool,
    last_telemetry_refresh: Instant,
    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,
}

impl WindhawkApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let restart_service = windhawk_store::bootstrap_standalone_environment();
        let paths = windhawk_store::discover_paths();
        let theme_mode = ThemeMode::load_saved(&paths.app_data_dir);
        theme::apply_theme_mode(&cc.egui_ctx, theme_mode);

        let cached_catalog = catalog::load_cached_catalog();
        let origin_sync_cfg = origin_sync::load_origin_sync_config(&paths);
        let (tx, rx) = mpsc::channel();

        let mut app = Self {
            paths: paths.clone(),
            theme_mode,
            active_view: ActiveView::Installed,
            installed_mods: Vec::new(),
            installed_ids: HashSet::new(),
            catalog: cached_catalog,
            engine_status: EngineStatus {
                service_status: "Checking...".to_string(),
                paths: paths.clone(),
                ..Default::default()
            },
            origin_sync_cfg,
            origin_sync_dirty: false,
            origin_sync_busy: false,
            loading_installed: false,
            loading_catalog: false,
            loading_engine: false,
            engine_action_busy: false,
            busy_mods: HashSet::new(),
            active_install_progress: None,
            error_logs: Vec::new(),
            available_app_update: None,
            app_update_busy: false,
            app_update_dismissed: false,
            installed_search: String::new(),
            new_mod_modal: NewModModalState::default(),
            explore_state: ExploreState::default(),
            detail_state: None,
            app_settings_state: AppSettingsState::default(),
            toasts: Vec::new(),
            last_interaction: Instant::now(),
            last_trim: None,
            trimmed_since_interaction: false,
            last_telemetry_refresh: Instant::now(),
            tx: tx.clone(),
            rx,
        };

        // Fully automatic first-time Standalone setup (zero clicks required!):
        // auto-extracts SDK headers (`winrt/`, `wil/`, `windhawk_api.h`) & auto-installs `Clang++ (llvm-mingw)`.
        if paths.mode.is_standalone() {
            let need_sdk = !paths.include_dir.join("winrt").is_dir()
                || !paths.include_dir.join("wil").is_dir()
                || !paths.include_dir.join("windhawk_api.h").is_file();
            let need_clang = !windhawk_store::find_standalone_clang().exists();
            if need_sdk || need_clang {
                if need_clang {
                    app.engine_action_busy = true;
                    app.push_toast(
                        ToastLevel::Info,
                        "First-time setup: automatically installing Clang++ compiler & Windows SDK headers...",
                    );
                }
                let ctx_c = cc.egui_ctx.clone();
                let p_clone = paths.clone();
                std::thread::spawn(move || {
                    if need_sdk {
                        if compiler::ensure_sdk_headers_installed().is_err() {
                            let _ = origin_sync::sync_official_headers(&p_clone);
                        }
                    }
                    if need_clang {
                        let res = compiler::install_llvm_mingw_via_winget()
                            .map_err(|e| format!("{:#}", e));
                        let _ = tx.send(BgEvent::EngineActionFinished {
                            action: "Auto-Install Clang++ (llvm-mingw)".to_string(),
                            result: res,
                        });
                        ctx_c.request_repaint();
                    }
                });
            }
        }

        // Running processes keep the old engine until the service ejects and re-injects it.
        let set_up_service = engine::needs_service_setup(&paths);
        if set_up_service || restart_service {
            app.engine_action_busy = true;
            let tx = app.tx.clone();
            let ctx_c = cc.egui_ctx.clone();
            let paths = paths.clone();
            std::thread::spawn(move || {
                let (action, res) = if set_up_service {
                    ("Start Engine", engine::set_up_service(&paths))
                } else {
                    ("Update Engine", engine::restart_standalone_service_if_running())
                };
                let _ = tx.send(BgEvent::EngineActionFinished {
                    action: action.to_string(),
                    result: res.map_err(|e| format!("{:#}", e)),
                });
                ctx_c.request_repaint();
            });
        }

        // Automatic background check for newer Windhawk Rust GitHub Releases
        {
            let tx_upd = app.tx.clone();
            let ctx_upd = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                if let Ok(opt) = self_update::check_for_app_update() {
                    if opt.is_some() {
                        let _ = tx_upd.send(BgEvent::AppUpdateChecked(opt));
                        ctx_upd.request_repaint();
                    }
                }
            });
        }

        app.refresh_all(&cc.egui_ctx);
        app
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.theme_mode = self.theme_mode.toggle();
        theme::apply_theme_mode(ctx, self.theme_mode);
        self.theme_mode.save(&self.paths.app_data_dir);
    }

    fn record_error(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        let ts = chrono::Local::now().format("%H:%M:%S");
        let entry = format!("[{}] ERROR: {}", ts, m);
        self.error_logs.push(entry.clone());
        if self.error_logs.len() > 200 {
            let overflow = self.error_logs.len() - 200;
            self.error_logs.drain(0..overflow);
        }
        let log_path = self.paths.app_data_dir.join("Logs").join("ui_errors.log");
        if let Some(p) = log_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{}", entry);
        }
    }

    fn push_toast(&mut self, level: ToastLevel, message: impl Into<String>) {
        let msg = message.into();
        if level == ToastLevel::Error {
            self.record_error(msg.clone());
        }
        let duration_secs = match level {
            ToastLevel::Error => 9.0,
            ToastLevel::Warning => 7.0,
            ToastLevel::Success | ToastLevel::Info => 4.5,
        };
        self.toasts.push(Toast {
            message: msg,
            level,
            created_at: Instant::now(),
            duration_secs,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn clear_detail_buffers(&mut self) {
        if self.detail_state.take().is_some() {
            // Free large .wh.cpp source & compiler log buffers immediately.
            let should_trim = self
                .last_trim
                .map(|t| t.elapsed() >= Duration::from_secs(10))
                .unwrap_or(true);
            if should_trim {
                engine::trim_process_working_set();
                self.last_trim = Some(Instant::now());
            }
        }
    }

    fn is_engine_running(&self) -> bool {
        let daemon_active = self.engine_status.daemon_state.is_some();
        if self.paths.mode.is_standalone() {
            self.engine_status.standalone_service_running || daemon_active
        } else {
            self.engine_status.service_running
        }
    }

    /// Report a saved change, and say so when it has no effect because the engine is not running.
    fn toast_mod_change(&mut self, message: String) {
        let still_loading = self.engine_status.service_status == "Checking...";
        if self.is_engine_running() || self.engine_action_busy || still_loading {
            self.push_toast(ToastLevel::Success, message);
        } else {
            self.push_toast(
                ToastLevel::Warning,
                format!(
                    "{message} It has no effect yet because the engine is not running: open Engine & Sync and click Start Engine."
                ),
            );
        }
    }

    fn count_pending_updates(&self) -> usize {
        let Some(cat) = &self.catalog else {
            return 0;
        };
        let cat_versions: HashMap<&str, &str> = cat
            .mods
            .iter()
            .map(|m| (m.id.as_str(), m.metadata.version.as_str()))
            .collect();
        self.installed_mods
            .iter()
            .filter(|m| {
                if m.is_custom || m.origin_protected {
                    return false;
                }
                if let Some(&latest) = cat_versions.get(m.id.as_str()) {
                    !latest.is_empty() && latest != m.version
                } else {
                    false
                }
            })
            .count()
    }

    fn refresh_all(&mut self, ctx: &egui::Context) {
        self.spawn_load_installed(ctx);
        self.spawn_load_catalog(ctx);
        self.spawn_load_engine_status(ctx);
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        let (ctrl_k, ctrl_1, ctrl_2, ctrl_3, f5, esc) = ctx.input(|i| {
            let cmd = i.modifiers.ctrl || i.modifiers.command;
            (
                cmd && i.key_pressed(Key::K),
                cmd && i.key_pressed(Key::Num1),
                cmd && i.key_pressed(Key::Num2),
                cmd && i.key_pressed(Key::Num3),
                i.key_pressed(Key::F5),
                i.key_pressed(Key::Escape),
            )
        });

        if ctrl_k {
            theme::request_focus_search(ctx);
        }

        if ctrl_1 {
            self.clear_detail_buffers();
            self.active_view = ActiveView::Installed;
        } else if ctrl_2 {
            self.clear_detail_buffers();
            self.active_view = ActiveView::Explore;
        } else if ctrl_3 {
            self.clear_detail_buffers();
            self.active_view = ActiveView::Settings;
            self.last_telemetry_refresh = Instant::now();
            self.spawn_load_engine_status(ctx);
        }

        if f5 && !(self.loading_installed && self.loading_catalog && self.loading_engine) {
            self.refresh_all(ctx);
        }

        if esc {
            if self.new_mod_modal.open {
                self.new_mod_modal.open = false;
            } else if self.active_view == ActiveView::ModDetail {
                if let Some(detail) = &mut self.detail_state {
                    if detail.fork_modal_open {
                        detail.fork_modal_open = false;
                        return;
                    }
                    if detail.confirm_uninstall {
                        detail.confirm_uninstall = false;
                        return;
                    }
                    if detail.confirm_reset_origin {
                        detail.confirm_reset_origin = false;
                        return;
                    }
                    let return_to = detail.return_to;
                    self.clear_detail_buffers();
                    self.active_view = match return_to {
                        ReturnTab::Installed => ActiveView::Installed,
                        ReturnTab::Explore => ActiveView::Explore,
                    };
                }
            }
        }
    }

    fn spawn_check_origin(&mut self, ctx: &egui::Context) {
        self.origin_sync_busy = true;
        self.push_toast(ToastLevel::Info, "Checking Windhawk Origin for updates...");
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        let paths = self.paths.clone();
        let mut cfg = self.origin_sync_cfg.clone();
        std::thread::spawn(move || {
            let res = origin_sync::check_origin_updates(&paths, &mut cfg)
                .map(|report| (cfg, report))
                .map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::OriginCheckFinished(res));
            ctx_c.request_repaint();
        });
    }

    fn spawn_apply_official_updates(&mut self, ctx: &egui::Context) {
        self.origin_sync_busy = true;
        self.push_toast(
            ToastLevel::Info,
            "Updating unmodified official mods from Windhawk Origin...",
        );
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        let paths = self.paths.clone();
        let mut cfg = self.origin_sync_cfg.clone();
        std::thread::spawn(move || {
            let res = origin_sync::apply_official_updates(&paths, &mut cfg, None)
                .map(|results| {
                    let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
                    let fail = results.len() - ok;
                    (cfg, ok, fail)
                })
                .map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::OriginApplyFinished(res));
            ctx_c.request_repaint();
        });
    }

    fn spawn_sync_origin_headers(&mut self, ctx: &egui::Context) {
        self.origin_sync_busy = true;
        self.push_toast(
            ToastLevel::Info,
            "Syncing Windhawk C++ API headers from Origin...",
        );
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res = origin_sync::sync_official_headers(&paths).map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::OriginHeadersSynced(res));
            ctx_c.request_repaint();
        });
    }

    fn spawn_restart_explorer(&mut self, ctx: &egui::Context) {
        self.engine_action_busy = true;
        self.push_toast(
            ToastLevel::Info,
            "Refreshing Windows Explorer to apply shell mods...",
        );
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        std::thread::spawn(move || {
            let res: Result<String, String> = (|| {
                let mut kill = std::process::Command::new("taskkill.exe");
                kill.args(["/F", "/IM", "explorer.exe"]);
                #[cfg(target_os = "windows")]
                kill.creation_flags(CREATE_NO_WINDOW);
                let _ = kill.output();

                std::thread::sleep(Duration::from_millis(450));

                std::process::Command::new("explorer.exe")
                    .spawn()
                    .map_err(|e| format!("Failed to relaunch explorer.exe: {e}"))?;

                std::thread::sleep(Duration::from_millis(800));
                engine::signal_reload_event();
                Ok("Explorer refreshed cleanly.".to_string())
            })();
            let _ = tx.send(BgEvent::EngineActionFinished {
                action: "Refresh Explorer".to_string(),
                result: res,
            });
            ctx_c.request_repaint();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_create_custom_mod(
        &mut self,
        ctx: &egui::Context,
        id: String,
        name: String,
        description: String,
        author: String,
        include_processes: Vec<String>,
        template: ModTemplate,
    ) {
        self.engine_action_busy = true;
        self.push_toast(
            ToastLevel::Info,
            format!("Creating & compiling custom mod '{}'...", name),
        );
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res = windhawk_store::create_custom_mod(
                &paths,
                &id,
                &name,
                &description,
                &author,
                &include_processes,
                template,
            )
            .map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::CustomModCreated(res));
            ctx_c.request_repaint();
        });
    }

    fn spawn_load_installed(&mut self, ctx: &egui::Context) {
        self.loading_installed = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res = windhawk_store::list_installed_mods(&paths).map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::InstalledLoaded(res));
            ctx.request_repaint();
        });
    }

    fn spawn_load_catalog(&mut self, ctx: &egui::Context) {
        self.loading_catalog = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = catalog::fetch_catalog().map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::CatalogLoaded {
                result: res,
                from_cache: false,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_load_engine_status(&mut self, ctx: &egui::Context) {
        self.loading_engine = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let status = engine::get_engine_status(&paths);
            let _ = tx.send(BgEvent::EngineStatusLoaded(status));
            ctx.request_repaint();
        });
    }

    fn open_mod_detail(
        &mut self,
        ctx: &egui::Context,
        mod_id: String,
        return_to: ReturnTab,
        tab: DetailTab,
    ) {
        let installed = self.installed_mods.iter().find(|m| m.id == mod_id);
        let state = ModDetailState::new(mod_id.clone(), return_to, tab, installed);
        self.detail_state = Some(state);
        self.active_view = ActiveView::ModDetail;
        self.spawn_load_mod_source(ctx, mod_id, installed.is_some());
    }

    fn spawn_load_mod_source(&mut self, ctx: &egui::Context, mod_id: String, prefer_local: bool) {
        if let Some(detail) = &mut self.detail_state {
            if detail.mod_id == mod_id {
                detail.source_state.loading_source = true;
            }
        }
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res = if prefer_local {
                windhawk_store::read_mod_source(&paths, &mod_id)
                    .or_else(|_| catalog::fetch_mod_source(&mod_id))
            } else {
                catalog::fetch_mod_source(&mod_id)
                    .or_else(|_| windhawk_store::read_mod_source(&paths, &mod_id))
            }
            .map_err(|e| format!("{:#}", e));

            let _ = tx.send(BgEvent::ModSourceLoaded {
                mod_id,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_toggle_mod(&mut self, ctx: &egui::Context, mod_id: String, enabled: bool) {
        self.busy_mods.insert(mod_id.clone());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res = windhawk_store::set_mod_enabled(&paths, &mod_id, enabled)
                .map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::ModToggled {
                mod_id,
                enabled,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_install_or_update(&mut self, ctx: &egui::Context, mod_id: String, is_update: bool) {
        self.busy_mods.insert(mod_id.clone());
        let verb = if is_update { "Updating" } else { "Installing" };
        self.active_install_progress = Some((
            mod_id.clone(),
            format!("{} '{}': Downloading source from Origin...", verb, mod_id),
            0.15,
        ));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgEvent::InstallProgress {
                mod_id: mod_id.clone(),
                stage: format!("1/3 Downloading '{}' source from Origin...", mod_id),
                progress: 0.22,
            });
            ctx.request_repaint();

            let res = match catalog::fetch_mod_source(&mod_id) {
                Ok(src) => {
                    let _ = tx.send(BgEvent::InstallProgress {
                        mod_id: mod_id.clone(),
                        stage: format!("2/3 Compiling '{}' (C++23 -> x64 DLL with Clang++)...", mod_id),
                        progress: 0.58,
                    });
                    ctx.request_repaint();
                    let r = windhawk_store::install_or_update_mod(&paths, &mod_id, &src);
                    if r.is_ok() {
                        let _ = tx.send(BgEvent::InstallProgress {
                            mod_id: mod_id.clone(),
                            stage: format!("3/3 Activating '{}' & reloading engine...", mod_id),
                            progress: 0.94,
                        });
                        ctx.request_repaint();
                    }
                    r
                }
                Err(e) => Err(e),
            }
            .map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::InstallFinished {
                mod_id,
                is_update,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_uninstall_mod(&mut self, ctx: &egui::Context, mod_id: String) {
        self.busy_mods.insert(mod_id.clone());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res =
                windhawk_store::uninstall_mod(&paths, &mod_id).map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::UninstallFinished {
                mod_id,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_compile_mod(
        &mut self,
        ctx: &egui::Context,
        mod_id: String,
        source: String,
        dry_run: bool,
    ) {
        self.busy_mods.insert(mod_id.clone());
        if let Some(detail) = &mut self.detail_state {
            if detail.mod_id == mod_id {
                detail.source_state.compiling = true;
            }
        }
        self.push_toast(
            ToastLevel::Info,
            format!(
                "{} '{}' with Windhawk Clang...",
                if dry_run {
                    "Test compiling"
                } else {
                    "Compiling"
                },
                mod_id
            ),
        );
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            let res = if dry_run {
                compiler::compile_mod(&paths, &mod_id, &source, true)
            } else {
                windhawk_store::install_or_update_mod(&paths, &mod_id, &source)
            }
            .map_err(|e| format!("{:#}", e));
            let _ = tx.send(BgEvent::CompileFinished {
                mod_id,
                dry_run,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::InstalledLoaded(res) => {
                    self.loading_installed = false;
                    match res {
                        Ok(mods) => {
                            self.installed_ids = mods.iter().map(|m| m.id.clone()).collect();
                            if let Some(detail) = &mut self.detail_state {
                                if let Some(inst) = mods.iter().find(|m| m.id == detail.mod_id) {
                                    detail.sync_from_installed(inst);
                                }
                            }
                            self.installed_mods = mods;
                        }
                        Err(e) => {
                            self.push_toast(
                                ToastLevel::Error,
                                format!("Failed to load installed mods: {}", e),
                            );
                        }
                    }
                }

                BgEvent::CatalogLoaded { result, from_cache } => {
                    self.loading_catalog = false;
                    match result {
                        Ok(data) => {
                            if !from_cache {
                                self.push_toast(
                                    ToastLevel::Success,
                                    format!(
                                        "Loaded {} mods from Windhawk catalog.",
                                        theme::format_number_commas(data.mods.len())
                                    ),
                                );
                            }
                            self.catalog = Some(data);
                        }
                        Err(e) => {
                            if self.catalog.is_none() {
                                self.push_toast(
                                    ToastLevel::Warning,
                                    format!("Online catalog unavailable: {}", e),
                                );
                            }
                        }
                    }
                }

                BgEvent::EngineStatusLoaded(status) => {
                    self.loading_engine = false;
                    self.app_settings_state.sync_from_status(&status);
                    self.engine_status = status;
                }

                BgEvent::ModSourceLoaded { mod_id, result } => {
                    if let Some(detail) = &mut self.detail_state {
                        if detail.mod_id == mod_id {
                            detail.source_state.loading_source = false;
                            match result {
                                Ok(src) => {
                                    let parsed = mod_parser::parse_mod_source(&src);
                                    detail.parsed_source = Some(parsed);
                                    detail.source_state.set_source(src);
                                }
                                Err(e) => {
                                    self.push_toast(
                                        ToastLevel::Warning,
                                        format!("Could not load source for '{}': {}", mod_id, e),
                                    );
                                }
                            }
                        }
                    }
                }

                BgEvent::ModToggled {
                    mod_id,
                    enabled,
                    result,
                } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(()) => {
                            if let Some(m) = self.installed_mods.iter_mut().find(|m| m.id == mod_id)
                            {
                                m.disabled = !enabled;
                            }
                            self.push_toast(
                                ToastLevel::Success,
                                format!(
                                    "{} '{}'",
                                    if enabled { "Enabled" } else { "Disabled" },
                                    mod_id
                                ),
                            );
                        }
                        Err(e) => {
                            self.push_toast(ToastLevel::Error, e);
                        }
                    }
                }

                BgEvent::SettingsSaved { mod_id, result } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(()) => {
                            if let Some(detail) = &mut self.detail_state {
                                if detail.mod_id == mod_id {
                                    detail.settings_state.mark_saved();
                                }
                            }
                            self.toast_mod_change(format!("Saved settings for '{}'.", mod_id));
                            self.spawn_load_installed(ctx);
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::AdvancedSaved { mod_id, result } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(()) => {
                            if let Some(detail) = &mut self.detail_state {
                                if detail.mod_id == mod_id {
                                    detail.adv_dirty = false;
                                }
                            }
                            self.push_toast(
                                ToastLevel::Success,
                                format!("Saved advanced options for '{}'.", mod_id),
                            );
                            self.spawn_load_installed(ctx);
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::SourceSaved { mod_id, result } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(path) => {
                            if let Some(detail) = &mut self.detail_state {
                                if detail.mod_id == mod_id {
                                    detail.source_state.mark_saved();
                                    detail.parsed_source = Some(mod_parser::parse_mod_source(
                                        &detail.source_state.source,
                                    ));
                                }
                            }
                            self.push_toast(
                                ToastLevel::Success,
                                format!("Saved source to {}", path),
                            );
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::CompileFinished {
                    mod_id,
                    dry_run,
                    result,
                } => {
                    self.busy_mods.remove(&mod_id);
                    if let Some(detail) = &mut self.detail_state {
                        if detail.mod_id == mod_id {
                            detail.source_state.compiling = false;
                        }
                    }
                    match result {
                        Ok(res) => {
                            let ok = res.success;
                            let ms = res.duration_ms;
                            if let Some(detail) = &mut self.detail_state {
                                if detail.mod_id == mod_id {
                                    detail.source_state.last_compile = Some(res);
                                    detail.source_state.show_output = true;
                                }
                            }
                            if ok {
                                self.push_toast(
                                    ToastLevel::Success,
                                    format!(
                                        "{} '{}' succeeded in {} ms.",
                                        if dry_run { "Test compile" } else { "Compile" },
                                        mod_id,
                                        ms
                                    ),
                                );
                                if !dry_run {
                                    self.spawn_load_installed(ctx);
                                }
                            } else {
                                self.push_toast(
                                    ToastLevel::Error,
                                    format!(
                                        "Compilation failed for '{}' — see compiler log.",
                                        mod_id
                                    ),
                                );
                            }
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::InstallProgress {
                    mod_id,
                    stage,
                    progress,
                } => {
                    self.active_install_progress = Some((mod_id, stage, progress));
                }

                BgEvent::InstallFinished {
                    mod_id,
                    is_update,
                    result,
                } => {
                    self.busy_mods.remove(&mod_id);
                    if self
                        .active_install_progress
                        .as_ref()
                        .is_some_and(|(id, _, _)| id == &mod_id)
                    {
                        self.active_install_progress = None;
                    }
                    match result {
                        Ok(res) => {
                            let ok = res.success;
                            let err_preview = res
                                .stderr
                                .lines()
                                .find(|l| l.to_ascii_lowercase().contains("error:"))
                                .or_else(|| res.stderr.lines().next())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if !ok && !res.stderr.trim().is_empty() {
                                self.record_error(format!(
                                    "Compile stderr for '{}':\n{}",
                                    mod_id,
                                    res.stderr.trim()
                                ));
                            }
                            if let Some(detail) = &mut self.detail_state {
                                if detail.mod_id == mod_id {
                                    detail.source_state.last_compile = Some(res);
                                    detail.source_state.show_output = true;
                                }
                            }
                            if ok {
                                self.toast_mod_change(format!(
                                    "{} '{}' successfully!",
                                    if is_update { "Updated" } else { "Installed" },
                                    mod_id
                                ));
                                self.spawn_load_installed(ctx);
                                self.spawn_load_engine_status(ctx);
                            } else {
                                let detail_msg = if err_preview.is_empty() {
                                    format!("Compilation failed while installing '{}'. See Engine & Sync -> Error Logs.", mod_id)
                                } else {
                                    format!("Compilation failed for '{}': {}", mod_id, err_preview)
                                };
                                self.push_toast(ToastLevel::Error, detail_msg);
                            }
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::UninstallFinished { mod_id, result } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(()) => {
                            self.push_toast(
                                ToastLevel::Success,
                                format!("Uninstalled '{}'.", mod_id),
                            );
                            self.spawn_load_installed(ctx);
                            if let Some(detail) = &self.detail_state {
                                if detail.mod_id == mod_id {
                                    self.active_view = ActiveView::Installed;
                                    self.detail_state = None;
                                }
                            }
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::AppSettingsSaved(res) => match res {
                    Ok(()) => {
                        self.app_settings_state.app_dirty = false;
                        self.push_toast(
                            ToastLevel::Success,
                            "Saved Windhawk application settings.",
                        );
                        self.spawn_load_engine_status(ctx);
                    }
                    Err(e) => self.push_toast(ToastLevel::Error, e),
                },

                BgEvent::EngineSettingsSaved(res) => match res {
                    Ok(()) => {
                        self.app_settings_state.engine_dirty = false;
                        self.push_toast(
                            ToastLevel::Success,
                            "Saved Windhawk engine settings.",
                        );
                        self.spawn_load_engine_status(ctx);
                    }
                    Err(e) => self.push_toast(ToastLevel::Error, e),
                },

                BgEvent::MigrationFinished(res) => {
                    self.engine_action_busy = false;
                    match res {
                        Ok(msg) => {
                            let summary = if msg.trim().is_empty() {
                                "Migration to Standalone WindhawkRust completed!".to_string()
                            } else {
                                msg.lines()
                                    .last()
                                    .unwrap_or("Migration completed!")
                                    .to_string()
                            };
                            self.push_toast(ToastLevel::Success, summary);
                            self.paths =
                                windhawk_store::discover_paths_for_mode(RuntimeMode::Standalone);
                            self.app_settings_state.initialized = false;
                            self.spawn_load_installed(ctx);
                            self.spawn_load_engine_status(ctx);
                        }
                        Err(e) => {
                            self.push_toast(ToastLevel::Error, format!("Migration failed: {}", e))
                        }
                    }
                }

                BgEvent::EngineActionFinished { action, result } => {
                    self.engine_action_busy = false;
                    match result {
                        Ok(msg) => {
                            let text = if msg.trim().is_empty() {
                                format!("{} completed.", action)
                            } else {
                                format!("{}: {}", action, msg.lines().next().unwrap_or("OK"))
                            };
                            self.push_toast(ToastLevel::Success, text);
                            self.spawn_load_engine_status(ctx);
                        }
                        Err(e) => {
                            self.push_toast(ToastLevel::Error, format!("{} failed: {}", action, e))
                        }
                    }
                }

                BgEvent::OriginCheckFinished(res) => {
                    self.origin_sync_busy = false;
                    match res {
                        Ok((cfg, report)) => {
                            self.origin_sync_cfg = cfg;
                            self.origin_sync_dirty = false;
                            let msg = if report.not_modified {
                                format!(
                                    "Origin up to date (304 Not Modified, {} pending official updates).",
                                    report.pending_updates.len()
                                )
                            } else {
                                format!(
                                    "Origin checked ({} mods): {} official update{} available.",
                                    report.catalog_mod_count,
                                    report.pending_updates.len(),
                                    if report.pending_updates.len() == 1 {
                                        ""
                                    } else {
                                        "s"
                                    }
                                )
                            };
                            self.push_toast(ToastLevel::Success, msg);
                            self.spawn_load_installed(ctx);
                        }
                        Err(e) => {
                            self.push_toast(ToastLevel::Error, format!("Origin check failed: {}", e));
                        }
                    }
                }

                BgEvent::OriginApplyFinished(res) => {
                    self.origin_sync_busy = false;
                    match res {
                        Ok((cfg, ok, fail)) => {
                            self.origin_sync_cfg = cfg;
                            self.origin_sync_dirty = false;
                            if fail == 0 {
                                self.push_toast(
                                    ToastLevel::Success,
                                    format!("Updated {} official mod(s) from Origin.", ok),
                                );
                            } else {
                                self.push_toast(
                                    ToastLevel::Warning,
                                    format!("Updated {} official mod(s), {} failed.", ok, fail),
                                );
                            }
                            self.spawn_load_installed(ctx);
                        }
                        Err(e) => {
                            self.push_toast(
                                ToastLevel::Error,
                                format!("Origin update failed: {}", e),
                            );
                        }
                    }
                }

                BgEvent::OriginHeadersSynced(res) => {
                    self.origin_sync_busy = false;
                    match res {
                        Ok(msg) => self.push_toast(ToastLevel::Success, msg),
                        Err(e) => {
                            self.push_toast(ToastLevel::Error, format!("Header sync failed: {}", e))
                        }
                    }
                }

                BgEvent::CustomModCreated(res) => {
                    self.engine_action_busy = false;
                    match res {
                        Ok(new_id) => {
                            self.push_toast(
                                ToastLevel::Success,
                                format!("Created protected custom mod '{}'.", new_id),
                            );
                            self.spawn_load_installed(ctx);
                            self.open_mod_detail(
                                ctx,
                                new_id,
                                ReturnTab::Installed,
                                DetailTab::Source,
                            );
                        }
                        Err(e) => {
                            self.push_toast(
                                ToastLevel::Error,
                                format!("Custom mod creation failed: {}", e),
                            );
                        }
                    }
                }

                BgEvent::OriginProtectedChanged {
                    mod_id,
                    protected,
                    result,
                } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(()) => {
                            if let Some(m) = self.installed_mods.iter_mut().find(|m| m.id == mod_id)
                            {
                                m.origin_protected = protected || m.is_custom;
                            }
                            self.push_toast(
                                ToastLevel::Success,
                                if protected {
                                    format!("Protected '{}' from Origin auto-updates.", mod_id)
                                } else {
                                    format!("Enabled Origin auto-updates for '{}'.", mod_id)
                                },
                            );
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, e),
                    }
                }

                BgEvent::AppUpdateChecked(info) => {
                    if let Some(ref u) = info {
                        self.push_toast(
                            ToastLevel::Info,
                            format!(
                                "New Windhawk Rust v{} available! Click 'Update Now' in the top banner.",
                                u.latest_version
                            ),
                        );
                    }
                    self.available_app_update = info;
                }

                BgEvent::AppUpdateApplied(res) => {
                    self.app_update_busy = false;
                    match res {
                        Ok(msg) => {
                            self.push_toast(ToastLevel::Success, msg);
                            #[cfg(target_os = "windows")]
                            {
                                // Exit cleanly so the detached updater script swaps binaries & relaunches!
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        Err(e) => self.push_toast(
                            ToastLevel::Error,
                            format!("App auto-update failed: {}", e),
                        ),
                    }
                }

                BgEvent::ResetToOriginFinished { mod_id, result } => {
                    self.busy_mods.remove(&mod_id);
                    match result {
                        Ok(cr) => {
                            if cr.success {
                                self.push_toast(
                                    ToastLevel::Success,
                                    format!("Reset '{}' to official Origin source.", mod_id),
                                );
                                self.spawn_load_installed(ctx);
                                self.spawn_load_mod_source(ctx, mod_id, true);
                            } else {
                                self.push_toast(
                                    ToastLevel::Error,
                                    format!("Reset '{}' failed to compile.", mod_id),
                                );
                            }
                        }
                        Err(e) => self.push_toast(ToastLevel::Error, format!("Reset failed: {}", e)),
                    }
                }
            }
        }

        // Expire old toasts cleanly
        self.toasts
            .retain(|t| t.created_at.elapsed().as_secs_f32() < t.duration_secs);
    }

    /// Clean 224px DesignBookmark-style Left Navigation Rail.
    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let pending_updates = self.count_pending_updates();
        let active_mods_count = self.installed_mods.iter().filter(|m| m.is_enabled()).count();
        let engine_running = self.is_engine_running();
        let any_busy = self.loading_installed
            || self.loading_catalog
            || self.loading_engine
            || self.engine_action_busy
            || self.origin_sync_busy
            || !self.busy_mods.is_empty();

        let panel_resp = egui::SidePanel::left("left_nav_rail")
            .resizable(false)
            .exact_width(SIDEBAR_WIDTH)
            .frame(
                Frame::NONE
                    .fill(p.bg_sidebar)
                    .inner_margin(Margin::symmetric(14, 16)),
            )
            .show(ctx, |ui| {
                // 1. Brand Lockup
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (brand_rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    let painter = ui.painter();
                    painter.rect(
                        brand_rect,
                        CornerRadius::same(9),
                        p.accent_cta,
                        Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 40),
                        ),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        brand_rect.center(),
                        Align2::CENTER_CENTER,
                        "WH",
                        FontId::new(13.5, theme::font_semibold()),
                        Color32::WHITE,
                    );

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(theme::heading_text("Windhawk Rust", 15.0, p.text_primary));
                        let subtitle = if self.paths.mode.is_standalone() {
                            "v1.0 • Pure Rust"
                        } else {
                            "v1.0 • Legacy Mode"
                        };
                        ui.label(RichText::new(subtitle).size(11.0).color(p.text_muted));
                    });
                });

                ui.add_space(14.0);
                paint_hairline_divider(ui, p.border_subtle);
                ui.add_space(12.0);

                // 2. Primary Navigation
                ui.label(
                    RichText::new("WORKSPACE")
                        .size(10.5)
                        .color(p.text_muted)
                        .family(theme::font_semibold()),
                );
                ui.add_space(6.0);

                let installed_active = self.active_view == ActiveView::Installed
                    || (self.active_view == ActiveView::ModDetail
                        && self
                            .detail_state
                            .as_ref()
                            .map(|d| d.return_to == ReturnTab::Installed)
                            .unwrap_or(false));

                let explore_active = self.active_view == ActiveView::Explore
                    || (self.active_view == ActiveView::ModDetail
                        && self
                            .detail_state
                            .as_ref()
                            .map(|d| d.return_to == ReturnTab::Explore)
                            .unwrap_or(false));

                let installed_badge = theme::format_number_commas(self.installed_mods.len());
                let updates_dot = if pending_updates > 0 {
                    Some(p.warning)
                } else {
                    None
                };
                let installed_tip = if pending_updates > 0 {
                    format!(
                        "Installed Mods (Ctrl+1)\n{} official update{} available",
                        pending_updates,
                        if pending_updates == 1 { "" } else { "s" }
                    )
                } else {
                    "Installed Mods (Ctrl+1)".to_string()
                };
                if theme::sidebar_nav_item_with_dot(
                    ui,
                    "▣",
                    "Installed Mods",
                    Some(&installed_badge),
                    updates_dot,
                    installed_active,
                )
                .on_hover_text(installed_tip)
                .clicked()
                {
                    self.clear_detail_buffers();
                    self.active_view = ActiveView::Installed;
                }

                ui.add_space(3.0);

                let catalog_badge = self
                    .catalog
                    .as_ref()
                    .map(|c| theme::format_number_commas(c.mods.len()));
                let catalog_dot = if self.loading_catalog {
                    Some(p.accent)
                } else {
                    None
                };
                if theme::sidebar_nav_item_with_dot(
                    ui,
                    "◈",
                    "Explore Catalog",
                    catalog_badge.as_deref(),
                    catalog_dot,
                    explore_active,
                )
                .on_hover_text("Browse Windhawk Mod Directory (Ctrl+2)")
                .clicked()
                {
                    self.clear_detail_buffers();
                    self.active_view = ActiveView::Explore;
                }

                ui.add_space(3.0);

                let engine_dot = if engine_running {
                    Some(p.success)
                } else {
                    Some(p.danger)
                };
                let sync_badge = if self.origin_sync_busy {
                    Some("Sync")
                } else {
                    None
                };
                if theme::sidebar_nav_item_with_dot(
                    ui,
                    "◎",
                    "Engine & Sync",
                    sync_badge,
                    engine_dot,
                    self.active_view == ActiveView::Settings,
                )
                .on_hover_text("Engine Status & Realtime Origin Sync (Ctrl+3)")
                .clicked()
                {
                    self.clear_detail_buffers();
                    self.active_view = ActiveView::Settings;
                    self.last_telemetry_refresh = Instant::now();
                    self.spawn_load_engine_status(ctx);
                }

                ui.add_space(16.0);

                // 3. Prominent "+ New Custom Mod" Quick-Create CTA
                let new_mod_btn = egui::Button::new(theme::heading_text(
                    "+  New Custom Mod",
                    13.0,
                    Color32::WHITE,
                ))
                .fill(p.accent_cta)
                .stroke(Stroke::new(1.0_f32, p.accent))
                .corner_radius(CornerRadius::same(8))
                .min_size(Vec2::new(ui.available_width(), 34.0));
                if ui
                    .add(new_mod_btn)
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Create a protected custom C++ mod in Custom Mod Studio")
                    .clicked()
                {
                    self.clear_detail_buffers();
                    self.active_view = ActiveView::Installed;
                    self.new_mod_modal.reset_and_open();
                }

                if any_busy {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let label = if self.origin_sync_busy {
                            "Syncing Origin..."
                        } else if !self.busy_mods.is_empty() {
                            "Applying changes..."
                        } else {
                            "Refreshing..."
                        };
                        ui.label(RichText::new(label).size(11.5).color(p.accent));
                    });
                }

                // 4. Bottom-Pinned Compact Status & Utility Card
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    // Keyboard quick-hint micro footer
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        theme::kbd_chip(ui, "Ctrl+K");
                        ui.label(RichText::new("Search").size(11.0).color(p.text_muted));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            theme::kbd_chip(ui, "F5");
                        });
                    });

                    // Compact status & controls card
                    Frame::NONE
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 8.0;

                                // Row 1: Live Engine 1-Glance Status (click to open Engine & Sync)
                                let row_inner = ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 7.0;
                                    let (dot_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                                    let dot = if engine_running { p.success } else { p.danger };
                                    ui.painter().circle_filled(
                                        dot_rect.center(),
                                        5.5,
                                        Color32::from_rgba_unmultiplied(
                                            dot.r(),
                                            dot.g(),
                                            dot.b(),
                                            55,
                                        ),
                                    );
                                    ui.painter().circle_filled(dot_rect.center(), 3.4, dot);

                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        let headline = if engine_running {
                                            "Engine Active"
                                        } else {
                                            "Engine Stopped"
                                        };
                                        ui.label(theme::heading_text(
                                            headline,
                                            12.5,
                                            p.text_primary,
                                        ));
                                        let detail = format!(
                                            "{} active mod{}",
                                            active_mods_count,
                                            if active_mods_count == 1 { "" } else { "s" }
                                        );
                                        ui.label(
                                            RichText::new(detail)
                                                .size(11.0)
                                                .color(p.text_secondary),
                                        );
                                    });
                                });
                                let full_row_rect = egui::Rect::from_min_max(
                                    row_inner.response.rect.min,
                                    egui::pos2(
                                        ui.max_rect().right(),
                                        row_inner.response.rect.max.y,
                                    ),
                                );
                                if ui
                                    .interact(
                                        full_row_rect,
                                        ui.id().with("sidebar_engine_status_click"),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Open Engine & Realtime Sync (Ctrl+3)")
                                    .clicked()
                                {
                                    self.clear_detail_buffers();
                                    self.active_view = ActiveView::Settings;
                                    self.last_telemetry_refresh = Instant::now();
                                    self.spawn_load_engine_status(ctx);
                                }

                                paint_hairline_divider(ui, p.border_subtle);

                                // Row 2: 1-Click Dark / Light Theme Switcher
                                let theme_btn_label = if self.theme_mode.is_dark() {
                                    "◐  Switch to Light"
                                } else {
                                    "●  Switch to Dark"
                                };
                                let theme_tip = format!(
                                    "Current: {} theme — click to switch",
                                    self.theme_mode.label()
                                );
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(theme_btn_label)
                                                .size(12.0)
                                                .color(p.text_primary),
                                        )
                                        .fill(p.bg_surface)
                                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                        .corner_radius(CornerRadius::same(7))
                                        .min_size(Vec2::new(ui.available_width(), 27.0)),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(theme_tip)
                                    .clicked()
                                {
                                    self.toggle_theme(ctx);
                                }

                                // Row 3: Admin badge + Refresh button
                                ui.horizontal(|ui| {
                                    if self.engine_status.is_admin {
                                        theme::status_badge(
                                            ui,
                                            "Admin",
                                            p.success,
                                            p.success_soft,
                                            p.success,
                                        );
                                    } else if ui
                                        .add(
                                            egui::Button::new(theme::heading_text(
                                                "Elevate",
                                                11.5,
                                                p.warning,
                                            ))
                                            .fill(p.warning_soft)
                                            .stroke(Stroke::new(1.0_f32, p.warning))
                                            .corner_radius(CornerRadius::same(8))
                                            .min_size(Vec2::new(0.0, 24.0)),
                                        )
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(
                                            "Relaunch as Administrator for registry & mod writes",
                                        )
                                        .clicked()
                                    {
                                        match engine::relaunch_as_admin() {
                                            Ok(()) => self.push_toast(
                                                ToastLevel::Info,
                                                "Requested Administrator elevation via UAC.",
                                            ),
                                            Err(e) => self
                                                .push_toast(ToastLevel::Error, format!("{:#}", e)),
                                        }
                                    }

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let refresh_disabled = self.loading_installed
                                            || self.loading_catalog
                                            || self.loading_engine;
                                        ui.add_enabled_ui(!refresh_disabled, |ui| {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new("↻ Refresh")
                                                            .size(11.5)
                                                            .color(p.text_secondary),
                                                    )
                                                    .fill(p.bg_surface)
                                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                                    .corner_radius(CornerRadius::same(7))
                                                    .min_size(Vec2::new(0.0, 24.0)),
                                                )
                                                .on_hover_cursor(CursorIcon::PointingHand)
                                                .on_hover_text(
                                                    "Reload mods, catalog & engine status (F5)",
                                                )
                                                .clicked()
                                            {
                                                self.refresh_all(ctx);
                                            }
                                        });
                                    });
                                });
                            });
                        });
                });
            });

        // Paint crisp 1px vertical separator on the right edge of the sidebar
        let rect = panel_resp.response.rect;
        ctx.layer_painter(panel_resp.response.layer_id).vline(
            rect.right() - 0.5,
            rect.y_range(),
            Stroke::new(1.0_f32, p.border_subtle),
        );
    }

    /// Sleek floating bottom-right toast stack (zero layout jump on main canvas).
    fn render_toast_overlay(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let p = theme::palette(ctx);
        let mut dismiss_idx = None;
        let now = Instant::now();

        // Smooth Liquid-Island entrance animation (Skiper / SmoothUI / LiquidComponents style)
        let newest_age = self
            .toasts
            .last()
            .map(|t| now.duration_since(t.created_at).as_secs_f32())
            .unwrap_or(1.0);
        let enter_raw = (newest_age / 0.24).clamp(0.0, 1.0);
        // Overshoot spring-like cubic curve
        let enter_t = 1.0 - (1.0 - enter_raw).powi(3);
        if enter_raw < 1.0 {
            ctx.request_repaint();
        }
        let slide_y = -16.0 + 30.0 * enter_t;

        egui::Area::new(egui::Id::new("floating_toast_stack"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, slide_y))
            .order(Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    for (i, toast) in self.toasts.iter().enumerate() {
                        let (accent, soft_bg, glyph) = match toast.level {
                            ToastLevel::Success => (p.success, p.success_soft, "✓"),
                            ToastLevel::Error => (p.danger, p.danger_soft, "✕"),
                            ToastLevel::Warning => (p.warning, p.warning_soft, "!"),
                            ToastLevel::Info => (p.accent, p.accent_soft, "✦"),
                        };

                        let island_fill = if p.is_dark {
                            Color32::from_rgba_unmultiplied(12, 15, 24, 242)
                        } else {
                            Color32::from_rgba_unmultiplied(248, 250, 254, 246)
                        };
                        let rim_col = if p.is_dark {
                            Color32::from_rgba_unmultiplied(
                                accent.r().saturating_add(45),
                                accent.g().saturating_add(45),
                                accent.b().saturating_add(45),
                                120,
                            )
                        } else {
                            p.border_strong
                        };

                        let card_resp = Frame::NONE
                            .fill(island_fill)
                            .stroke(Stroke::new(1.25_f32, rim_col))
                            .corner_radius(CornerRadius::same(22))
                            .inner_margin(Margin {
                                left: 12,
                                right: 10,
                                top: 8,
                                bottom: 8,
                            })
                            .shadow(egui::epaint::Shadow {
                                offset: [0, 10],
                                blur: 28,
                                spread: 0,
                                color: if p.is_dark {
                                    Color32::from_black_alpha(165)
                                } else {
                                    Color32::from_black_alpha(38)
                                },
                            })
                            .show(ui, |ui| {
                                ui.set_min_width(240.0);
                                ui.set_max_width(420.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;

                                    // Circular Liquid-Glass semantic badge
                                    let (icon_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                                    ui.painter().circle_filled(icon_rect.center(), 12.0, soft_bg);
                                    ui.painter().circle_stroke(
                                        icon_rect.center(),
                                        12.0,
                                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 110)),
                                    );
                                    ui.painter().text(
                                        icon_rect.center(),
                                        Align2::CENTER_CENTER,
                                        glyph,
                                        FontId::new(12.0, theme::font_semibold()),
                                        accent,
                                    );

                                    ui.vertical(|ui| {
                                        ui.set_max_width(320.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&toast.message)
                                                    .size(12.5)
                                                    .color(p.text_primary),
                                            )
                                            .wrap(),
                                        );
                                    });

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("×")
                                                        .size(13.5)
                                                        .color(p.text_muted),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(10))
                                                .min_size(Vec2::splat(20.0)),
                                            )
                                            .on_hover_cursor(CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            dismiss_idx = Some(i);
                                        }
                                    });
                                });
                            });

                        // Crisp 3px semantic left accent strip
                        let r = card_resp.response.rect;
                        let strip = egui::Rect::from_min_size(
                            egui::pos2(r.left() + 1.0, r.top() + 5.0),
                            Vec2::new(3.0, (r.height() - 10.0).max(8.0)),
                        );
                        ui.painter()
                            .rect_filled(strip, CornerRadius::same(2), accent);
                    }
                });
            });

        if let Some(i) = dismiss_idx {
            self.toasts.remove(i);
        }
    }
}

fn paint_hairline_divider(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .hline(rect.x_range(), rect.center().y, Stroke::new(1.0_f32, color));
    }
}

impl eframe::App for WindhawkApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);

        // Track user activity & viewport focus/minimized state for 0% idle CPU and RAM trimming
        let has_input = ctx.input(|i| !i.events.is_empty());
        let (is_minimized, is_focused) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.minimized.unwrap_or(false), vp.focused.unwrap_or(true))
        });

        if has_input {
            self.last_interaction = Instant::now();
            self.trimmed_since_interaction = false;
        }

        // Trim process working set once when minimized or idle/unfocused for >10s (rate-limited)
        let idle_elapsed = self.last_interaction.elapsed();
        let should_trim_idle = is_minimized
            || (!is_focused && idle_elapsed >= Duration::from_secs(10))
            || idle_elapsed >= Duration::from_secs(20);
        if should_trim_idle && !self.trimmed_since_interaction {
            let cooldown_ok = self
                .last_trim
                .map(|t| t.elapsed() >= Duration::from_secs(15))
                .unwrap_or(true);
            if cooldown_ok {
                engine::trim_process_working_set();
                self.last_trim = Some(Instant::now());
                self.trimmed_since_interaction = true;
            }
        }

        // Global keyboard shortcuts (Ctrl+K, Ctrl+1/2/3, F5, Esc)
        self.handle_global_shortcuts(ctx);

        // Event-driven repainting ONLY (never spin-repaint when idle!)
        if !self.toasts.is_empty() {
            let next_expiry = self
                .toasts
                .iter()
                .map(|t| (t.duration_secs - t.created_at.elapsed().as_secs_f32()).max(0.05))
                .fold(f32::INFINITY, f32::min);
            ctx.request_repaint_after(Duration::from_secs_f32(next_expiry));
        }

        // Gentle 3-second live telemetry refresh ONLY while viewing Engine & Sync tab
        if self.active_view == ActiveView::Settings && !is_minimized && is_focused {
            let since_refresh = self.last_telemetry_refresh.elapsed();
            if since_refresh >= Duration::from_secs(3) {
                if !self.loading_engine && !self.engine_action_busy {
                    self.last_telemetry_refresh = Instant::now();
                    self.spawn_load_engine_status(ctx);
                }
                ctx.request_repaint_after(Duration::from_secs(3));
            } else {
                ctx.request_repaint_after(Duration::from_secs(3) - since_refresh);
            }
        }

        // Left Navigation Rail
        self.render_sidebar(ctx);

        // Focused Main Content Canvas
        let p = theme::palette(ctx);
        egui::CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(p.bg_canvas)
                    .inner_margin(Margin::symmetric(24, 20)),
            )
            .show(ctx, |ui| {
                // Built-in App Auto-Update Notification Banner (1-Click In-Place Self-Updater!)
                if !self.app_update_dismissed {
                    if let Some(upd) = self.available_app_update.clone() {
                        Frame::NONE
                            .fill(p.bg_card)
                            .stroke(Stroke::new(1.2_f32, p.accent))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    theme::status_badge(
                                        ui,
                                        &format!("v{}", upd.latest_version),
                                        p.accent,
                                        p.accent_soft,
                                        p.accent,
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "New Windhawk Rust update available (current v{})",
                                            upd.current_version
                                        ))
                                        .size(13.0)
                                        .color(p.text_primary),
                                    );

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("×")
                                                        .size(14.0)
                                                        .color(p.text_muted),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE),
                                            )
                                            .clicked()
                                        {
                                            self.app_update_dismissed = true;
                                        }
                                        if theme::secondary_button(ui, "Release Notes").clicked() {
                                            let _ = open::that(&upd.release_url);
                                        }
                                        ui.add_enabled_ui(!self.app_update_busy, |ui| {
                                            let btn_label = if self.app_update_busy {
                                                "Updating..."
                                            } else {
                                                "Update Now"
                                            };
                                            if theme::primary_button(ui, btn_label).clicked() {
                                                self.app_update_busy = true;
                                                self.push_toast(
                                                    ToastLevel::Info,
                                                    format!(
                                                        "Downloading Windhawk Rust v{}...",
                                                        upd.latest_version
                                                    ),
                                                );
                                                let tx = self.tx.clone();
                                                let ctx_c = ctx.clone();
                                                let info_c = upd.clone();
                                                std::thread::spawn(move || {
                                                    let res = self_update::download_and_apply_update(
                                                        &info_c,
                                                    )
                                                    .map_err(|e| format!("{:#}", e));
                                                    let _ = tx.send(BgEvent::AppUpdateApplied(res));
                                                    ctx_c.request_repaint();
                                                });
                                            }
                                        });
                                    });
                                });
                            });
                        ui.add_space(12.0);
                    }
                }

                // Live Mod Download & Compile Progress Bar Banner
                if let Some((_mod_id, stage, progress)) = &self.active_install_progress {
                    Frame::NONE
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0_f32, p.accent))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new(stage)
                                        .size(13.0)
                                        .color(p.text_primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!("{}%", (progress * 100.0).round() as u32))
                                            .size(12.5)
                                            .color(p.accent),
                                    );
                                });
                            });
                            ui.add_space(6.0);
                            ui.add(
                                egui::ProgressBar::new(*progress)
                                    .desired_height(6.0)
                                    .animate(true),
                            );
                        });
                    ui.add_space(12.0);
                    ctx.request_repaint_after(Duration::from_millis(60));
                }
                egui::ScrollArea::vertical()
                    .id_salt("main_content_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_view {
                        ActiveView::Installed => {
                            let catalog_map: HashMap<String, &CatalogMod> = self
                                .catalog
                                .as_ref()
                                .map(|c| c.mods.iter().map(|m| (m.id.clone(), m)).collect())
                                .unwrap_or_default();

                            let show_migration_banner = !self.paths.mode.is_standalone()
                                && !self.engine_status.standalone_migrated
                                && self.engine_status.legacy_present;

                            let act = render_installed_view(
                                ui,
                                &self.installed_mods,
                                &catalog_map,
                                &mut self.installed_search,
                                self.loading_installed,
                                &self.busy_mods,
                                self.paths.mode.is_standalone(),
                                show_migration_banner,
                                &self.origin_sync_cfg,
                                self.origin_sync_busy,
                                &mut self.new_mod_modal,
                            );

                            match act {
                                InstalledAction::ToggleEnabled { mod_id, enabled } => {
                                    self.spawn_toggle_mod(ctx, mod_id, enabled);
                                }
                                InstalledAction::OpenDetail { mod_id, tab } => {
                                    self.open_mod_detail(
                                        ctx,
                                        mod_id,
                                        ReturnTab::Installed,
                                        tab,
                                    );
                                }
                                InstalledAction::UpdateMod { mod_id } => {
                                    self.spawn_install_or_update(ctx, mod_id, true);
                                }
                                InstalledAction::GoToExplore => {
                                    self.active_view = ActiveView::Explore;
                                }
                                InstalledAction::GoToMigration => {
                                    self.active_view = ActiveView::Settings;
                                    self.spawn_load_engine_status(ctx);
                                }
                                InstalledAction::SyncOriginNow => {
                                    self.spawn_check_origin(ctx);
                                }
                                InstalledAction::UpdateAllOfficial => {
                                    self.spawn_apply_official_updates(ctx);
                                }
                                InstalledAction::CreateCustomMod {
                                    id,
                                    name,
                                    description,
                                    author,
                                    include_processes,
                                    template,
                                } => {
                                    self.spawn_create_custom_mod(
                                        ctx,
                                        id,
                                        name,
                                        description,
                                        author,
                                        include_processes,
                                        template,
                                    );
                                }
                                InstalledAction::None => {}
                            }
                        }

                        ActiveView::Explore => {
                            let act = render_explore_view(
                                ui,
                                &mut self.explore_state,
                                self.catalog.as_ref(),
                                &self.installed_mods,
                                &self.installed_ids,
                                self.loading_catalog,
                                &self.busy_mods,
                            );

                            match act {
                                ExploreAction::OpenDetail { mod_id } => {
                                    self.open_mod_detail(
                                        ctx,
                                        mod_id,
                                        ReturnTab::Explore,
                                        DetailTab::Details,
                                    );
                                }
                                ExploreAction::InstallOrUpdate { mod_id, is_update } => {
                                    self.spawn_install_or_update(ctx, mod_id, is_update);
                                }
                                ExploreAction::RefreshCatalog => {
                                    self.spawn_load_catalog(ctx);
                                }
                                ExploreAction::None => {}
                            }
                        }

                        ActiveView::ModDetail => {
                            let mut detail_action = ModDetailAction::None;
                            let mut current_mod_id = String::new();
                            let mut current_return = ReturnTab::Installed;

                            if let Some(mut detail) = self.detail_state.take() {
                                current_mod_id = detail.mod_id.clone();
                                current_return = detail.return_to;

                                let installed = self
                                    .installed_mods
                                    .iter()
                                    .find(|m| m.id == detail.mod_id);
                                let catalog_mod = self
                                    .catalog
                                    .as_ref()
                                    .and_then(|c| c.mods.iter().find(|m| m.id == detail.mod_id));
                                let is_busy = self.busy_mods.contains(&detail.mod_id);

                                detail_action = render_mod_detail_view(
                                    ui,
                                    &mut detail,
                                    installed,
                                    catalog_mod,
                                    is_busy,
                                    self.engine_status.is_admin,
                                );

                                self.detail_state = Some(detail);
                            }

                            match detail_action {
                                ModDetailAction::Back => {
                                    self.clear_detail_buffers();
                                    self.active_view = match current_return {
                                        ReturnTab::Installed => ActiveView::Installed,
                                        ReturnTab::Explore => ActiveView::Explore,
                                    };
                                }
                                ModDetailAction::ToggleEnabled(enabled) => {
                                    self.spawn_toggle_mod(ctx, current_mod_id, enabled);
                                }
                                ModDetailAction::InstallOrUpdate { is_update } => {
                                    self.spawn_install_or_update(
                                        ctx,
                                        current_mod_id,
                                        is_update,
                                    );
                                }
                                ModDetailAction::Uninstall => {
                                    self.spawn_uninstall_mod(ctx, current_mod_id);
                                }
                                ModDetailAction::SaveSettings => {
                                    if let Some(detail) = &self.detail_state {
                                        let values = detail.settings_state.values.clone();
                                        self.busy_mods.insert(current_mod_id.clone());
                                        let tx = self.tx.clone();
                                        let ctx_c = ctx.clone();
                                        let paths = self.paths.clone();
                                        std::thread::spawn(move || {
                                            let res = windhawk_store::save_mod_settings(
                                                &paths,
                                                &current_mod_id,
                                                &values,
                                            )
                                            .map_err(|e| format!("{:#}", e));
                                            let _ = tx.send(BgEvent::SettingsSaved {
                                                mod_id: current_mod_id,
                                                result: res,
                                            });
                                            ctx_c.request_repaint();
                                        });
                                    }
                                }
                                ModDetailAction::SaveAdvanced => {
                                    if let Some(detail) = &self.detail_state {
                                        let logging = detail.adv_logging;
                                        let debug_logging = detail.adv_debug_logging;
                                        let custom_inc =
                                            ModDetailState::parse_lines(&detail.adv_custom_include);
                                        let custom_exc =
                                            ModDetailState::parse_lines(&detail.adv_custom_exclude);
                                        let custom_only = detail.adv_custom_only;

                                        self.busy_mods.insert(current_mod_id.clone());
                                        let tx = self.tx.clone();
                                        let ctx_c = ctx.clone();
                                        let paths = self.paths.clone();
                                        std::thread::spawn(move || {
                                            let res = windhawk_store::save_mod_advanced(
                                                &paths,
                                                &current_mod_id,
                                                logging,
                                                debug_logging,
                                                &custom_inc,
                                                &custom_exc,
                                                custom_only,
                                            )
                                            .map_err(|e| format!("{:#}", e));
                                            let _ = tx.send(BgEvent::AdvancedSaved {
                                                mod_id: current_mod_id,
                                                result: res,
                                            });
                                            ctx_c.request_repaint();
                                        });
                                    }
                                }
                                ModDetailAction::SaveSource => {
                                    if let Some(detail) = &self.detail_state {
                                        let src = detail.source_state.source.clone();
                                        self.busy_mods.insert(current_mod_id.clone());
                                        let tx = self.tx.clone();
                                        let ctx_c = ctx.clone();
                                        let paths = self.paths.clone();
                                        std::thread::spawn(move || {
                                            let res = windhawk_store::save_mod_source(
                                                &paths,
                                                &current_mod_id,
                                                &src,
                                            )
                                            .map(|p| p.display().to_string())
                                            .map_err(|e| format!("{:#}", e));
                                            let _ = tx.send(BgEvent::SourceSaved {
                                                mod_id: current_mod_id,
                                                result: res,
                                            });
                                            ctx_c.request_repaint();
                                        });
                                    }
                                }
                                ModDetailAction::Compile { dry_run } => {
                                    if let Some(detail) = &self.detail_state {
                                        let src = detail.source_state.source.clone();
                                        self.spawn_compile_mod(
                                            ctx,
                                            current_mod_id,
                                            src,
                                            dry_run,
                                        );
                                    }
                                }
                                ModDetailAction::ReloadSource => {
                                    let prefer_local = self.installed_ids.contains(&current_mod_id);
                                    self.spawn_load_mod_source(ctx, current_mod_id, prefer_local);
                                }
                                ModDetailAction::ForkToCustom { new_id, new_name } => {
                                    self.engine_action_busy = true;
                                    self.push_toast(
                                        ToastLevel::Info,
                                        format!("Forking '{}' to '{}'...", current_mod_id, new_id),
                                    );
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = windhawk_store::fork_mod_to_custom(
                                            &paths,
                                            &current_mod_id,
                                            &new_id,
                                            &new_name,
                                        )
                                        .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::CustomModCreated(res));
                                        ctx_c.request_repaint();
                                    });
                                }
                                ModDetailAction::SetOriginProtected(protected) => {
                                    self.busy_mods.insert(current_mod_id.clone());
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = windhawk_store::set_mod_origin_protected(
                                            &paths,
                                            &current_mod_id,
                                            protected,
                                        )
                                        .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::OriginProtectedChanged {
                                            mod_id: current_mod_id,
                                            protected,
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                ModDetailAction::ResetToOrigin => {
                                    self.busy_mods.insert(current_mod_id.clone());
                                    self.push_toast(
                                        ToastLevel::Info,
                                        format!(
                                            "Resetting '{}' to official Origin source...",
                                            current_mod_id
                                        ),
                                    );
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = windhawk_store::reset_mod_to_origin(
                                            &paths,
                                            &current_mod_id,
                                        )
                                        .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::ResetToOriginFinished {
                                            mod_id: current_mod_id,
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                ModDetailAction::None => {}
                            }
                        }

                        ActiveView::Settings => {
                            let act = render_app_settings_view(
                                ui,
                                &mut self.app_settings_state,
                                &self.engine_status,
                                &mut self.origin_sync_cfg,
                                &mut self.origin_sync_dirty,
                                self.origin_sync_busy,
                                self.loading_engine,
                                self.engine_action_busy,
                                &self.error_logs,
                            );

                            match act {
                                AppSettingsAction::RefreshEngine => {
                                    if !self.origin_sync_dirty {
                                        self.origin_sync_cfg =
                                            origin_sync::load_origin_sync_config(&self.paths);
                                    }
                                    self.spawn_load_engine_status(ctx);
                                }
                                AppSettingsAction::SaveOriginSyncConfig => {
                                    match origin_sync::save_origin_sync_config(
                                        &self.paths,
                                        &self.origin_sync_cfg,
                                    ) {
                                        Ok(()) => {
                                            self.origin_sync_dirty = false;
                                            self.push_toast(
                                                ToastLevel::Success,
                                                "Saved Realtime Origin Sync configuration.",
                                            );
                                        }
                                        Err(e) => self.push_toast(
                                            ToastLevel::Error,
                                            format!("Failed to save Origin Sync config: {:#}", e),
                                        ),
                                    }
                                }
                                AppSettingsAction::CheckAndSyncOriginNow => {
                                    if self.origin_sync_dirty {
                                        let _ = origin_sync::save_origin_sync_config(
                                            &self.paths,
                                            &self.origin_sync_cfg,
                                        );
                                        self.origin_sync_dirty = false;
                                    }
                                    self.spawn_check_origin(ctx);
                                }
                                AppSettingsAction::UpdateAllOfficialMods => {
                                    self.spawn_apply_official_updates(ctx);
                                }
                                AppSettingsAction::SyncOriginHeaders => {
                                    self.spawn_sync_origin_headers(ctx);
                                }
                                AppSettingsAction::SwitchMode(mode) => {
                                    self.paths = windhawk_store::discover_paths_for_mode(mode);
                                    self.app_settings_state.initialized = false;
                                    self.push_toast(
                                        ToastLevel::Info,
                                        format!("Switched to {}.", mode.label()),
                                    );
                                    self.spawn_load_installed(ctx);
                                    self.spawn_load_engine_status(ctx);
                                }
                                AppSettingsAction::MigrateFromLegacy => {
                                    self.engine_action_busy = true;
                                    self.push_toast(
                                        ToastLevel::Info,
                                        "Migrating mods, settings & headers to Standalone WindhawkRust...",
                                    );
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::migrate_from_legacy(&paths)
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::MigrationFinished(res));
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::InstallStartStandaloneService => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res =
                                            engine::install_and_start_standalone_service(&paths)
                                                .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Start WindhawkRust Service".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::StopStandaloneService => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::stop_standalone_service(&paths)
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Stop WindhawkRust Service".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::UninstallStandaloneService => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::uninstall_standalone_service(&paths)
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Uninstall WindhawkRust Service".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::EjectAllStandaloneMods => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::eject_all_standalone_mods(&paths)
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Eject All Mods".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::LaunchDaemonTray => {
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::launch_daemon_tray(&paths)
                                            .map(|_| "System tray launched".to_string())
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Launch System Tray".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::LaunchDaemonForeground => {
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::launch_daemon_foreground(&paths)
                                            .map(|_| "Foreground daemon started".to_string())
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Run Daemon".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::StopLegacyService => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::stop_legacy_windhawk_service()
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Stop Original Windhawk".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::StartLegacyService => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::start_legacy_windhawk_service()
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Start Original Windhawk".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::RestartWindhawk { tray_only } => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::restart_windhawk(&paths, tray_only)
                                            .map(|_| String::new())
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Windhawk restart".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::LaunchSafeMode => {
                                    self.engine_action_busy = true;
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res = engine::launch_windhawk_safe_mode(&paths)
                                            .map(|_| String::new())
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Safe Mode launch".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::RelaunchAsAdmin => {
                                    match engine::relaunch_as_admin() {
                                        Ok(()) => self.push_toast(
                                            ToastLevel::Info,
                                            "Requested Administrator elevation via UAC.",
                                        ),
                                        Err(e) => {
                                            self.push_toast(ToastLevel::Error, format!("{:#}", e))
                                        }
                                    }
                                }
                                AppSettingsAction::SaveAppSettings => {
                                    let settings = self.app_settings_state.app_settings.clone();
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res =
                                            windhawk_store::save_app_settings(&paths, &settings)
                                                .and_then(|_| {
                                                    let _ =
                                                        engine::notify_app_settings_changed(&paths);
                                                    Ok(())
                                                })
                                                .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::AppSettingsSaved(res));
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::SaveEngineSettings => {
                                    let settings = self.app_settings_state.engine_settings.clone();
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    let paths = self.paths.clone();
                                    std::thread::spawn(move || {
                                        let res =
                                            windhawk_store::save_engine_settings(&paths, &settings)
                                                .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineSettingsSaved(res));
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::RestartExplorer => {
                                    self.spawn_restart_explorer(ctx);
                                }
                                AppSettingsAction::InstallClangCompiler => {
                                    self.engine_action_busy = true;
                                    self.push_toast(
                                        ToastLevel::Info,
                                        "Installing standalone Clang++ (llvm-mingw)...",
                                    );
                                    let tx = self.tx.clone();
                                    let ctx_c = ctx.clone();
                                    std::thread::spawn(move || {
                                        let res = compiler::install_llvm_mingw_via_winget()
                                            .map_err(|e| format!("{:#}", e));
                                        let _ = tx.send(BgEvent::EngineActionFinished {
                                            action: "Install Clang++ (llvm-mingw)".to_string(),
                                            result: res,
                                        });
                                        ctx_c.request_repaint();
                                    });
                                }
                                AppSettingsAction::ClearErrorLogs => {
                                    self.error_logs.clear();
                                    let _ = std::fs::remove_file(
                                        self.paths.app_data_dir.join("Logs").join("ui_errors.log"),
                                    );
                                }
                                AppSettingsAction::None => {}
                            }
                        }
                    });
            });

        // Sleek floating bottom-right toast stack
        self.render_toast_overlay(ctx);
    }
}
