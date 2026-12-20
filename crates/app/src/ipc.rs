//! Authenticated local loopback IPC between the lightweight `--daemon` host
//! (tray + Tokio core + native popups) and the on-demand `--settings` GUI process.
use crate::daemon::{DaemonCommand, DaemonEvent, DaemonHandle};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader},
    net::TcpListener,
    sync::{broadcast, mpsc as tmpsc},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IpcEndpoint {
    pub port: u16,
    pub token: String,
}

#[derive(Serialize, Deserialize)]
struct AuthHello {
    auth: String,
    #[serde(default)]
    show_only: bool,
}

pub fn ipc_file() -> PathBuf {
    mi_core::paths::data_dir().join("daemon.ipc")
}

pub fn load_endpoint() -> Option<IpcEndpoint> {
    let bytes = std::fs::read(ipc_file()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_endpoint(ep: &IpcEndpoint) -> Result<()> {
    let json = serde_json::to_vec(ep)?;
    mi_core::common::write_private_file_sync(&ipc_file(), &json)
}

pub fn remove_endpoint() {
    let _ = std::fs::remove_file(ipc_file());
}

/// Shared state kept by the daemon so newly opened `--settings` windows receive
/// immediate account/devices/log context without waiting for the next event.
#[derive(Default)]
pub struct DaemonSnapshot {
    pub account: Option<mi_core::AccountRecord>,
    pub devices: Vec<mi_core::discovery::DeviceEndpoint>,
    pub session_state: String,
    pub logs: std::collections::VecDeque<String>,
}

impl DaemonSnapshot {
    pub fn apply(&mut self, ev: &DaemonEvent) {
        match ev {
            DaemonEvent::AccountUpdated(a) => self.account = a.clone(),
            DaemonEvent::DevicesUpdated(d) => self.devices = d.clone(),
            DaemonEvent::SessionState(s) => self.session_state = s.clone(),
            DaemonEvent::Log(l) => {
                self.logs.push_back(l.clone());
                while self.logs.len() > 120 {
                    self.logs.pop_front();
                }
            }
            _ => {}
        }
    }

    fn events(&self) -> Vec<DaemonEvent> {
        let mut out = vec![
            DaemonEvent::AccountUpdated(self.account.clone()),
            DaemonEvent::DevicesUpdated(self.devices.clone()),
        ];
        if !self.session_state.is_empty() {
            out.push(DaemonEvent::SessionState(self.session_state.clone()));
        }
        for l in &self.logs {
            out.push(DaemonEvent::Log(l.clone()));
        }
        out
    }
}

pub async fn run_server(
    cmd_tx: tmpsc::Sender<DaemonCommand>,
    bcast_tx: broadcast::Sender<DaemonEvent>,
    snapshot: std::sync::Arc<std::sync::Mutex<DaemonSnapshot>>,
    on_show_settings: impl Fn() + Send + Sync + 'static,
) -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let token = uuid::Uuid::new_v4().simple().to_string();
    save_endpoint(&IpcEndpoint {
        port,
        token: token.clone(),
    })?;
    let on_show = std::sync::Arc::new(on_show_settings);
    tracing::info!("daemon IPC listening on 127.0.0.1:{port}");

    loop {
        let (stream, _) = match listener.accept().await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("IPC accept error: {e}");
                continue;
            }
        };
        let token = token.clone();
        let cmd_tx = cmd_tx.clone();
        let mut rx = bcast_tx.subscribe();
        let snapshot = snapshot.clone();
        let on_show = on_show.clone();
        tokio::spawn(async move {
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = TokioBufReader::new(read_half);
            let mut line = String::new();
            let hello = match tokio::time::timeout(
                Duration::from_secs(3),
                reader.read_line(&mut line),
            )
            .await
            {
                Ok(Ok(n)) if n > 0 => match serde_json::from_str::<AuthHello>(line.trim()) {
                    Ok(h) => h,
                    Err(_) => return,
                },
                _ => return,
            };
            if hello.auth != token {
                tracing::warn!("IPC rejected unauthorized client");
                return;
            }
            if hello.show_only {
                on_show();
                return;
            }
            let init_events = {
                let g = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                g.events()
            };
            for ev in init_events {
                if let Ok(json) = serde_json::to_string(&ev) {
                    if write_half.write_all(json.as_bytes()).await.is_err()
                        || write_half.write_all(b"\n").await.is_err()
                    {
                        return;
                    }
                }
            }
            let writer_task = tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            if let Ok(json) = serde_json::to_string(&ev) {
                                if write_half.write_all(json.as_bytes()).await.is_err()
                                    || write_half.write_all(b"\n").await.is_err()
                                {
                                    break;
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            let mut cmd_line = String::new();
            loop {
                cmd_line.clear();
                match reader.read_line(&mut cmd_line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Ok(cmd) = serde_json::from_str::<DaemonCommand>(cmd_line.trim()) {
                            let is_shutdown = matches!(cmd, DaemonCommand::Shutdown);
                            let _ = cmd_tx.send(cmd).await;
                            if is_shutdown {
                                break;
                            }
                        }
                    }
                }
            }
            writer_task.abort();
        });
    }
}

/// Ask an already-running daemon to open/focus the settings window.
pub fn ping_existing_show() -> bool {
    let Some(ep) = load_endpoint() else {
        return false;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, ep.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(350)) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(350)));
    let hello = AuthHello {
        auth: ep.token,
        show_only: true,
    };
    if let Ok(json) = serde_json::to_string(&hello) {
        let _ = writeln!(stream, "{json}");
        let _ = stream.flush();
        return true;
    }
    false
}

/// Connect the GUI client to a running daemon, returning a drop-in `DaemonHandle`.
pub fn connect_client(repaint: egui::Context) -> Result<DaemonHandle> {
    let ep = load_endpoint().context("missing daemon.ipc endpoint")?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, ep.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(600))
        .context("failed to connect to daemon IPC")?;
    let _ = stream.set_nodelay(true);
    let hello = AuthHello {
        auth: ep.token,
        show_only: false,
    };
    writeln!(stream, "{}", serde_json::to_string(&hello)?)?;
    stream.flush()?;

    let read_stream = stream.try_clone()?;
    let (cmd_tx, mut cmd_rx) = tmpsc::channel::<DaemonCommand>(64);
    let (evt_tx, evt_rx) = mpsc::channel::<DaemonEvent>();

    std::thread::Builder::new()
        .name("ipc-writer".into())
        .spawn(move || {
            let mut s = stream;
            while let Some(cmd) = cmd_rx.blocking_recv() {
                if let Ok(json) = serde_json::to_string(&cmd) {
                    if writeln!(s, "{json}").is_err() || s.flush().is_err() {
                        break;
                    }
                }
            }
        })?;

    std::thread::Builder::new()
        .name("ipc-reader".into())
        .spawn(move || {
            let reader = BufReader::new(read_stream);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if let Ok(ev) = serde_json::from_str::<DaemonEvent>(&line) {
                    if evt_tx.send(ev).is_err() {
                        break;
                    }
                    repaint.request_repaint();
                }
            }
        })?;

    Ok(DaemonHandle {
        tx: cmd_tx,
        rx: evt_rx,
        is_remote_ipc: true,
    })
}

pub fn spawn_daemon_detached() -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--daemon");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        cmd.creation_flags(0x0000_0008 | 0x0800_0000 | 0x0000_0200);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().context("spawn background daemon")?;
    Ok(())
}

pub fn spawn_settings_window() {
    if crate::win32_window::focus_existing_window_by_title("小米互联轻量版") {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--settings");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0200);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = cmd.spawn();
}

pub fn ensure_daemon_and_connect(repaint: egui::Context) -> Result<DaemonHandle> {
    if let Ok(h) = connect_client(repaint.clone()) {
        return Ok(h);
    }
    spawn_daemon_detached()?;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(80));
        if let Ok(h) = connect_client(repaint.clone()) {
            return Ok(h);
        }
    }
    anyhow::bail!("无法连接到后台轻量服务")
}
