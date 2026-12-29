use crate::ui::theme;
use eframe::egui::{self, RichText, Ui};
use winhawk_rust::{AppSettings, EngineSettings, EngineStatus, OriginSyncConfig, RuntimeMode};

#[derive(Debug, Clone, Default)]
pub struct AppSettingsState {
    pub app_settings: AppSettings,
    pub engine_settings: EngineSettings,
    pub app_dirty: bool,
    pub engine_dirty: bool,
    pub initialized: bool,
    pub errors_only: bool,
}

impl AppSettingsState {
    pub fn sync_from_status(&mut self, status: &EngineStatus) {
        if !self.initialized || !self.app_dirty {
            self.app_settings = status.app_settings.clone();
            self.app_dirty = false;
        }
        if !self.initialized || !self.engine_dirty {
            self.engine_settings = status.engine_settings.clone();
            self.engine_dirty = false;
        }
        self.initialized = true;
    }
}

pub enum AppSettingsAction {
    None,
    RefreshEngine,
    SwitchMode(RuntimeMode),
    MigrateFromLegacy,
    InstallStartStandaloneService,
    StopStandaloneService,
    UninstallStandaloneService,
    EjectAllStandaloneMods,
    LaunchDaemonTray,
    LaunchDaemonForeground,
    RestartExplorer,
    InstallClangCompiler,
    StopLegacyService,
    StartLegacyService,
    RestartWindhawk { tray_only: bool },
    LaunchSafeMode,
    RelaunchAsAdmin,
    SaveAppSettings,
    SaveEngineSettings,
    SaveOriginSyncConfig,
    CheckAndSyncOriginNow,
    UpdateAllOfficialMods,
    SyncOriginHeaders,
    ClearErrorLogs,
}

#[allow(clippy::too_many_arguments)]
pub fn render_app_settings_view(
    ui: &mut Ui,
    state: &mut AppSettingsState,
    status: &EngineStatus,
    origin_cfg: &mut OriginSyncConfig,
    origin_dirty: &mut bool,
    origin_sync_busy: bool,
    loading_engine: bool,
    engine_action_busy: bool,
    error_logs: &[String],
) -> AppSettingsAction {
    let mut action = AppSettingsAction::None;
    let p = theme::palette(ui.ctx());
    let is_standalone = status.paths.mode.is_standalone();
    let engine_running = if is_standalone {
        status.standalone_service_running || status.daemon_state.is_some()
    } else {
        status.service_running
    };
    let legacy_installed = status.legacy_present && status.legacy_service_status != "Not Installed";

    // Page Header
    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.label(theme::heading_text("Engine & Sync", 22.0, p.text_primary));
            ui.label(
                RichText::new("Control the background Rust engine, live updates, and system integration.")
                    .color(p.text_secondary)
                    .size(13.0),
            );
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(!loading_engine, |ui| {
                if theme::secondary_button(ui, "Refresh").clicked() {
                    action = AppSettingsAction::RefreshEngine;
                }
            });
            if loading_engine || engine_action_busy {
                ui.spinner();
            }
        });
    });

    ui.add_space(14.0);

    // =========================================================================
    // 1. HERO ENGINE STATUS CARD (Clean, 3 Everyday Actions Only)
    // =========================================================================
    theme::card_frame_for(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());

        ui.horizontal_wrapped(|ui| {
            // Glowing status dot
            let dot_color = if engine_running { p.success } else { p.danger };
            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            let center = dot_rect.center();
            ui.painter()
                .circle_filled(center, 6.0, dot_color.linear_multiply(0.28));
            ui.painter().circle_filled(center, 3.8, dot_color);

            let headline = if engine_running {
                "Windhawk Rust is Running"
            } else {
                "Windhawk Rust is Stopped"
            };
            ui.label(theme::heading_text(headline, 18.0, p.text_primary));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if status.is_admin {
                    theme::status_badge(ui, "Admin", p.success, p.success_soft, p.success);
                } else if theme::secondary_button(ui, "Elevate (Admin)").clicked() {
                    action = AppSettingsAction::RelaunchAsAdmin;
                }
            });
        });

        ui.add_space(6.0);

        // Concise 1-line summary
        let active_mods = status
            .daemon_state
            .as_ref()
            .map(|d| d.active_mod_count)
            .unwrap_or(0);
        let injected_count = status
            .daemon_state
            .as_ref()
            .map(|d| d.injected_processes.len())
            .unwrap_or(0);
        let daemon_mem_mb: Option<f64> = status
            .windhawk_processes
            .iter()
            .find(|proc_info| proc_info.name.to_lowercase().contains("daemon"))
            .map(|proc_info| proc_info.memory_mb);

        let summary = if let Some(mem) = daemon_mem_mb {
            format!(
                "{} active mods  •  {} injected processes  •  Daemon {:.1} MB RAM  •  {}",
                active_mods,
                injected_count,
                mem,
                status.paths.mode.label()
            )
        } else if status.daemon_state.is_some() {
            format!(
                "{} active mods  •  {} injected processes  •  {}",
                active_mods,
                injected_count,
                status.paths.mode.label()
            )
        } else {
            format!(
                "Service: {}  •  {}",
                status.standalone_service_status,
                status.paths.mode.label()
            )
        };
        ui.label(RichText::new(summary).color(p.text_secondary).size(13.0));

        ui.add_space(14.0);

        // ONLY 3 clean everyday action buttons
        ui.add_enabled_ui(!engine_action_busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                if engine_running {
                    if theme::secondary_button(ui, "Stop Engine")
                        .on_hover_text("Stop the WindhawkRust background service")
                        .clicked()
                    {
                        action = AppSettingsAction::StopStandaloneService;
                    }
                } else if theme::primary_button(ui, "Start Engine")
                    .on_hover_text("Install and start the WindhawkRust background service")
                    .clicked()
                {
                    action = AppSettingsAction::InstallStartStandaloneService;
                }

                if theme::secondary_button(ui, "Refresh Explorer")
                    .on_hover_text(
                        "Restart Windows Explorer cleanly to immediately apply taskbar & shell mods",
                    )
                    .clicked()
                {
                    action = AppSettingsAction::RestartExplorer;
                }

                if theme::secondary_button(ui, "Open System Tray")
                    .on_hover_text("Launch the lightweight Windhawk Rust tray icon")
                    .clicked()
                {
                    action = AppSettingsAction::LaunchDaemonTray;
                }

                if is_standalone && !status.compiler_ready {
                    if theme::primary_button(ui, "Install Clang++ (llvm-mingw)")
                        .on_hover_text(
                            "Automatically install standalone llvm-mingw compiler from GitHub (no original Windhawk needed)",
                        )
                        .clicked()
                    {
                        action = AppSettingsAction::InstallClangCompiler;
                    }
                }
            });
        });
    });

    ui.add_space(14.0);

    // =========================================================================
    // 2B. LIVE ERROR & ENGINE LOGS CARD (Always visible for instant diagnostics!)
    // =========================================================================
    theme::card_frame_for(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());

        let mut combined: Vec<String> = Vec::new();
        for e in error_logs {
            combined.push(e.clone());
        }
        for l in &status.recent_logs {
            combined.push(l.clone());
        }
        if let Some(ds) = &status.daemon_state {
            for rl in &ds.recent_logs {
                combined.push(rl.format_line());
            }
        }
        let filtered: Vec<&String> = combined
            .iter()
            .filter(|line| {
                if !state.errors_only {
                    return true;
                }
                let low = line.to_ascii_lowercase();
                low.contains("error")
                    || low.contains("fail")
                    || low.contains("denied")
                    || low.contains("not found")
                    || low.contains("fatal")
                    || low.contains("panic")
            })
            .collect();

        ui.horizontal_wrapped(|ui| {
            ui.label(theme::heading_text("Error & Engine Logs", 16.0, p.text_primary));
            if !error_logs.is_empty() {
                theme::badge(
                    ui,
                    &format!("{} errors", error_logs.len()),
                    p.danger_soft,
                    p.danger,
                );
            } else {
                theme::badge(ui, "Clean", p.success_soft, p.success);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::secondary_button(ui, "Clear").clicked() {
                    action = AppSettingsAction::ClearErrorLogs;
                }
                if theme::secondary_button(ui, "Copy Logs").clicked() {
                    let text = filtered
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.ctx().copy_text(text);
                }
                ui.checkbox(&mut state.errors_only, "Errors only");
            });
        });

        ui.add_space(8.0);
        egui::Frame::NONE
            .fill(p.bg_input)
            .stroke(egui::Stroke::new(1.0_f32, p.border_subtle))
            .corner_radius(egui::CornerRadius::same(10))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("engine_error_logs_scroll")
                    .max_height(180.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.label(
                                RichText::new("No error logs recorded yet.")
                                    .color(p.text_muted)
                                    .size(12.0),
                            );
                        } else {
                            for line in filtered.iter().rev().take(80).rev() {
                                let low = line.to_ascii_lowercase();
                                let col = if low.contains("error")
                                    || low.contains("fail")
                                    || low.contains("fatal")
                                    || low.contains("denied")
                                {
                                    p.danger
                                } else if low.contains("warn") {
                                    p.warning
                                } else {
                                    p.text_secondary
                                };
                                ui.label(RichText::new(*line).monospace().size(11.5).color(col));
                            }
                        }
                    });
            });
    });

    ui.add_space(14.0);

    // =========================================================================
    // 2. REALTIME ORIGIN SYNC CARD (Clean & Effortless)
    // =========================================================================
    theme::card_frame_for(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());

        ui.horizontal_wrapped(|ui| {
            ui.label(theme::heading_text("Realtime Origin Sync", 16.0, p.text_primary));
            ui.add_space(4.0);
            if origin_cfg.enabled {
                theme::status_badge(ui, "Live", p.success, p.success_soft, p.success);
            } else {
                theme::badge(ui, "Paused", p.bg_surface, p.text_muted);
            }
            if let Some(ver) = &origin_cfg.origin_app_version {
                if !ver.is_empty() {
                    theme::badge(ui, &format!("Origin v{}", ver), p.accent_soft, p.accent);
                }
            }
            if *origin_dirty {
                theme::badge(ui, "Unsaved", p.warning_soft, p.warning);
            }
            if origin_sync_busy {
                ui.spinner();
            }
        });

        ui.add_space(12.0);

        // Clean Toggle Row 1: 24/7 Realtime Sync
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("24/7 Realtime Origin Sync")
                        .color(p.text_primary)
                        .size(13.5),
                );
                ui.label(
                    RichText::new("Checks upstream Windhawk catalog using lightweight HTTP ETag.")
                        .color(p.text_secondary)
                        .size(12.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::toggle_switch(ui, &mut origin_cfg.enabled).changed() {
                    *origin_dirty = true;
                }
            });
        });

        ui.add_space(10.0);

        // Clean Toggle Row 2: Auto-Update Official Mods
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Auto-update official mods")
                        .color(p.text_primary)
                        .size(13.5),
                );
                ui.label(
                    RichText::new("Custom mods (local-*) and edited mods are always protected.")
                        .color(p.text_secondary)
                        .size(12.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::toggle_switch(ui, &mut origin_cfg.auto_update_official_mods).changed() {
                    *origin_dirty = true;
                }
            });
        });

        ui.add_space(12.0);

        // Interval Pill Selector
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Check every:")
                    .color(p.text_secondary)
                    .size(12.5),
            );
            for (secs, lbl) in [(60u64, "1m"), (300, "5m"), (900, "15m"), (1800, "30m")] {
                if theme::pill_filter(ui, lbl, origin_cfg.check_interval_secs == secs, None)
                    .clicked()
                {
                    origin_cfg.check_interval_secs = secs;
                    *origin_dirty = true;
                }
            }

            if let Some(last) = &origin_cfg.last_check_at {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("Last check: {}", last))
                            .color(p.text_muted)
                            .size(11.5),
                    );
                });
            }
        });

        ui.add_space(12.0);

        // Primary Sync CTA
        ui.add_enabled_ui(!origin_sync_busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, "Check & Sync Now").clicked() {
                    action = AppSettingsAction::CheckAndSyncOriginNow;
                }
                if !origin_cfg.pending_updates.is_empty() {
                    if theme::secondary_button(
                        ui,
                        &format!(
                            "Update All Official ({})",
                            origin_cfg.pending_updates.len()
                        ),
                    )
                    .clicked()
                    {
                        action = AppSettingsAction::UpdateAllOfficialMods;
                    }
                }
                if *origin_dirty && theme::secondary_button(ui, "Save Settings").clicked() {
                    action = AppSettingsAction::SaveOriginSyncConfig;
                }
            });
        });

        if !origin_cfg.pending_updates.is_empty() {
            ui.add_space(10.0);
            theme::section_frame_for(&p).show(ui, |ui| {
                ui.label(theme::heading_text("Pending Official Updates", 13.0, p.warning));
                ui.add_space(4.0);
                for u in &origin_cfg.pending_updates {
                    ui.label(
                        RichText::new(format!(
                            "• {}  (v{} → v{})",
                            u.mod_id, u.installed_version, u.origin_version
                        ))
                        .color(p.text_primary)
                        .monospace()
                        .size(11.5),
                    );
                }
            });
        }
    });

    ui.add_space(14.0);

    // =========================================================================
    // 3. COLLAPSIBLE ADVANCED & DEVELOPER TOOLS (Closed by Default!)
    // =========================================================================
    theme::card_frame_for(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());

        egui::CollapsingHeader::new(theme::heading_text(
            "Advanced & Developer Tools",
            15.5,
            p.text_primary,
        ))
        .id_salt("engine_advanced_dev_tools")
        .default_open(false)
        .show(ui, |ui| {
            ui.add_space(8.0);

            // A. Daemon, Service & Runtime Mode Controls
            theme::section_frame_for(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::heading_text("Runtime & Service Controls", 14.0, p.text_primary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if legacy_installed {
                            let mut selected_mode = status.paths.mode;
                            if ui
                                .selectable_value(
                                    &mut selected_mode,
                                    RuntimeMode::Legacy,
                                    "Legacy",
                                )
                                .clicked()
                                && selected_mode != status.paths.mode
                            {
                                action = AppSettingsAction::SwitchMode(RuntimeMode::Legacy);
                            }
                            if ui
                                .selectable_value(
                                    &mut selected_mode,
                                    RuntimeMode::Standalone,
                                    "Standalone",
                                )
                                .clicked()
                                && selected_mode != status.paths.mode
                            {
                                action = AppSettingsAction::SwitchMode(RuntimeMode::Standalone);
                            }
                            ui.label(RichText::new("Mode:").color(p.text_muted).size(12.0));
                        }
                    });
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    readiness_badge(ui, "windhawk.dll", status.rust_engine_dll_present);
                    readiness_badge(ui, "windhawk.lib", status.rust_engine_lib_present);
                    readiness_badge(ui, "Daemon EXE", status.daemon_exe_present);
                    readiness_badge(ui, "Clang Compiler", status.compiler_ready);
                    readiness_badge(ui, "Migrated Data", status.standalone_migrated);
                });

                ui.add_space(10.0);
                ui.add_enabled_ui(!engine_action_busy && !origin_sync_busy, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if theme::secondary_button(ui, "Run Daemon (Foreground)").clicked() {
                            action = AppSettingsAction::LaunchDaemonForeground;
                        }
                        if theme::secondary_button(ui, "Eject All Mods").clicked() {
                            action = AppSettingsAction::EjectAllStandaloneMods;
                        }
                        if theme::secondary_button(ui, "Sync API Headers").clicked() {
                            action = AppSettingsAction::SyncOriginHeaders;
                        }
                        if status.standalone_service_status != "Not Installed"
                            && theme::danger_subtle_button(ui, "Uninstall Service").clicked()
                        {
                            action = AppSettingsAction::UninstallStandaloneService;
                        }
                    });

                    // Legacy controls ONLY when original Windhawk is still installed
                    if legacy_installed {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if theme::secondary_button(ui, "Re-Migrate from Legacy").clicked() {
                                action = AppSettingsAction::MigrateFromLegacy;
                            }
                            if status.legacy_service_running {
                                if theme::danger_subtle_button(ui, "Stop Original Windhawk")
                                    .clicked()
                                {
                                    action = AppSettingsAction::StopLegacyService;
                                }
                            } else if theme::secondary_button(ui, "Start Original Windhawk")
                                .clicked()
                            {
                                action = AppSettingsAction::StartLegacyService;
                            }
                            if !is_standalone {
                                if theme::secondary_button(ui, "Restart Legacy (Tray)").clicked() {
                                    action =
                                        AppSettingsAction::RestartWindhawk { tray_only: true };
                                }
                                if theme::secondary_button(ui, "Legacy Safe Mode").clicked() {
                                    action = AppSettingsAction::LaunchSafeMode;
                                }
                            }
                        });
                    }
                });
            });

            ui.add_space(10.0);

            // B. Paths & Diagnostics
            theme::section_frame_for(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::heading_text("Paths & Compiler Diagnostics", 14.0, p.text_primary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::ghost_button(ui, "Open ModsSource").clicked() {
                            let _ = open::that(&status.paths.mods_source_dir);
                        }
                        if theme::ghost_button(ui, "Open AppData").clicked() {
                            let _ = open::that(&status.paths.app_data_dir);
                        }
                    });
                });
                ui.add_space(6.0);
                egui::Grid::new("wh_paths_grid")
                    .num_columns(2)
                    .spacing([16.0, 5.0])
                    .show(ui, |ui| {
                        path_row(ui, "Registry Root:", &format!(r"HKLM\{}", status.paths.registry_root));
                        path_row(ui, "AppData:", &status.paths.app_data_dir.display().to_string());
                        path_row(ui, "ModsSource:", &status.paths.mods_source_dir.display().to_string());
                        path_row(ui, "Engine Dir:", &status.paths.engine_path.display().to_string());
                        path_row(ui, "Include Dir:", &status.paths.include_dir.display().to_string());
                        path_row(ui, "Compiler:", &status.paths.compiler_exe.display().to_string());
                    });
            });

            ui.add_space(10.0);

            // C. Injected Processes & Live Logs
            theme::section_frame_for(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let inj_count = status
                    .daemon_state
                    .as_ref()
                    .map(|d| d.injected_processes.len())
                    .unwrap_or(0);
                ui.label(theme::heading_text(
                    &format!("Injected Processes ({})", inj_count),
                    14.0,
                    p.text_primary,
                ));
                ui.add_space(6.0);

                if let Some(ds) = &status.daemon_state {
                    if ds.injected_processes.is_empty() {
                        ui.label(
                            RichText::new("No processes currently injected.")
                                .color(p.text_muted)
                                .size(12.0),
                        );
                    } else {
                        egui::Grid::new("injected_procs_grid")
                            .num_columns(4)
                            .spacing([14.0, 4.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("PID").color(p.text_muted).size(11.5));
                                ui.label(RichText::new("Process").color(p.text_muted).size(11.5));
                                ui.label(RichText::new("Matched Mods").color(p.text_muted).size(11.5));
                                ui.label(RichText::new("Injected At").color(p.text_muted).size(11.5));
                                ui.end_row();

                                for proc_info in &ds.injected_processes {
                                    ui.label(
                                        RichText::new(proc_info.pid.to_string())
                                            .monospace()
                                            .size(11.5),
                                    );
                                    ui.label(
                                        RichText::new(&proc_info.name)
                                            .monospace()
                                            .size(11.5),
                                    )
                                    .on_hover_text(&proc_info.exe_path);
                                    ui.label(
                                        RichText::new(if proc_info.mods.is_empty() {
                                            "—".to_string()
                                        } else {
                                            proc_info.mods.join(", ")
                                        })
                                        .color(p.accent)
                                        .size(11.5),
                                    );
                                    ui.label(
                                        RichText::new(&proc_info.injected_at)
                                            .color(p.text_muted)
                                            .size(11.5),
                                    );
                                    ui.end_row();
                                }
                            });
                    }
                } else {
                    ui.label(
                        RichText::new("Daemon state not available.")
                            .color(p.text_muted)
                            .size(12.0),
                    );
                }

                ui.add_space(10.0);
                ui.label(theme::heading_text(
                    &format!("Live Engine Logs ({} lines)", status.recent_logs.len()),
                    13.5,
                    p.text_primary,
                ));
                ui.add_space(4.0);
                if status.recent_logs.is_empty() {
                    ui.label(
                        RichText::new("No engine log lines yet.")
                            .color(p.text_muted)
                            .size(12.0),
                    );
                } else {
                    let log_text = status.recent_logs.join("\n");
                    egui::Frame::NONE
                        .fill(p.bg_code)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("engine_logs_scroll")
                                .max_height(140.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut log_text.as_str())
                                            .code_editor()
                                            .desired_width(f32::INFINITY),
                                    );
                                });
                        });
                }

                if !origin_cfg.recent_events.is_empty() {
                    ui.add_space(8.0);
                    ui.label(theme::heading_text(
                        &format!("Origin Sync Events ({})", origin_cfg.recent_events.len()),
                        13.5,
                        p.text_primary,
                    ));
                    ui.add_space(4.0);
                    let ev_text = origin_cfg
                        .recent_events
                        .iter()
                        .map(|e| format!("[{}] [{}] {}", e.timestamp, e.level, e.message))
                        .collect::<Vec<_>>()
                        .join("\n");
                    egui::Frame::NONE
                        .fill(p.bg_code)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("origin_events_scroll")
                                .max_height(110.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut ev_text.as_str())
                                            .code_editor()
                                            .desired_width(f32::INFINITY),
                                    );
                                });
                        });
                }
            });

            ui.add_space(10.0);

            // D. Raw Application & Engine Registry Settings
            theme::section_frame_for(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(theme::heading_text("Application Registry Settings", 14.0, p.text_primary));
                    if state.app_dirty {
                        theme::badge(ui, "Unsaved", p.warning_soft, p.warning);
                    }
                });
                ui.add_space(6.0);
                if ui
                    .checkbox(
                        &mut origin_cfg.sync_api_headers,
                        "Keep Windhawk C++ API headers synced with Origin",
                    )
                    .changed()
                {
                    *origin_dirty = true;
                }
                if cfg!(target_os = "windows") && status.paths.mode.is_standalone() {
                    let mut auto_update = !state.app_settings.disable_app_auto_update;
                    if ui
                        .checkbox(
                            &mut auto_update,
                            "Automatically install new Windhawk Rust versions while the app is closed",
                        )
                        .changed()
                    {
                        state.app_settings.disable_app_auto_update = !auto_update;
                        state.app_dirty = true;
                    }
                }
                if ui
                    .checkbox(&mut state.app_settings.hide_tray_icon, "Hide system tray icon")
                    .changed()
                {
                    state.app_dirty = true;
                }
                if ui
                    .checkbox(
                        &mut state.app_settings.always_compile_mods_locally,
                        "Always compile mods locally",
                    )
                    .changed()
                {
                    state.app_dirty = true;
                }
                if ui
                    .checkbox(
                        &mut state.app_settings.safe_mode,
                        "Safe Mode (prevent mods from loading)",
                    )
                    .changed()
                {
                    state.app_dirty = true;
                }
                ui.add_space(6.0);
                if theme::secondary_button(ui, "Save App Registry Settings").clicked() {
                    action = AppSettingsAction::SaveAppSettings;
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label(theme::heading_text("Engine Injection Registry Settings", 14.0, p.text_primary));
                    if state.engine_dirty {
                        theme::badge(ui, "Unsaved", p.warning_soft, p.warning);
                    }
                });
                ui.add_space(6.0);
                egui::Grid::new("engine_settings_grid")
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Logging Verbosity:");
                        egui::ComboBox::from_id_salt("engine_log_verbosity")
                            .selected_text(verbosity_label(state.engine_settings.logging_verbosity))
                            .show_ui(ui, |ui| {
                                for level in [0u32, 1, 2] {
                                    if ui
                                        .selectable_value(
                                            &mut state.engine_settings.logging_verbosity,
                                            level,
                                            verbosity_label(level),
                                        )
                                        .changed()
                                    {
                                        state.engine_dirty = true;
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label("Process Inclusion:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut state.engine_settings.include)
                                    .desired_width(320.0),
                            )
                            .changed()
                        {
                            state.engine_dirty = true;
                        }
                        ui.end_row();

                        ui.label("Process Exclusion:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut state.engine_settings.exclude)
                                    .desired_width(320.0),
                            )
                            .changed()
                        {
                            state.engine_dirty = true;
                        }
                        ui.end_row();
                    });

                ui.add_space(6.0);
                if ui
                    .checkbox(
                        &mut state.engine_settings.inject_into_critical_processes,
                        "Inject into critical system processes",
                    )
                    .changed()
                {
                    state.engine_dirty = true;
                }
                if ui
                    .checkbox(
                        &mut state.engine_settings.inject_into_games,
                        "Inject into games",
                    )
                    .changed()
                {
                    state.engine_dirty = true;
                }
                ui.add_space(6.0);
                if theme::secondary_button(ui, "Save Engine Registry Settings").clicked() {
                    action = AppSettingsAction::SaveEngineSettings;
                }
            });
        });
    });

    action
}

fn readiness_badge(ui: &mut Ui, label: &str, ok: bool) {
    let p = theme::palette(ui.ctx());
    if ok {
        theme::status_badge(ui, label, p.success, p.success_soft, p.success);
    } else {
        theme::badge(ui, label, p.bg_surface, p.text_muted);
    }
}

fn path_row(ui: &mut Ui, label: &str, value: &str) {
    let p = theme::palette(ui.ctx());
    ui.label(RichText::new(label).color(p.text_muted).size(12.0));
    ui.label(
        RichText::new(value)
            .color(p.text_primary)
            .monospace()
            .size(11.5),
    );
    ui.end_row();
}

fn verbosity_label(level: u32) -> &'static str {
    match level {
        0 => "0 - None",
        1 => "1 - Error",
        _ => "2 - Detailed",
    }
}
