#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod autostart;
mod daemon;
mod diagnostics;
mod icon;
mod ipc;
mod popup_win32;
mod single_instance;
mod tray;
mod ui;
mod win32_window;

use anyhow::Result;
use clap::Parser;
use daemon::{DaemonCommand, DaemonEvent};
use mi_core::{AccountStore, AppConfig, discovery, paths};
use std::{path::PathBuf, sync::Arc, time::Duration};
use ui::{MiApp, Screen};

#[derive(Parser, Debug)]
#[command(name = "mi-hyperconnect", version, about = "Mi HyperConnect Lite (Rust Edition)")]
struct Cli {
    /// Run lightweight background host (daemon + tray + native popups, ~16 MB RAM).
    #[arg(long)]
    daemon: bool,

    /// Open Settings / Feature Hub GUI attached to the running background daemon.
    #[arg(long)]
    settings: bool,

    /// Print status, active account, and discovered LAN Xiaomi devices.
    #[arg(long)]
    status: bool,

    /// Send one or more files directly to the first discovered Xiaomi device.
    #[arg(long, num_args = 1..)]
    send: Vec<PathBuf>,

    /// Open directly on step 1, 2, or 3 with synthetic demo preview data.
    #[arg(long)]
    preview_step: Option<u8>,
}

fn main() -> Result<()> {
    win32_window::enable_dpi_awareness();
    let cli = Cli::parse();
    // Attach parent console ONLY for CLI commands in Windows Release builds (fixes AUDIT 3.3).
    if cli.status || !cli.send.is_empty() {
        win32_window::attach_parent_console();
    }
    mi_core::common::logging::init_logging("info");
    let config = AppConfig::load();

    if cli.status {
        let rt = tokio::runtime::Runtime::new()?;
        rt.block_on(async move {
            let store = AccountStore::default_store();
            let active = store.active_record().ok().flatten();
            println!("Config file : {}", paths::config_file().display());
            println!("Receive dir : {}", config.receive_dir.display());
            println!("Clipboard   : {}", config.clipboard_sync_enabled);
            println!("Clip Popup  : {}", config.show_clipboard_popup);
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
        let files = cli.send;
        rt.block_on(async move {
            let store = AccountStore::default_store();
            let Some((_, account)) = store.load_active().await? else {
                anyhow::bail!("请先登录小米账号（运行 GUI 完成扫码登录）");
            };
            let found = discovery::discover_all(Duration::from_secs(4)).await?;
            let Some(ep) = found.into_iter().next() else {
                anyhow::bail!("未在局域网发现小米设备");
            };
            let sess = mi_core::Session::connect(
                &account,
                &ep,
                mi_core::ConnectOptions {
                    device_name: config.device_name,
                    ..Default::default()
                },
            )
            .await?;
            let mishare = mi_core::mishare::MiShare::new(sess.clone(), "MiHyperConnect");
            let task = mishare.send_files(files);
            let summary = task.wait().await?;
            let _ = sess.close().await;
            println!("Sent {} files ({} bytes)", summary.files.len(), summary.bytes);
            Ok::<_, anyhow::Error>(())
        })?;
        return Ok(());
    }

    if cli.daemon {
        run_daemon_host(config);
        return Ok(());
    }

    // Normal launch / --settings: single settings window instance.
    if cli.preview_step.is_none() {
        let Some(_settings_guard) = single_instance::acquire_settings() else {
            let _ = win32_window::focus_existing_window_by_title("小米互联轻量版");
            let _ = ipc::ping_existing_show();
            return Ok(());
        };
        let initial_screen = if cli.settings || config.setup_completed {
            Screen::Settings
        } else {
            Screen::Login
        };
        open_gui(config, initial_screen, None, _settings_guard)
    } else {
        let initial_screen = match cli.preview_step {
            Some(1) => Screen::Login,
            Some(2) | Some(4) => Screen::Settings,
            Some(3) => Screen::Launch,
            _ => Screen::Settings,
        };
        let dummy = single_instance::acquire_settings();
        open_gui(config, initial_screen, cli.preview_step, dummy)
    }
}

fn open_gui(
    config: AppConfig,
    initial_screen: Screen,
    preview_step: Option<u8>,
    _guard: impl Send + 'static,
) -> Result<()> {
    let (rgba, iw, ih) = icon::build_brand_rgba(64);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([ui::WIN_W, initial_screen.window_height()])
            .with_resizable(false)
            .with_decorations(false)
            .with_icon(egui::IconData {
                rgba,
                width: iw,
                height: ih,
            })
            .with_title("小米互联轻量版"),
        ..Default::default()
    };

    eframe::run_native(
        "小米互联轻量版",
        options,
        Box::new(move |cc| Ok(Box::new(MiApp::new(cc, config, initial_screen, preview_step)))),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;
    Ok(())
}

/// True lightweight background host (~15-18 MB RAM forever):
/// single-instance mutex + Tokio daemon + IPC server + Win32 tray (double-click!) + rounded popups.
fn run_daemon_host(config: AppConfig) {
    let Some(_daemon_guard) = single_instance::acquire_daemon() else {
        // Another daemon already owns the mutex; exit cleanly (fixes AUDIT 3.1).
        tracing::info!("daemon already running; exiting duplicate instance");
        return;
    };

    let initial_show_tray = config.show_tray_icon;
    let popup_tx = popup_win32::spawn_popup_thread();
    let (tray_vis_tx, tray_vis_rx) = std::sync::mpsc::channel::<bool>();
    let (ipc_bcast_tx, _) = tokio::sync::broadcast::channel::<DaemonEvent>(128);
    let snapshot = Arc::new(std::sync::Mutex::new(ipc::DaemonSnapshot::default()));

    let bcast_ev = ipc_bcast_tx.clone();
    let snap_ev = snapshot.clone();
    let popup_ev = popup_tx.clone();
    let tray_vis_ev = tray_vis_tx.clone();

    let handle = daemon::spawn_daemon_with_sink(
        config.clone(),
        move |ev: &DaemonEvent| {
            {
                let mut g = snap_ev.lock().unwrap_or_else(|e| e.into_inner());
                g.apply(ev);
            }
            let _ = bcast_ev.send(ev.clone());
            match ev {
                DaemonEvent::TransferUpdated(snap) => {
                    let _ = popup_ev.send(popup_win32::PopupUpdate::Transfer(snap.clone()));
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
    );

    // Intercept UpdateConfig dynamically to toggle tray visibility when changed via IPC.
    let (proxy_cmd_tx, mut proxy_cmd_rx) = tokio::sync::mpsc::channel::<DaemonCommand>(64);
    let inner_tx = handle.tx.clone();
    let ipc_server_tx = proxy_cmd_tx.clone();
    let ipc_bcast_srv = ipc_bcast_tx.clone();
    let snap_srv = snapshot.clone();

    std::thread::Builder::new()
        .name("daemon-ipc-host".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("ipc runtime");
            rt.block_on(async move {
                let fwd = tokio::spawn(async move {
                    while let Some(cmd) = proxy_cmd_rx.recv().await {
                        if let DaemonCommand::UpdateConfig(ref c) = cmd {
                            let _ = tray_vis_ev.send(c.show_tray_icon);
                        }
                        let _ = inner_tx.send(cmd).await;
                    }
                });
                let _ = ipc::run_server(ipc_server_tx, ipc_bcast_srv, snap_srv, || {
                    ipc::spawn_settings_window();
                })
                .await;
                fwd.abort();
            });
        })
        .expect("spawn ipc host");

    let _ = proxy_cmd_tx.blocking_send(DaemonCommand::StartService);

    let shutdown_tx = proxy_cmd_tx.clone();
    tray::run_daemon_tray_loop(
        initial_show_tray,
        tray_vis_rx,
        || {
            ipc::spawn_settings_window();
        },
        move || {
            let _ = shutdown_tx.blocking_send(DaemonCommand::Shutdown);
        },
    );

    ipc::remove_endpoint();
    drop(handle.rx);
}
