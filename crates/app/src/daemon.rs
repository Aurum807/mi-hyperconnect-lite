//! Background Tokio runtime orchestrating persistent mDNS watching, QR login, Lyra session,
//! MiShare bidirectional transfer, and cross-device clipboard sync with zero idle churn.
use mi_core::{
    Account, AccountRecord, AccountStore, AppConfig, ConnectOptions, DeviceProfile, QrLogin,
    ServiceRegion, Session,
    clipboard::{Clipboard, ClipboardContent, ClipboardFile},
    discovery::{self, DeviceEndpoint, MdnsEvent, MdnsWatcher},
    identity::qr::fetch_user_profile,
    mishare::{MiShare, TransferEvent},
    paths,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc as tmpsc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DaemonCommand {
    StartQrLogin,
    CancelQrLogin,
    Logout,
    RefreshDevices,
    ConnectDevice(DeviceEndpoint),
    SendFiles(DeviceEndpoint, Vec<PathBuf>),
    UpdateConfig(AppConfig),
    StartService,
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferSnapshot {
    pub direction: String,
    pub filename: String,
    pub transferred: u64,
    pub total: u64,
    pub status: String,
    pub done: bool,
    pub failed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DaemonEvent {
    AccountUpdated(Option<AccountRecord>),
    QrReady { png_bytes: Vec<u8> },
    QrStatus(String),
    DevicesUpdated(Vec<DeviceEndpoint>),
    SessionState(String),
    TransferUpdated(Option<TransferSnapshot>),
    ClipboardToast {
        direction: String,
        preview: String,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        meta: String,
        #[serde(default)]
        thumb_path: Option<String>,
    },
    Log(String),
}

pub struct DaemonHandle {
    pub tx: tmpsc::Sender<DaemonCommand>,
    pub rx: mpsc::Receiver<DaemonEvent>,
    pub is_remote_ipc: bool,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[inline]
fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn spawn_daemon_with_sink<F>(
    initial_config: AppConfig,
    on_event: F,
    repaint: Option<(egui::Context, Arc<AtomicBool>)>,
) -> DaemonHandle
where
    F: Fn(&DaemonEvent) + Send + Sync + Clone + 'static,
{
    let (cmd_tx, mut cmd_rx) = tmpsc::channel::<DaemonCommand>(64);
    let (evt_tx, evt_rx) = mpsc::channel::<DaemonEvent>();

    std::thread::Builder::new()
        .name("mi-hyperconnect-runtime".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");

            let emit = move |ev: DaemonEvent| {
                match &ev {
                    DaemonEvent::Log(s) => tracing::info!(target: "ui", "{s}"),
                    DaemonEvent::SessionState(s) => tracing::info!(target: "ui", "session_state={s}"),
                    DaemonEvent::QrStatus(s) => tracing::info!(target: "ui", "qr_status={s}"),
                    _ => {}
                }
                on_event(&ev);
                let _ = evt_tx.send(ev);
                if let Some((ctx, visible)) = &repaint
                    && visible.load(Ordering::Acquire)
                {
                    ctx.request_repaint();
                }
            };

            rt.block_on(async move {
                // Prune stale clipboard cache images at startup.
                prune_clipboard_cache(&paths::data_dir().join("clipboard-cache"));

                let cfg = Arc::new(Mutex::new(initial_config));
                let store = AccountStore::default_store();
                let mut active_account: Option<(AccountRecord, Account)> = None;
                let mut active_session: Option<(DeviceEndpoint, Session)> = None;
                let mut clipboard_task: Option<tokio::task::JoinHandle<()>> = None;
                let mut receive_task: Option<tokio::task::JoinHandle<()>> = None;
                let mut qr_abort: Option<tokio::task::JoinHandle<()>> = None;
                let mut service_running = false;
                let mut devices_by_instance: BTreeMap<String, DeviceEndpoint> = BTreeMap::new();
                let mut connect_backoff: BTreeMap<(Ipv4Addr, u16), (u32, Instant)> = BTreeMap::new();

                // Persistent single-daemon mDNS watcher (zero periodic daemon create/destroy churn).
                let (mut mdns_watcher, mut mdns_rx) = MdnsWatcher::start();
                let mut net_check_tick = tokio::time::interval(Duration::from_secs(3));
                net_check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut reconnect_tick = tokio::time::interval(Duration::from_secs(2));
                reconnect_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut active_events: Option<
                    tokio::sync::broadcast::Receiver<mi_core::session::SessionEvent>,
                > = None;

                // Load saved account if present
                match store.load_active().await {
                    Ok(Some((rec, acc))) => {
                        emit(DaemonEvent::Log(format!(
                            "已加载本机账号：{} ({})",
                            rec.display_name(),
                            rec.profile.label()
                        )));
                        emit(DaemonEvent::AccountUpdated(Some(rec.clone())));
                        let uid = rec.user_id.clone();
                        let rid = rec.id.clone();
                        let store_bg = store.clone();
                        let emit_bg = emit.clone();
                        tokio::spawn(async move {
                            if let Ok(profile) =
                                fetch_user_profile(&uid, &paths::icons_cache_dir()).await
                            {
                                let _ = store_bg.update_profile(
                                    &rid,
                                    profile.nickname.clone(),
                                    profile.avatar_path.clone(),
                                );
                                if let Ok(Some(updated)) = store_bg.get(&rid) {
                                    emit_bg(DaemonEvent::AccountUpdated(Some(updated)));
                                }
                            }
                        });
                        active_account = Some((rec, acc));
                    }
                    Ok(None) => emit(DaemonEvent::AccountUpdated(None)),
                    Err(e) => {
                        emit(DaemonEvent::Log(format!("读取本机账号失败：{e:#}")));
                        emit(DaemonEvent::AccountUpdated(None));
                    }
                }

                let (login_done_tx, mut login_done_rx) =
                    tmpsc::channel::<(AccountRecord, Account)>(4);

                let broadcast_devices = |map: &BTreeMap<String, DeviceEndpoint>, emit_fn: &dyn Fn(DaemonEvent)| {
                    // Deduplicate by (ip, port) when multiple NICs observe the same device.
                    let mut dedup: BTreeMap<(Ipv4Addr, u16), DeviceEndpoint> = BTreeMap::new();
                    for ep in map.values() {
                        dedup.entry((ep.ip, ep.port)).or_insert_with(|| ep.clone());
                    }
                    emit_fn(DaemonEvent::DevicesUpdated(dedup.into_values().collect()));
                };

                loop {
                    // Check if existing session disconnected
                    if let Some(rx) = &mut active_events {
                        let mut disconnected = None;
                        while let Ok(ev) = rx.try_recv() {
                            if let mi_core::session::SessionEvent::Disconnected(reason) = ev {
                                disconnected = Some(reason);
                            }
                        }
                        if disconnected.is_none()
                            && active_session
                                .as_ref()
                                .is_some_and(|(_, s)| s.is_closed())
                        {
                            disconnected = Some("session closed".into());
                        }
                        if let Some(reason) = disconnected {
                            tracing::warn!("active session disconnected: {reason}");
                            emit(DaemonEvent::Log(format!("设备连接已断开：{reason}")));
                            emit(DaemonEvent::SessionState("设备已断开，正在快速重连…".into()));
                            if let Some(t) = receive_task.take() {
                                t.abort();
                            }
                            if let Some(t) = clipboard_task.take() {
                                t.abort();
                            }
                            active_session = None;
                            active_events = None;
                            // Immediately trigger fresh browse query so returning devices connect fast.
                            mdns_watcher.refresh();
                        }
                    }

                    tokio::select! {
                        Some((rec, acc)) = login_done_rx.recv() => {
                            emit(DaemonEvent::AccountUpdated(Some(rec.clone())));
                            emit(DaemonEvent::QrStatus("登录成功，设备证书已签发。".into()));
                            emit(DaemonEvent::Log(format!("账号已登录：{} ({})", rec.display_name(), acc.short_id())));
                            active_account = Some((rec, acc));
                            connect_backoff.clear();
                            mdns_watcher.refresh();
                        }
                        Some(mdns_ev) = mdns_rx.recv() => {
                            match mdns_ev {
                                MdnsEvent::Upsert(ep) => {
                                    let is_new = !devices_by_instance.contains_key(&ep.instance);
                                    let key = (ep.ip, ep.port);
                                    if is_new {
                                        tracing::info!("mDNS instant device discovered: {} ({}:{}) via {}", ep.name, ep.ip, ep.port, ep.local_ip);
                                        emit(DaemonEvent::Log(format!("发现设备：{} ({})", ep.name, ep.ip)));
                                        connect_backoff.remove(&key);
                                    }
                                    devices_by_instance.insert(ep.instance.clone(), ep.clone());
                                    broadcast_devices(&devices_by_instance, &emit);
                                    if service_running
                                        && active_session.is_none()
                                        && let Some((_, acc)) = active_account.clone()
                                    {
                                        try_auto_connect(
                                            &acc,
                                            &ep,
                                            &cfg,
                                            &emit,
                                            &mut active_session,
                                            &mut active_events,
                                            &mut receive_task,
                                            &mut clipboard_task,
                                            &mut connect_backoff,
                                        )
                                        .await;
                                    }
                                }
                                MdnsEvent::Removed { instance } => {
                                    if let Some(removed) = devices_by_instance.remove(&instance) {
                                        let is_connected = active_session
                                            .as_ref()
                                            .is_some_and(|(cur, s)| !s.is_closed() && cur.ip == removed.ip);
                                        if is_connected {
                                            tracing::debug!(
                                                "ignoring transient mDNS goodbye for active peer {} ({})",
                                                removed.name,
                                                removed.ip
                                            );
                                            devices_by_instance.insert(instance, removed);
                                        } else {
                                            tracing::info!("mDNS device removed: {} ({})", removed.name, removed.ip);
                                            emit(DaemonEvent::Log(format!("设备已离开局域网：{}", removed.name)));
                                            connect_backoff.remove(&(removed.ip, removed.port));
                                            broadcast_devices(&devices_by_instance, &emit);
                                        }
                                    }
                                }
                                MdnsEvent::NetworkChanged(new_ips) => {
                                    emit(DaemonEvent::Log(format!("检测到网络变更：{new_ips:?}，已立即重置发现通道")));
                                    devices_by_instance.clear();
                                    connect_backoff.clear();
                                    broadcast_devices(&devices_by_instance, &emit);
                                    if let Some((ep, sess)) = active_session.take() {
                                        if !new_ips.contains(&ep.local_ip) {
                                            if let Some(t) = receive_task.take() { t.abort(); }
                                            if let Some(t) = clipboard_task.take() { t.abort(); }
                                            active_events = None;
                                            let _ = sess.close().await;
                                            emit(DaemonEvent::SessionState("网络已切换，正在重新搜索设备…".into()));
                                        } else {
                                            active_session = Some((ep, sess));
                                        }
                                    }
                                }
                            }
                        }
                        _ = net_check_tick.tick() => {
                            // Lightweight IP list comparison (zero sockets created unless interfaces actually changed).
                            let changed = mdns_watcher.sync_interfaces(false);
                            if !changed && service_running && active_session.is_none() && devices_by_instance.is_empty() {
                                // Gentle PTR refresh every ~12s only when idle with zero devices seen.
                                static EMPTY_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                                let n = EMPTY_COUNTER.fetch_add(1, Ordering::Relaxed);
                                if n % 4 == 3 {
                                    mdns_watcher.refresh();
                                }
                            }
                        }
                        _ = reconnect_tick.tick(), if service_running && active_session.is_none() => {
                            if let Some((_, acc)) = active_account.clone()
                                && let Some(ep) = devices_by_instance.values().next().cloned()
                            {
                                try_auto_connect(
                                    &acc,
                                    &ep,
                                    &cfg,
                                    &emit,
                                    &mut active_session,
                                    &mut active_events,
                                    &mut receive_task,
                                    &mut clipboard_task,
                                    &mut connect_backoff,
                                )
                                .await;
                            }
                        }
                        Some(cmd) = cmd_rx.recv() => {
                            match cmd {
                                DaemonCommand::StartQrLogin => {
                                    if let Some(h) = qr_abort.take() {
                                        h.abort();
                                    }
                                    let emit_q = emit.clone();
                                    let store_q = store.clone();
                                    let done_tx = login_done_tx.clone();
                                    qr_abort = Some(tokio::spawn(async move {
                                        emit_q(DaemonEvent::QrStatus("正在向小米账号服务申请二维码…".into()));
                                        let staging = match store_q.new_staging_dir() {
                                            Ok(d) => d,
                                            Err(e) => {
                                                emit_q(DaemonEvent::QrStatus(format!("创建临时目录失败：{e:#}")));
                                                return;
                                            }
                                        };
                                        let qr = match QrLogin::begin_with_options(&staging, "miconnect", ServiceRegion::Cn, "zh_CN").await {
                                            Ok(q) => q,
                                            Err(e) => {
                                                emit_q(DaemonEvent::QrStatus(format!("获取二维码失败：{e:#}")));
                                                return;
                                            }
                                        };
                                        emit_q(DaemonEvent::QrReady { png_bytes: qr.qr_bytes.clone() });
                                        emit_q(DaemonEvent::QrStatus("请使用小米手机/平板扫码并在设备上确认".into()));
                                        match qr.wait().await {
                                            Ok(creds) => {
                                                emit_q(DaemonEvent::QrStatus("已扫码，正在签发本机设备证书…".into()));
                                                match store_q.complete_login(&staging, &creds, DeviceProfile::Pc).await {
                                                    Ok((mut rec, acc)) => {
                                                        if let Ok(profile) = fetch_user_profile(&rec.user_id, &paths::icons_cache_dir()).await {
                                                            let _ = store_q.update_profile(&rec.id, profile.nickname.clone(), profile.avatar_path.clone());
                                                            if !profile.nickname.is_empty() {
                                                                rec.label = profile.nickname;
                                                            }
                                                            if profile.avatar_path.is_some() {
                                                                rec.avatar_path = profile.avatar_path;
                                                            }
                                                        }
                                                        let _ = done_tx.send((rec, acc)).await;
                                                    }
                                                    Err(e) => emit_q(DaemonEvent::QrStatus(format!("签发设备证书失败：{e:#}"))),
                                                }
                                            }
                                            Err(e) => emit_q(DaemonEvent::QrStatus(format!("扫码登录未完成：{e:#}"))),
                                        }
                                    }));
                                }
                                DaemonCommand::CancelQrLogin => {
                                    if let Some(h) = qr_abort.take() {
                                        h.abort();
                                    }
                                    emit(DaemonEvent::QrStatus("已取消扫码登录。".into()));
                                }
                                DaemonCommand::Logout => {
                                    if let Some(t) = receive_task.take() { t.abort(); }
                                    if let Some(t) = clipboard_task.take() { t.abort(); }
                                    if let Some((_, sess)) = active_session.take() {
                                        let _ = sess.close().await;
                                    }
                                    active_events = None;
                                    if let Some((rec, _)) = active_account.take() {
                                        let _ = store.remove(&rec.id);
                                    }
                                    emit(DaemonEvent::AccountUpdated(None));
                                    emit(DaemonEvent::SessionState("未登录".into()));
                                    emit(DaemonEvent::Log("已退出当前小米账号并清理本机证书。".into()));
                                }
                                DaemonCommand::RefreshDevices => {
                                    emit(DaemonEvent::Log("正在刷新局域网小米设备…".into()));
                                    mdns_watcher.sync_interfaces(false);
                                    mdns_watcher.refresh();
                                    connect_backoff.clear();
                                    // Also perform a short one-shot browse if cache is empty so manual click gets quick feedback.
                                    if devices_by_instance.is_empty() {
                                        let found = discovery::discover_all(Duration::from_millis(1800)).await.unwrap_or_default();
                                        for ep in found {
                                            devices_by_instance.insert(ep.instance.clone(), ep);
                                        }
                                        broadcast_devices(&devices_by_instance, &emit);
                                    } else {
                                        broadcast_devices(&devices_by_instance, &emit);
                                    }
                                    emit(DaemonEvent::Log(format!("当前已发现 {} 台局域网设备。", devices_by_instance.len())));
                                }
                                DaemonCommand::ConnectDevice(ep) => {
                                    let Some((_, acc)) = active_account.clone() else {
                                        emit(DaemonEvent::SessionState("请先登录小米账号".into()));
                                        continue;
                                    };
                                    connect_backoff.remove(&(ep.ip, ep.port));
                                    if let Some(t) = receive_task.take() { t.abort(); }
                                    if let Some(t) = clipboard_task.take() { t.abort(); }
                                    if let Some((_, old)) = active_session.take() {
                                        let _ = old.close().await;
                                    }
                                    active_events = None;
                                    let device_name = lock_unpoisoned(&cfg).device_name.clone();
                                    emit(DaemonEvent::SessionState(format!("正在连接 {} ({})…", ep.name, ep.ip)));
                                    match Session::connect(&acc, &ep, ConnectOptions { device_name: device_name.clone(), ..Default::default() }).await {
                                        Ok(sess) => {
                                            emit(DaemonEvent::SessionState(format!("已连接：{} ({})", ep.name, ep.ip)));
                                            emit(DaemonEvent::Log(format!("Lyra 会话建立成功：{} ({})", ep.name, ep.ip)));
                                            active_events = Some(sess.events());
                                            start_session_workers(&sess, ep.name.clone(), device_name, cfg.clone(), emit.clone(), &mut receive_task, &mut clipboard_task);
                                            active_session = Some((ep, sess));
                                        }
                                        Err(e) => {
                                            emit(DaemonEvent::SessionState(format!("连接失败：{e:#}")));
                                            emit(DaemonEvent::Log(format!("连接 {} 失败：{e:#}", ep.name)));
                                        }
                                    }
                                }
                                DaemonCommand::SendFiles(ep, files) => {
                                    let Some((_, acc)) = active_account.clone() else {
                                        emit(DaemonEvent::Log("发送失败：请先登录小米账号。".into()));
                                        emit(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                            direction: "发送".into(),
                                            filename: "发送失败".into(),
                                            transferred: 0,
                                            total: 1,
                                            status: "请先登录小米账号".into(),
                                            done: true,
                                            failed: true,
                                        })));
                                        continue;
                                    };
                                    let cached_live = active_session
                                        .as_ref()
                                        .filter(|(cur, s)| cur.ip == ep.ip && cur.port == ep.port && !s.is_closed())
                                        .map(|(_, s)| s.clone());
                                    let device_name = lock_unpoisoned(&cfg).device_name.clone();
                                    let cfg_s = cfg.clone();
                                    let emit_s = emit.clone();
                                    tokio::spawn(async move {
                                        let show_popup = lock_unpoisoned(&cfg_s).show_transfer_popup;
                                        let first_name = files
                                            .first()
                                            .and_then(|p| p.file_name())
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| "文件".into());
                                        if show_popup {
                                            emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                                direction: "发送".into(),
                                                filename: first_name.clone(),
                                                transferred: 0,
                                                total: 1,
                                                status: "正在准备发送…".into(),
                                                done: false,
                                                failed: false,
                                            })));
                                        }
                                        // Use live cached session first; fall back once to a fresh temporary session if stale.
                                        let (sess, owns_session) = match cached_live {
                                            Some(s) => (s, false),
                                            None => match Session::connect(&acc, &ep, ConnectOptions { device_name: device_name.clone(), ..Default::default() }).await {
                                                Ok(s) => (s, true),
                                                Err(e) => {
                                                    let msg = format!("发送建连失败：{e:#}");
                                                    tracing::error!("{msg}");
                                                    emit_s(DaemonEvent::Log(msg.clone()));
                                                    if show_popup {
                                                        emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                                            direction: "发送".into(),
                                                            filename: first_name,
                                                            transferred: 0,
                                                            total: 1,
                                                            status: msg,
                                                            done: true,
                                                            failed: true,
                                                        })));
                                                    }
                                                    return;
                                                }
                                            }
                                        };
                                        let send_once = |target_sess: Session, target_files: Vec<PathBuf>| {
                                            let dname = device_name.clone();
                                            let em = emit_s.clone();
                                            let cf = cfg_s.clone();
                                            async move {
                                                let mishare = MiShare::new(target_sess, dname);
                                                let task = mishare.send_files(target_files);
                                                let mut events = task.subscribe();
                                                let mut failed_err = None;
                                                while let Ok(ev) = events.recv().await {
                                                    if let TransferEvent::Failed(ref err) = ev {
                                                        failed_err = Some(err.clone());
                                                    } else if lock_unpoisoned(&cf).show_transfer_popup {
                                                        em(DaemonEvent::TransferUpdated(Some(map_transfer_event("发送", &ev))));
                                                    }
                                                }
                                                failed_err
                                            }
                                        };
                                        let mut err = send_once(sess.clone(), files.clone()).await;
                                        if owns_session {
                                            let _ = sess.close().await;
                                        } else if let Some(ref first_err) = err {
                                            tracing::warn!("send on cached session failed ({first_err}); retrying on fresh session");
                                            if let Ok(fresh) = Session::connect(&acc, &ep, ConnectOptions { device_name: device_name.clone(), ..Default::default() }).await {
                                                err = send_once(fresh.clone(), files).await;
                                                let _ = fresh.close().await;
                                            }
                                        }
                                        if let Some(err_msg) = err {
                                            tracing::error!("MiShare send failed: {err_msg}");
                                            emit_s(DaemonEvent::Log(format!("发送失败：{err_msg}")));
                                            if lock_unpoisoned(&cfg_s).show_transfer_popup {
                                                emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                                    direction: "发送".into(),
                                                    filename: first_name,
                                                    transferred: 0,
                                                    total: 1,
                                                    status: err_msg,
                                                    done: true,
                                                    failed: true,
                                                })));
                                            }
                                        }
                                    });
                                }
                                DaemonCommand::UpdateConfig(new_cfg) => {
                                    let autostart_changed = {
                                        let mut g = lock_unpoisoned(&cfg);
                                        let ch = g.auto_start != new_cfg.auto_start;
                                        *g = new_cfg.clone();
                                        ch
                                    };
                                    tokio::task::spawn_blocking(move || {
                                        let _ = new_cfg.save();
                                        if autostart_changed {
                                            let _ = crate::autostart::set_enabled(new_cfg.auto_start);
                                        }
                                    });
                                    emit(DaemonEvent::Log("设置已保存并实时生效。".into()));
                                }
                                DaemonCommand::StartService => {
                                    if !service_running {
                                        service_running = true;
                                        emit(DaemonEvent::SessionState("后台服务运行中，正在监听附近设备…".into()));
                                        emit(DaemonEvent::Log("独立纯 Rust 协议后台服务已启动（零原版依赖，持续 mDNS 监听）。".into()));
                                        mdns_watcher.sync_interfaces(false);
                                        mdns_watcher.refresh();
                                    }
                                    if active_session.is_none()
                                        && let Some((_, acc)) = active_account.clone()
                                        && let Some(ep) = devices_by_instance.values().next().cloned()
                                    {
                                        try_auto_connect(
                                            &acc,
                                            &ep,
                                            &cfg,
                                            &emit,
                                            &mut active_session,
                                            &mut active_events,
                                            &mut receive_task,
                                            &mut clipboard_task,
                                            &mut connect_backoff,
                                        )
                                        .await;
                                    }
                                }
                                DaemonCommand::Shutdown => {
                                    if let Some(h) = qr_abort.take() { h.abort(); }
                                    if let Some(t) = receive_task.take() { t.abort(); }
                                    if let Some(t) = clipboard_task.take() { t.abort(); }
                                    if let Some((_, sess)) = active_session.take() {
                                        let _ = sess.close().await;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            });
        })
        .expect("spawn runtime thread");

    DaemonHandle {
        tx: cmd_tx,
        rx: evt_rx,
        is_remote_ipc: false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_auto_connect<F>(
    acc: &Account,
    ep: &DeviceEndpoint,
    cfg: &Arc<Mutex<AppConfig>>,
    emit: &F,
    active_session: &mut Option<(DeviceEndpoint, Session)>,
    active_events: &mut Option<tokio::sync::broadcast::Receiver<mi_core::session::SessionEvent>>,
    receive_task: &mut Option<tokio::task::JoinHandle<()>>,
    clipboard_task: &mut Option<tokio::task::JoinHandle<()>>,
    backoff: &mut BTreeMap<(Ipv4Addr, u16), (u32, Instant)>,
) where
    F: Fn(DaemonEvent) + Send + Sync + Clone + 'static,
{
    let key = (ep.ip, ep.port);
    if let Some((_, retry_after)) = backoff.get(&key)
        && Instant::now() < *retry_after
    {
        return;
    }
    let device_name = lock_unpoisoned(cfg).device_name.clone();
    emit(DaemonEvent::SessionState(format!("正在连接 {} ({})…", ep.name, ep.ip)));
    let opts = ConnectOptions {
        device_name: device_name.clone(),
        ..Default::default()
    };
    match Session::connect(acc, ep, opts).await {
        Ok(sess) => {
            backoff.remove(&key);
            emit(DaemonEvent::SessionState(format!("已连接：{} ({})", ep.name, ep.ip)));
            emit(DaemonEvent::Log(format!("Lyra 会话建立成功：{} ({})", ep.name, ep.ip)));
            *active_events = Some(sess.events());
            start_session_workers(
                &sess,
                ep.name.clone(),
                device_name,
                cfg.clone(),
                emit.clone(),
                receive_task,
                clipboard_task,
            );
            *active_session = Some((ep.clone(), sess));
        }
        Err(e) => {
            let attempts = backoff.get(&key).map(|(n, _)| *n + 1).unwrap_or(1);
            let wait_secs = (1u64 << attempts.min(4)).min(15);
            backoff.insert(key, (attempts, Instant::now() + Duration::from_secs(wait_secs)));
            emit(DaemonEvent::SessionState(format!("等待设备重连（{wait_secs}s 后重试：{e:#}）")));
        }
    }
}

fn map_transfer_event(direction: &str, ev: &TransferEvent) -> TransferSnapshot {
    match ev {
        TransferEvent::Preparing => TransferSnapshot {
            direction: direction.into(),
            filename: "正在准备…".into(),
            transferred: 0,
            total: 1,
            status: "准备中".into(),
            done: false,
            failed: false,
        },
        TransferEvent::WaitingForIncoming => TransferSnapshot {
            direction: direction.into(),
            filename: "等待对端发送".into(),
            transferred: 0,
            total: 1,
            status: "等待中".into(),
            done: false,
            failed: false,
        },
        TransferEvent::WaitingForPhone => TransferSnapshot {
            direction: direction.into(),
            filename: "等待对端确认接收…".into(),
            transferred: 0,
            total: 1,
            status: "等待确认".into(),
            done: false,
            failed: false,
        },
        TransferEvent::Offer(files) => TransferSnapshot {
            direction: direction.into(),
            filename: files
                .first()
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "文件".into()),
            transferred: 0,
            total: files.iter().map(|f| f.size).sum::<u64>().max(1),
            status: format!("共 {} 个文件", files.len()),
            done: false,
            failed: false,
        },
        TransferEvent::Progress {
            filename,
            transferred,
            total,
            file_index,
            file_count,
        } => TransferSnapshot {
            direction: direction.into(),
            filename: filename.clone(),
            transferred: *transferred,
            total: (*total).max(1),
            status: format!("正在{direction} ({file_index}/{file_count})"),
            done: false,
            failed: false,
        },
        TransferEvent::FileComplete(f) => TransferSnapshot {
            direction: direction.into(),
            filename: f.info.name.clone(),
            transferred: f.info.size,
            total: f.info.size.max(1),
            status: "文件已完成".into(),
            done: false,
            failed: false,
        },
        TransferEvent::Complete(s) => TransferSnapshot {
            direction: direction.into(),
            filename: format!("已完成 {} 个文件", s.files.len()),
            transferred: s.bytes,
            total: s.bytes.max(1),
            status: "传输完成".into(),
            done: true,
            failed: false,
        },
        TransferEvent::Cancelled => TransferSnapshot {
            direction: direction.into(),
            filename: "已取消".into(),
            transferred: 0,
            total: 1,
            status: "已取消".into(),
            done: true,
            failed: true,
        },
        TransferEvent::Failed(e) => TransferSnapshot {
            direction: direction.into(),
            filename: "传输失败".into(),
            transferred: 0,
            total: 1,
            status: e.clone(),
            done: true,
            failed: true,
        },
    }
}

fn clip_text_preview(text: &str) -> (String, String) {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let total_chars = normalized.chars().count();
    let lines: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let joined = if lines.is_empty() {
        normalized.trim().to_string()
    } else if lines.len() <= 3 {
        lines.join("\n")
    } else {
        format!("{}\n{}\n{}…", lines[0], lines[1], lines[2])
    };
    let chars: Vec<char> = joined.chars().collect();
    let preview = if chars.len() <= 140 {
        joined
    } else {
        let head: String = chars[..139].iter().collect();
        format!("{head}…")
    };
    let line_note = if lines.len() > 1 {
        format!("共 {total_chars} 字符 · {} 行", lines.len())
    } else {
        format!("共 {total_chars} 字符")
    };
    (preview, line_note)
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn image_hash(width: usize, height: usize, bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    width.hash(&mut h);
    height.hash(&mut h);
    bytes.len().hash(&mut h);
    bytes[..bytes.len().min(4096)].hash(&mut h);
    if bytes.len() > 4096 {
        bytes[bytes.len() - 1024..].hash(&mut h);
    }
    h.finish()
}

fn prune_clipboard_cache(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            files.push((path, meta.len(), mtime));
        }
    }
    let cutoff = std::time::SystemTime::now()
        .checked_sub(Duration::from_secs(24 * 3600))
        .unwrap_or(std::time::UNIX_EPOCH);
    files.sort_by(|a, b| b.2.cmp(&a.2)); // newest first
    let mut total_bytes: u64 = 0;
    for (idx, (path, size, mtime)) in files.into_iter().enumerate() {
        if idx >= 20 || total_bytes + size > 32 * 1024 * 1024 || mtime < cutoff {
            let _ = std::fs::remove_file(path);
        } else {
            total_bytes = total_bytes.saturating_add(size);
        }
    }
}

fn start_session_workers<F>(
    session: &Session,
    peer_label: String,
    device_name: String,
    cfg: Arc<Mutex<AppConfig>>,
    emit: F,
    receive_task: &mut Option<tokio::task::JoinHandle<()>>,
    clipboard_task: &mut Option<tokio::task::JoinHandle<()>>,
) where
    F: Fn(DaemonEvent) + Send + Sync + Clone + 'static,
{
    if let Some(t) = receive_task.take() {
        t.abort();
    }
    if let Some(t) = clipboard_task.take() {
        t.abort();
    }

    // 1. MiShare receive loop (exits cleanly when session closes — no spam loop!)
    let mishare = MiShare::new(session.clone(), device_name);
    let sess_r = session.clone();
    let cfg_r = cfg.clone();
    let emit_r = emit.clone();
    *receive_task = Some(tokio::spawn(async move {
        loop {
            if sess_r.is_closed() {
                break;
            }
            let dest = lock_unpoisoned(&cfg_r).receive_dir.clone();
            let _ = std::fs::create_dir_all(&dest);
            let task = mishare.receive_files_with_mode(dest.clone(), true);
            let mut events = task.subscribe();
            let emit_ev = emit_r.clone();
            let cfg_ev = cfg_r.clone();
            let mut session_ended = false;
            while let Ok(ev) = events.recv().await {
                if matches!(ev, TransferEvent::WaitingForIncoming | TransferEvent::Preparing) {
                    continue; // Do not pop up an empty window while passively listening!
                }
                let show_popup = lock_unpoisoned(&cfg_ev).show_transfer_popup;
                if let TransferEvent::Failed(ref err) = ev {
                    if sess_r.is_closed()
                        || err.contains("connection is closed")
                        || err.contains("channel closed")
                    {
                        tracing::info!("MiShare receive stopped cleanly: {err}");
                        session_ended = true;
                        break;
                    }
                    tracing::error!("MiShare receive failed: {err}");
                    emit_ev(DaemonEvent::Log(format!("接收失败：{err}")));
                    if show_popup {
                        emit_ev(DaemonEvent::TransferUpdated(Some(map_transfer_event(
                            "接收", &ev,
                        ))));
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    break;
                }
                if show_popup {
                    emit_ev(DaemonEvent::TransferUpdated(Some(map_transfer_event(
                        "接收", &ev,
                    ))));
                }
                if let TransferEvent::Complete(_) = ev {
                    if lock_unpoisoned(&cfg_ev).auto_open_folder_on_receive {
                        let _ = open::that(&dest);
                    }
                    break;
                }
                if matches!(ev, TransferEvent::Cancelled) {
                    break;
                }
            }
            if session_ended || sess_r.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }));

    // 2. UniversalClipboard bidirectional bridge (`arboard` text + PNG image)
    let sess_cb = session.clone();
    let cfg_cb = cfg;
    let emit_cb = emit;
    *clipboard_task = Some(tokio::spawn(async move {
        let cache = paths::data_dir().join("clipboard-cache");
        let Ok(cb) = Clipboard::open_with_cache(&sess_cb, &cache).await else {
            emit_cb(DaemonEvent::Log("剪贴板通道未就绪（请确认对端已开启跨设备剪贴板）。".into()));
            return;
        };
        emit_cb(DaemonEvent::Log("跨设备剪贴板通道已连接。".into()));
        let mut incoming = cb.subscribe();
        let last_text = Arc::new(Mutex::new(String::new()));
        let last_img_hash = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let last_seq_shared = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let last_text_in = last_text.clone();
        let last_img_in = last_img_hash.clone();
        let last_seq_in = last_seq_shared.clone();
        let cfg_in = cfg_cb.clone();
        let emit_in = emit_cb.clone();
        let peer_in = peer_label.clone();

        // Guard guarantees inner task aborts whenever clipboard_task is aborted (fixes AUDIT 4.1).
        let _recv_guard = AbortOnDrop(tokio::spawn(async move {
            while let Ok(content) = incoming.recv().await {
                if !lock_unpoisoned(&cfg_in).clipboard_sync_enabled {
                    continue;
                }
                if let Some(text) = content.text {
                    let (preview, meta) = clip_text_preview(&text);
                    *lock_unpoisoned(&last_text_in) = text.clone();
                    if let Ok(mut sys_cb) = arboard::Clipboard::new() {
                        let _ = sys_cb.set_text(text);
                    }
                    #[cfg(windows)]
                    last_seq_in.store(unsafe { GetClipboardSequenceNumber() }, Ordering::Release);
                    #[cfg(not(windows))]
                    let _ = &last_seq_in;
                    emit_in(DaemonEvent::Log("已同步来自对端的文本剪贴板。".into()));
                    if lock_unpoisoned(&cfg_in).show_clipboard_popup {
                        emit_in(DaemonEvent::ClipboardToast {
                            direction: format!("{peer_in} → 电脑"),
                            preview,
                            kind: "text".into(),
                            meta,
                            thumb_path: None,
                        });
                    }
                } else if let Some(first_img) = content.files.first()
                    && first_img.mime_type.starts_with("image/")
                    && let Ok(bytes) = std::fs::read(&first_img.path)
                    && let Ok(img) = image::load_from_memory(&bytes)
                {
                    let rgba = img.to_rgba8();
                    let w = rgba.width();
                    let h = rgba.height();
                    let raw = rgba.into_raw();
                    let digest = image_hash(w as usize, h as usize, &raw);
                    last_img_in.store(digest, Ordering::Release);
                    *lock_unpoisoned(&last_text_in) = String::new();
                    let data = arboard::ImageData {
                        width: w as usize,
                        height: h as usize,
                        bytes: std::borrow::Cow::Owned(raw),
                    };
                    if let Ok(mut sys_cb) = arboard::Clipboard::new() {
                        let _ = sys_cb.set_image(data);
                    }
                    #[cfg(windows)]
                    last_seq_in.store(unsafe { GetClipboardSequenceNumber() }, Ordering::Release);
                    #[cfg(not(windows))]
                    let _ = &last_seq_in;
                    emit_in(DaemonEvent::Log("已同步来自对端的图片剪贴板。".into()));
                    if lock_unpoisoned(&cfg_in).show_clipboard_popup {
                        emit_in(DaemonEvent::ClipboardToast {
                            direction: format!("{peer_in} → 电脑"),
                            preview: format!("图片 · {w}×{h}"),
                            kind: "image".into(),
                            meta: format!("{} · 已写入系统剪贴板", format_bytes(bytes.len() as u64)),
                            thumb_path: Some(first_img.path.to_string_lossy().into_owned()),
                        });
                    }
                } else if !content.files.is_empty() {
                    let count = content.files.len();
                    let first_name = content.files[0]
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "文件".into());
                    emit_in(DaemonEvent::Log(format!("收到来自对端的 {count} 个剪贴板文件。")));
                    if lock_unpoisoned(&cfg_in).show_clipboard_popup {
                        emit_in(DaemonEvent::ClipboardToast {
                            direction: format!("{peer_in} → 电脑"),
                            preview: if count > 1 {
                                format!("{first_name} 等 {count} 个文件")
                            } else {
                                first_name
                            },
                            kind: "file".into(),
                            meta: "已接收至剪贴板缓存".into(),
                            thumb_path: None,
                        });
                    }
                }
            }
        }));

        #[cfg(windows)]
        let poll_ms = 600;
        #[cfg(not(windows))]
        let poll_ms = 1400;

        let mut poll = tokio::time::interval(Duration::from_millis(poll_ms));
        let mut cached_cb: Option<arboard::Clipboard> = None;
        loop {
            poll.tick().await;
            if sess_cb.is_closed() {
                break;
            }
            if !lock_unpoisoned(&cfg_cb).clipboard_sync_enabled {
                continue;
            }
            #[cfg(windows)]
            {
                let seq = unsafe { GetClipboardSequenceNumber() };
                if seq != 0 && seq == last_seq_shared.load(Ordering::Acquire) {
                    continue;
                }
                last_seq_shared.store(seq, Ordering::Release);
            }
            if cached_cb.is_none() {
                cached_cb = arboard::Clipboard::new().ok();
            }
            let Some(sys_cb) = cached_cb.as_mut() else {
                continue;
            };
            if let Ok(txt) = sys_cb.get_text()
                && !txt.is_empty()
            {
                let changed = {
                    let mut guard = lock_unpoisoned(&last_text);
                    if *guard != txt {
                        *guard = txt.clone();
                        true
                    } else {
                        false
                    }
                };
                if changed && cb.send_text(&txt).await.is_ok() {
                    emit_cb(DaemonEvent::Log("已同步文本剪贴板至对端。".into()));
                    if lock_unpoisoned(&cfg_cb).show_clipboard_popup {
                        let (preview, meta) = clip_text_preview(&txt);
                        emit_cb(DaemonEvent::ClipboardToast {
                            direction: format!("电脑 → {peer_label}"),
                            preview,
                            kind: "text".into(),
                            meta,
                            thumb_path: None,
                        });
                    }
                }
                continue;
            }
            if let Ok(img) = sys_cb.get_image() {
                let raw = img.bytes.into_owned();
                let digest = image_hash(img.width, img.height, &raw);
                if digest != last_img_hash.load(Ordering::Acquire) {
                    last_img_hash.store(digest, Ordering::Release);
                    *lock_unpoisoned(&last_text) = String::new();
                    let w = img.width as u32;
                    let he = img.height as u32;
                    let tmp = cache.join(format!("clip-{digest}.png"));
                    if let Some(buf) = image::RgbaImage::from_raw(w, he, raw)
                        && buf.save(&tmp).is_ok()
                    {
                        let byte_len = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
                        prune_clipboard_cache(&cache);
                        if cb
                            .publish(&ClipboardContent {
                                text: None,
                                html: None,
                                files: vec![ClipboardFile {
                                    path: tmp.clone(),
                                    mime_type: "image/png".into(),
                                }],
                            })
                            .await
                            .is_ok()
                            && lock_unpoisoned(&cfg_cb).show_clipboard_popup
                        {
                            emit_cb(DaemonEvent::Log("已同步图片剪贴板至对端。".into()));
                            emit_cb(DaemonEvent::ClipboardToast {
                                direction: format!("电脑 → {peer_label}"),
                                preview: format!("图片 · {w}×{he}"),
                                kind: "image".into(),
                                meta: format!("{} · 已同步至对端", format_bytes(byte_len)),
                                thumb_path: Some(tmp.to_string_lossy().into_owned()),
                            });
                        }
                    }
                }
            }
        }
    }));
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetClipboardSequenceNumber() -> u32;
}
