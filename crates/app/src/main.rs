#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod autostart;
mod blur_glow;
mod daemon;
mod diagnostics;
mod firewall;
mod icon;
mod ipc;
mod popup_win32;
mod shell_menu;
mod single_instance;
mod tray;
mod tray_menu_win32;
mod tray_state;
mod ui;
mod win32_window;

use anyhow::Result;
use clap::Parser;
use daemon::{DaemonCommand, DaemonEvent};
use mi_core::{AccountStore, AppConfig, discovery, paths};
use std::{path::PathBuf, sync::Arc, time::Duration};
use ui::{MiApp, Screen, SendUiMode};

#[derive(Parser, Debug)]
#[command(
    name = "mi-hyperconnect",
    version = mi_core::APP_VERSION,
    about = "Mi HyperConnect Lite (Rust Edition)"
)]
struct Cli {
    /// Run lightweight background host (daemon + tray + native popups, ~22 MB RAM).
    #[arg(long)]
    daemon: bool,

    /// Open Settings / Feature Hub GUI attached to the running background daemon.
    #[arg(long)]
    settings: bool,

    /// Optional initial settings subpage (`mirror`, `modules`, `tray_menu`, `local`).
    #[arg(long)]
    subpage: Option<String>,

    /// Override application data directory for this launch (highest storage-mode priority).
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Open the Light-Mode Send Files window, optionally preloaded with files/folders.
    #[arg(long, num_args = 0..)]
    send_ui: Option<Vec<PathBuf>>,

    /// Print status, active account, and discovered LAN Xiaomi devices.
    #[arg(long)]
    status: bool,

    /// Send one or more files directly to the first discovered Xiaomi device (headless CLI).
    #[arg(long, num_args = 1..)]
    send: Vec<PathBuf>,

    /// Open the standalone Light-Mode Update window (spawned when a newer release is found).
    #[arg(long)]
    update_ui: bool,

    #[arg(long, hide = true)]
    whats_new: bool,

    /// Internal path to a transient release payload JSON inside the app data directory.
    #[arg(long)]
    update_payload: Option<PathBuf>,

    /// Print detailed version including short Git commit SHA.
    #[arg(long)]
    version_verbose: bool,

    /// Open directly on step 1..7 with synthetic demo preview data (6 = right-click Send UI, 7 = update window).
    #[arg(long)]
    preview_step: Option<u8>,

    /// Internal elevated helper: write local-subnet Windows Firewall inbound rules via COM API and exit.
    #[arg(long, hide = true)]
    configure_firewall: bool,

    /// Internal elevated helper: pre-created UTF-8 file path to record COM failure details.
    #[arg(long, hide = true)]
    configure_firewall_err: Option<std::path::PathBuf>,
}

fn main() -> Result<()> {
    win32_window::enable_dpi_awareness();
    let cli = Cli::parse();
    let update_candidate = std::env::current_exe().ok().filter(|exe| {
        let mut backup = exe.as_os_str().to_owned();
        backup.push(".bak");
        std::path::Path::new(&backup).is_file()
    });
    if cli.configure_firewall {
        match firewall::apply_firewall_rules_elevated() {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                if let Some(ref path) = cli.configure_firewall_err {
                    firewall::write_elevated_error_file(path, &err);
                }
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
    }
    // Attach parent console ONLY for CLI commands in Windows Release builds (fixes AUDIT 3.3).
    let is_cli = cli.status || !cli.send.is_empty() || cli.version_verbose;
    if is_cli {
        win32_window::attach_parent_console();
    }
    if cli.version_verbose {
        let sha = option_env!("MI_HC_BUILD_SHA").unwrap_or("unknown");
        println!("mi-hyperconnect {} ({sha})", mi_core::APP_VERSION);
        return Ok(());
    }
    // Use distinct log files per GUI window mode so concurrent Settings,
    // SendFiles, and Update windows never contend on `ui.log` rotation (M-22).
    let log_role = if is_cli {
        "cli"
    } else if cli.daemon {
        "daemon"
    } else if cli.send_ui.is_some() {
        "ui-send"
    } else if cli.update_ui {
        "ui-update"
    } else {
        "ui"
    };
    let config = if cli.preview_step.is_none() {
        let storage = paths::init_storage(cli.data_dir.clone());
        let storage_unavailable = paths::is_storage_unavailable();
        if !storage_unavailable {
            paths::ensure_trusted_app_dirs()?;
            mi_core::common::logging::init_logging_for(log_role, "info");
            AppConfig::load()
        } else {
            // Do NOT touch default AppData or create empty account data when a
            // configured portable/custom target is unavailable or unplugged.
            mi_core::common::logging::init_logging_for(log_role, "info");
            if let mi_core::StorageHealth::TargetUnavailable {
                ref configured_root,
                ref reason,
                ..
            } = storage.health
            {
                tracing::error!(
                    "[storage] target unavailable: {} ({reason}); recovery mode active",
                    configured_root.display()
                );
            }
            AppConfig::default()
        }
    } else {
        mi_core::common::logging::init_logging_for(log_role, "info");
        AppConfig {
            device_name: "我的Windows电脑".into(),
            receive_dir: if cfg!(windows) {
                PathBuf::from(r"C:\Users\Demo\Downloads\MiHyperConnect")
            } else {
                PathBuf::from("/home/demo/Downloads/MiHyperConnect")
            },
            ..AppConfig::default()
        }
    };

    if cli.status {
        let rt = tokio::runtime::Runtime::new()?;
        rt.block_on(async move {
            let store = AccountStore::default_store();
            let active = store.active_record().ok().flatten();
            println!("Config file : {}", paths::config_file().display());
            println!("Receive dir : {}", config.receive_dir.display());
            println!("Clipboard   : {}", config.clipboard_sync_enabled);
            println!("Clip Popup  : {}", config.show_clipboard_popup);
            println!("Shell Menu  : {}", config.show_shell_menu);
            println!(
                "Account     : {}",
                active
                    .map(|a| format!("{} ({})", a.display_name(), a.profile.label()))
                    .unwrap_or_else(|| "not logged in".into())
            );
            let found = discovery::discover_all(Duration::from_secs(3))
                .await
                .unwrap_or_default();
            println!("LAN devices : {}", found.len());
            for ep in found {
                println!("  - {} ({}:{})", ep.name, ep.ip, ep.port);
            }
        });
        return Ok(());
    }

    if !cli.send.is_empty() {
        let rt = tokio::runtime::Runtime::new()?;
        let files = daemon::expand_send_paths(cli.send);
        rt.block_on(async move {
            anyhow::ensure!(!files.is_empty(), "未找到可发送的常规文件");
            let store = AccountStore::default_store();
            let Some((_, account)) = store.load_active().await? else {
                anyhow::bail!("请先登录小米账号（运行 GUI 完成扫码登录）");
            };
            let found = discovery::discover_all(Duration::from_secs(4)).await?;
            let Some(ep) = found.into_iter().next() else {
                anyhow::bail!("未在局域网发现小米设备");
            };
            let cli_device_name = config.device_name.clone();
            let sess = mi_core::Session::connect(
                &account,
                &ep,
                daemon::build_lan_connect_options(
                    account.profile(),
                    config.device_name,
                    mi_core::config::is_pc_device_type(ep.device_type),
                    config.high_speed_transfer,
                    None,
                ),
            )
            .await?;
            let mishare = mi_core::mishare::MiShare::new(sess.clone(), cli_device_name);
            let task = mishare.send_files(files);
            let summary = task.wait().await?;
            let _ = sess.close().await;
            println!(
                "Sent {} files ({} bytes)",
                summary.files.len(),
                summary.bytes
            );
            Ok::<_, anyhow::Error>(())
        })?;
        return Ok(());
    }

    if cli.daemon {
        run_daemon_host(config);
        return Ok(());
    }

    // Dedicated Send Files window (Explorer right-click / SendTo / tray).
    if let Some(files) = cli.send_ui {
        let Some(_send_guard) = single_instance::acquire_send() else {
            // Coalesce multi-select Explorer invocations into the single open Send Window.
            let _ = win32_window::focus_existing_window_by_title("发送文件 · 小米互联轻量版");
            let _ = ipc::ping_existing_send(&files);
            return Ok(());
        };
        let send_mode = if files.is_empty() {
            SendUiMode::InApp
        } else {
            SendUiMode::ContextMenu
        };
        return open_gui(
            config,
            Screen::SendFiles,
            None,
            None,
            files,
            send_mode,
            _send_guard,
        );
    }

    if cli.whats_new {
        return open_update_gui(
            config,
            ui::local_release_info(mi_core::APP_VERSION),
            false,
            true,
        );
    }
    if cli.update_ui {
        let Some(_update_guard) = single_instance::acquire_update() else {
            let _ = win32_window::focus_existing_window_by_title("发现新版本 · 小米互联轻量版");
            return Ok(());
        };
        let info = cli
            .update_payload
            .as_deref()
            .and_then(ui::load_update_payload)
            .or_else(|| {
                let rt = tokio::runtime::Runtime::new().ok()?;
                match rt.block_on(mi_core::updater::check_for_updates(
                    mi_core::APP_VERSION,
                    config.update_source,
                )) {
                    Ok(mi_core::updater::CheckOutcome::UpdateAvailable(found)) => Some(found),
                    _ => None,
                }
            });
        let Some(info) = info else {
            tracing::info!("no update payload or newer release available; exiting --update-ui");
            return Ok(());
        };
        return open_update_gui(config, info, false, false);
    }

    if let Some(step @ (7 | 8)) = cli.preview_step {
        let mut info = ui::local_release_info("2.7.0");
        if step == 7 {
            info.asset = Some(mi_core::updater::ReleaseAsset {
                name: mi_core::updater::expected_asset_name().into(),
                url: String::new(),
                size: std::env::current_exe()?.metadata()?.len(),
            });
        }
        return open_update_gui(config, info, true, step == 8);
    }

    // Normal launch / --settings: single settings window instance.
    if cli.preview_step.is_none() {
        // If an older version's daemon/tray is still running, shut it down and clean up its exe
        // before acquiring the settings lock so the newly launched binary fully takes over.
        let took_over = ipc::takeover_older_daemon_if_needed();
        // The old window releases its lock asynchronously after daemon disconnect.
        let mut settings_lock = single_instance::acquire_settings();
        if took_over {
            for _ in 0..40 {
                if settings_lock.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(75));
                settings_lock = single_instance::acquire_settings();
            }
        }
        let Some(_settings_guard) = settings_lock else {
            let _ = win32_window::focus_existing_window_by_title("小米互联轻量版");
            let _ = ipc::ping_existing_show();
            return Ok(());
        };
        if let Some(exe) = update_candidate {
            show_notes_after_update(exe);
        }
        let initial_subpage = if paths::is_storage_unavailable() {
            Some("local")
        } else {
            cli.subpage.as_deref()
        };
        let initial_screen = if cli.settings || config.setup_completed || initial_subpage.is_some()
        {
            Screen::Settings
        } else {
            Screen::Login
        };
        open_gui(
            config,
            initial_screen,
            initial_subpage,
            None,
            Vec::new(),
            SendUiMode::InApp,
            _settings_guard,
        )
    } else {
        let initial_screen = match cli.preview_step {
            Some(1) => Screen::Login,
            Some(2) | Some(4) | Some(7) => Screen::Settings,
            Some(3) => Screen::Launch,
            Some(5) | Some(6) | Some(8) => Screen::SendFiles,
            _ => Screen::Settings,
        };
        let dummy = single_instance::acquire_settings();
        let demo_files = match cli.preview_step {
            Some(5) => vec![PathBuf::from("报告文档.pdf"), PathBuf::from("照片合影.jpg")],
            Some(6) => vec![PathBuf::from("报告文档.pdf")],
            _ => Vec::new(),
        };
        let mode = if cli.preview_step == Some(6) {
            SendUiMode::ContextMenu
        } else {
            SendUiMode::InApp
        };
        open_gui(
            config,
            initial_screen,
            None,
            cli.preview_step,
            demo_files,
            mode,
            dummy,
        )
    }
}

fn open_gui(
    config: AppConfig,
    initial_screen: Screen,
    initial_subpage: Option<&str>,
    preview_step: Option<u8>,
    initial_send_files: Vec<PathBuf>,
    send_mode: SendUiMode,
    _guard: impl Send + 'static,
) -> Result<()> {
    let initial_subpage_owned = initial_subpage.map(str::to_owned);
    let title = if initial_screen == Screen::SendFiles {
        "发送文件 · 小米互联轻量版"
    } else {
        "小米互联轻量版"
    };
    let native_titlebar = ui::should_use_native_titlebar(&config);
    let [win_w, win_h] = ui::clamped_window_size(
        [
            ui::WIN_W,
            match initial_screen {
                Screen::SendFiles => send_mode.window_height(),
                other => other.window_height(),
            },
        ],
        native_titlebar,
    );
    let saved_pos = if initial_screen == Screen::SendFiles {
        config.send_window_pos
    } else {
        config.settings_window_pos
    };
    let valid_pos =
        saved_pos.and_then(|p| win32_window::clamp_pos_to_virtual_screen(p, win_w, win_h));
    let (rgba, iw, ih) = icon::build_brand_rgba(64);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([win_w, win_h])
        .with_resizable(false)
        .with_decorations(native_titlebar)
        .with_drag_and_drop(true)
        .with_icon(egui::IconData {
            rgba,
            width: iw,
            height: ih,
        })
        .with_title(title);
    if !native_titlebar {
        // Transparent borderless viewport avoids winit 0.30's Win10 WM_NCCALCSIZE
        // rendering/cursor offset on affected GPU drivers (#5).
        viewport = viewport.with_transparent(true);
    }
    if let Some([x, y]) = valid_pos {
        viewport = viewport.with_position([x, y]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            Ok(Box::new(MiApp::new(
                cc,
                config,
                initial_screen,
                initial_subpage_owned.as_deref(),
                preview_step,
                initial_send_files,
                send_mode,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;
    Ok(())
}

// Also recognize updates initiated by the 2.6 updater, which passes no flags.
fn update_confirmed(log: &str, pid: u32) -> bool {
    log.rsplit_once("Replaced ").is_some_and(|(_, attempt)| {
        attempt
            .rsplit_once("Started new version (PID ")
            .is_some_and(|(_, start)| {
                start.starts_with(&format!("{pid}); verifying it stays up."))
                    && start.contains(
                        "New version is running; syncing companion scripts and cleaning up.",
                    )
            })
    })
}

fn show_notes_after_update(exe: std::path::PathBuf) {
    let Ok(dir) = paths::try_logs_dir() else {
        return;
    };
    std::thread::spawn(move || {
        use std::io::{Read, Seek, SeekFrom};
        let path = dir.join("updater-apply.log");
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let Ok(mut file) = std::fs::File::open(&path) else {
                continue;
            };
            let Ok(len) = file.metadata().map(|m| m.len()) else {
                continue;
            };
            let mut tail = Vec::new();
            if file
                .seek(SeekFrom::Start(len.saturating_sub(16384)))
                .is_ok()
                && file.take(16384).read_to_end(&mut tail).is_ok()
                && update_confirmed(&String::from_utf8_lossy(&tail), std::process::id())
            {
                let _ = std::process::Command::new(exe).arg("--whats-new").spawn();
                break;
            }
        }
    });
}

#[test]
fn update_notes_require_success_for_current_launch() {
    let start =
        "Replaced app with the new version.\nStarted new version (PID 123); verifying it stays up.";
    let ok = format!("{start}\nNew version is running; syncing companion scripts and cleaning up.");
    assert!(update_confirmed(&ok, 123));
    assert!(!update_confirmed(&ok, 12));
    assert!(!update_confirmed(start, 123));
    assert!(!update_confirmed(&format!("{ok}\n{start}\nRollback"), 123));
}

fn open_update_gui(
    config: AppConfig,
    info: mi_core::updater::ReleaseInfo,
    preview_mode: bool,
    installed: bool,
) -> Result<()> {
    let title = if installed {
        "更新日志 · 小米互联轻量版"
    } else {
        "发现新版本 · 小米互联轻量版"
    };
    let (rgba, iw, ih) = icon::build_brand_rgba(64);
    let native_titlebar = ui::should_use_native_titlebar(&config);
    let [win_w, win_h] =
        ui::clamped_window_size([ui::UPDATE_WIN_W, ui::UPDATE_WIN_H], native_titlebar);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([win_w, win_h])
        .with_resizable(false)
        .with_decorations(native_titlebar)
        .with_icon(egui::IconData {
            rgba,
            width: iw,
            height: ih,
        })
        .with_title(title);
    if preview_mode {
        viewport = viewport.with_position(egui::pos2(if installed { 560.0 } else { 80.0 }, 80.0));
    }
    if !native_titlebar {
        viewport = viewport.with_transparent(true);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            Ok(Box::new(ui::UpdateWindowApp::new(
                cc,
                config,
                info,
                preview_mode,
                installed,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe update window error: {e}"))?;
    Ok(())
}

/// True lightweight background host (~22 MB RAM):
/// single-instance mutex + multi-device Tokio daemon + IPC server + Win32 tray + crisp rounded popups.
fn run_daemon_host(config: AppConfig) {
    let _ = ipc::takeover_older_daemon_if_needed();
    let Some(_daemon_guard) = single_instance::acquire_daemon() else {
        tracing::info!("daemon already running; exiting duplicate instance");
        return;
    };
    // Only the winning primary daemon instance updates shell menu entries (M-24);
    // `reconcile_autostart` already runs inside `spawn_daemon_with_sink`.
    shell_menu::ensure_registered(config.show_shell_menu);

    let popup_tx = popup_win32::spawn_popup_thread();
    let tracker = Arc::new(std::sync::Mutex::new(
        tray_state::TrayStateTracker::from_config(&config),
    ));
    let initial_tray_snap = tracker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .build_snapshot();
    let (tray_state_tx, tray_state_rx) = std::sync::mpsc::channel::<tray_state::TrayMenuSnapshot>();
    let (ipc_bcast_tx, _) = tokio::sync::broadcast::channel::<DaemonEvent>(128);
    let snapshot = Arc::new(std::sync::Mutex::new(ipc::DaemonSnapshot::default()));
    let shutdown_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let bcast_ev = ipc_bcast_tx.clone();
    let snap_ev = snapshot.clone();
    let popup_ev = popup_tx.clone();
    let popup_confirm = popup_tx.clone();
    let tray_state_ev = tray_state_tx.clone();
    let tracker_ev = tracker.clone();

    let confirm_fn = popup_win32::make_confirm_offer_fn(popup_confirm);

    // `run_startup_cleanup = true` is safe only because `acquire_daemon()` succeeded above.
    let handle = daemon::spawn_daemon_with_sink(
        config.clone(),
        true,
        move |ev: &DaemonEvent| {
            {
                let mut g = snap_ev.lock().unwrap_or_else(|e| e.into_inner());
                g.apply(ev);
            }
            let _ = bcast_ev.send(ev.clone());
            let mut push_tray = false;
            {
                let mut tr = tracker_ev.lock().unwrap_or_else(|e| e.into_inner());
                match ev {
                    DaemonEvent::AccountUpdated(record) => {
                        tr.set_profile(record.as_ref().map(|r| r.profile).unwrap_or_default());
                        push_tray = true;
                    }
                    DaemonEvent::DevicesUpdated(list) => {
                        tr.set_devices(list.clone());
                        push_tray = true;
                    }
                    DaemonEvent::ConnectedPeersUpdated(peers) => {
                        tr.set_connected_peers(peers.clone());
                        push_tray = true;
                    }
                    DaemonEvent::ConnectingPeersUpdated(peers) => {
                        tr.set_connecting_peers(peers.clone());
                        push_tray = true;
                    }
                    DaemonEvent::MirrorStateChanged {
                        active,
                        device_name,
                        peer_key,
                        device_instance,
                        connecting,
                    } => {
                        let stable_mirror_key = device_instance
                            .as_ref()
                            .filter(|s| !s.trim().is_empty())
                            .cloned()
                            .or_else(|| peer_key.map(|(ip, port)| format!("{ip}:{port}")));
                        tr.set_mirror_state(
                            *active,
                            *connecting,
                            stable_mirror_key,
                            device_name.clone(),
                        );
                        push_tray = true;
                    }
                    DaemonEvent::PhoneExtensionStateChanged {
                        id,
                        active,
                        device_name,
                    } => {
                        tr.set_extension_state(id.clone(), *active, device_name.clone());
                        push_tray = true;
                    }
                    DaemonEvent::ConfigUpdated(cfg) => {
                        tr.apply_config(cfg);
                        push_tray = true;
                    }
                    _ => {}
                }
                if push_tray {
                    let _ = tray_state_ev.send(tr.build_snapshot());
                }
            }
            if push_tray {
                tray::wake_daemon_tray_loop();
            }
            match ev {
                DaemonEvent::TransferUpdated(snap) => {
                    if snap.as_ref().is_none_or(|s| s.show_popup) {
                        let _ = popup_ev.send(popup_win32::PopupUpdate::Transfer(snap.clone()));
                    }
                }
                DaemonEvent::ClipboardToast {
                    direction,
                    preview,
                    kind,
                    meta,
                    thumb_path,
                } => {
                    let _ = popup_ev.send(popup_win32::PopupUpdate::Clipboard(
                        popup_win32::ClipboardToastPayload {
                            direction: direction.clone(),
                            preview: preview.clone(),
                            kind: kind.clone(),
                            meta: meta.clone(),
                            thumb_path: thumb_path.clone(),
                        },
                    ));
                }
                _ => {}
            }
        },
        None,
        Some(confirm_fn),
    );

    // Intercept UpdateConfig / ReloadModules (for live tray updates) and Shutdown.
    let (proxy_cmd_tx, mut proxy_cmd_rx) = tokio::sync::mpsc::channel::<DaemonCommand>(64);
    let inner_tx = handle.tx.clone();
    let ipc_server_tx = proxy_cmd_tx.clone();
    let ipc_bcast_srv = ipc_bcast_tx.clone();
    let snap_srv = snapshot.clone();
    let shutdown_flag_ipc = shutdown_flag.clone();
    let tracker_cmd = tracker.clone();
    let tray_state_cmd = tray_state_tx.clone();

    let ipc_host = std::thread::Builder::new()
        .name("daemon-ipc-host".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("ipc runtime");
            rt.block_on(async move {
                let (ipc_stop_tx, ipc_stop_rx) = tokio::sync::watch::channel(false);
                let fwd = tokio::spawn(async move {
                    while let Some(cmd) = proxy_cmd_rx.recv().await {
                        let is_shutdown = matches!(cmd, DaemonCommand::Shutdown);
                        match cmd {
                            DaemonCommand::UpdateConfig(ref c) => {
                                let snap = {
                                    let mut tr =
                                        tracker_cmd.lock().unwrap_or_else(|e| e.into_inner());
                                    tr.apply_config(c);
                                    tr.refresh_modules();
                                    tr.build_snapshot()
                                };
                                let _ = tray_state_cmd.send(snap);
                                tray::wake_daemon_tray_loop();
                            }
                            DaemonCommand::ReloadModules => {
                                let snap = {
                                    let mut tr =
                                        tracker_cmd.lock().unwrap_or_else(|e| e.into_inner());
                                    tr.refresh_modules();
                                    tr.build_snapshot()
                                };
                                let _ = tray_state_cmd.send(snap);
                                tray::wake_daemon_tray_loop();
                            }
                            _ => {}
                        }
                        let _ = inner_tx.send(cmd).await;
                        if is_shutdown {
                            shutdown_flag_ipc.store(true, std::sync::atomic::Ordering::Release);
                            let _ = ipc_stop_tx.send(true);
                            tray::wake_daemon_tray_loop();
                            break;
                        }
                    }
                });
                mi_core::warn_on_err!(
                    ipc::run_server(
                        ipc_server_tx,
                        ipc_bcast_srv,
                        snap_srv,
                        ipc_stop_rx,
                        |sub| {
                            ipc::spawn_settings_window_subpage(sub);
                        },
                        |files| {
                            ipc::focus_or_spawn_send_window(files);
                        },
                    )
                    .await,
                    "daemon IPC server stopped with error"
                );
                fwd.abort();
                if let Err(err) = fwd.await
                    && !err.is_cancelled()
                {
                    tracing::error!("IPC config forwarder exited abnormally: {err}");
                }
            });
        })
        .expect("spawn ipc host");

    let _ = proxy_cmd_tx.blocking_send(DaemonCommand::StartService);

    let action_tx = proxy_cmd_tx.clone();
    let shutdown_flag_tray = shutdown_flag.clone();
    tray::run_daemon_tray_loop(
        initial_tray_snap,
        tray_state_rx,
        shutdown_flag_tray,
        move |action: tray::TrayAction| match action {
            tray::TrayAction::ShowSend => ipc::focus_or_spawn_send_window(&[]),
            tray::TrayAction::ShowHub => ipc::spawn_settings_window(),
            tray::TrayAction::ShowHubSubPage(page) => {
                let sub = match page {
                    tray::TrayHubPage::Mirror => Some("mirror"),
                    tray::TrayHubPage::Modules => Some("modules"),
                    tray::TrayHubPage::TrayMenu => Some("tray_menu"),
                };
                ipc::spawn_settings_window_subpage(sub);
            }
            tray::TrayAction::SelectMirrorDevice(ep) => {
                let _ = action_tx.try_send(DaemonCommand::StartMirror(ep));
            }
            tray::TrayAction::StopMirror => {
                let _ = action_tx.try_send(DaemonCommand::StopMirror);
            }
            tray::TrayAction::RefreshDevices => {
                let _ = action_tx.try_send(DaemonCommand::RefreshDevices);
            }
            tray::TrayAction::ToggleQuickAction(act) => {
                let _ = action_tx.try_send(DaemonCommand::ToggleQuickSetting(act));
            }
            tray::TrayAction::TriggerExtension { id, device } => {
                if id == "mi-ble" {
                    let _ = action_tx.try_send(DaemonCommand::StartBle);
                } else {
                    let _ = action_tx.try_send(DaemonCommand::PhoneExtension { id, device });
                }
            }
            tray::TrayAction::SystemPowerEvent { resumed } => {
                let _ = action_tx.try_send(DaemonCommand::SystemPowerEvent { resumed });
            }
            tray::TrayAction::Quit => {
                let _ = action_tx.blocking_send(DaemonCommand::Shutdown);
            }
        },
    );

    // Ensure shutdown is signaled if tray loop exited directly, then clean up IPC and popup threads.
    shutdown_flag.store(true, std::sync::atomic::Ordering::Release);
    let _ = proxy_cmd_tx.try_send(DaemonCommand::Shutdown);
    ipc::remove_endpoint();
    drop(popup_tx);
    let _ = ipc_host.join();
    ipc::remove_endpoint();
    let wait_deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < wait_deadline {
        match handle.rx.recv_timeout(Duration::from_millis(80)) {
            Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(handle.rx);
}
