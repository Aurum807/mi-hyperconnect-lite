//! Background Tokio runtime orchestrating persistent mDNS watching, QR login,
//! multi-device simultaneous Lyra sessions (phone + tablet online together!),
//! MiShare bidirectional transfer (with directory expansion), and centralized
//! cross-device clipboard sync with zero idle churn.
use mi_core::{
    Account, AccountRecord, AccountStore, AppConfig, ConnectOptions, DeviceProfile, QrLogin,
    ServiceRegion, Session,
    clipboard::{Clipboard, ClipboardContent, ClipboardFile},
    discovery::{self, DeviceEndpoint, MdnsEvent, MdnsWatcher},
    identity::qr::fetch_user_profile,
    mishare::{MiShare, TransferEvent},
    paths,
    session::SessionEvent,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc as tmpsc;

type PeerKey = (Ipv4Addr, u16);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DaemonCommand {
    StartQrLogin,
    CancelQrLogin,
    Logout,
    RefreshDevices,
    ConnectDevice(DeviceEndpoint),
    SendFiles(DeviceEndpoint, Vec<PathBuf>),
    UpdateConfig(AppConfig),
    UpdateWindowPos { is_send: bool, pos: [f32; 2] },
    StartService,
    Shutdown,
}

fn default_true() -> bool {
    true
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
    #[serde(default = "default_true")]
    pub show_popup: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DaemonEvent {
    AccountUpdated(Option<AccountRecord>),
    QrReady { png_bytes: Vec<u8> },
    QrStatus(String),
    DevicesUpdated(Vec<DeviceEndpoint>),
    ConnectedPeersUpdated(Vec<PeerKey>),
    AppendSendFiles(Vec<PathBuf>),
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

struct SupervisedTask {
    worker: tokio::task::AbortHandle,
    monitor: tokio::task::JoinHandle<()>,
}

impl SupervisedTask {
    fn is_finished(&self) -> bool {
        self.worker.is_finished() || self.monitor.is_finished()
    }

    fn abort(&self) {
        self.worker.abort();
        self.monitor.abort();
    }
}

impl Drop for SupervisedTask {
    fn drop(&mut self) {
        self.abort();
    }
}

struct ConnectedPeer {
    endpoint: DeviceEndpoint,
    session: Session,
    events: tokio::sync::broadcast::Receiver<SessionEvent>,
    receive_task: SupervisedTask,
    clipboard_task: SupervisedTask,
}

impl ConnectedPeer {
    fn abort_workers(self) -> Session {
        self.receive_task.abort();
        self.clipboard_task.abort();
        self.session
    }
}

#[derive(Clone)]
struct SharedClipboardState {
    cache_dir: PathBuf,
    peers: Arc<Mutex<BTreeMap<PeerKey, (String, Clipboard)>>>,
    last_text: Arc<Mutex<String>>,
    last_img_hash: Arc<AtomicU64>,
    last_seq: Arc<AtomicU32>,
}

impl SharedClipboardState {
    fn new(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            peers: Arc::new(Mutex::new(BTreeMap::new())),
            last_text: Arc::new(Mutex::new(String::new())),
            last_img_hash: Arc::new(AtomicU64::new(0)),
            last_seq: Arc::new(AtomicU32::new(0)),
        }
    }
}

#[inline]
fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Spawns an async task whose panic or abnormal abort is logged instead of silently dropped.
/// Dropping or aborting the returned `SupervisedTask` stops both the worker and monitor cleanly.
fn spawn_supervised<F>(name: &'static str, fut: F) -> SupervisedTask
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let inner = tokio::spawn(fut);
    let worker = inner.abort_handle();
    let monitor = tokio::spawn(async move {
        if let Err(err) = inner.await
            && !err.is_cancelled()
        {
            tracing::error!("supervised task `{name}` exited abnormally: {err}");
        }
    });
    SupervisedTask { worker, monitor }
}

pub fn spawn_daemon_with_sink<F>(
    initial_config: AppConfig,
    run_startup_cleanup: bool,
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
                let cache_dir = paths::data_dir().join("clipboard-cache");
                prune_clipboard_cache(&cache_dir);

                // Destructive startup cleanup MUST only run from the primary daemon instance
                // (after `single_instance::acquire_daemon()` succeeded).
                if run_startup_cleanup {
                    let emit_cleanup = emit.clone();
                    let receive_dir_cleanup = initial_config.receive_dir.clone();
                    tokio::task::spawn_blocking(move || {
                        mi_core::transport::p2p_win::cleanup_stale_p2p_state();
                        mi_core::mishare::cleanup_stale_partial_files(
                            &receive_dir_cleanup,
                            Duration::from_secs(3600),
                        );
                        if let Some(legacy_dir) = paths::legacy_v1_data_dir() {
                            emit_cleanup(DaemonEvent::Log(format!(
                                "检测到旧版 v1.x 数据目录（{}）：v2.x 使用独立目录，不会自动迁移；如不再使用可手动删除。开机自启项同名 MiHyperConnectLite 会自动指向当前版本。",
                                legacy_dir.display()
                            )));
                        }
                    });
                }

                let cfg = Arc::new(Mutex::new(initial_config));
                let store = AccountStore::default_store();
                let mut active_account: Option<(AccountRecord, Account)> = None;
                let mut sessions: BTreeMap<PeerKey, ConnectedPeer> = BTreeMap::new();
                let mut connecting: BTreeSet<PeerKey> = BTreeSet::new();
                let mut connect_backoff: BTreeMap<PeerKey, (u32, Instant)> = BTreeMap::new();
                let mut devices_by_instance: BTreeMap<String, DeviceEndpoint> = BTreeMap::new();
                let mut qr_abort: Option<tokio::task::JoinHandle<()>> = None;
                let mut service_running = false;

                let cb_state = SharedClipboardState::new(cache_dir);
                let mut cb_watcher = spawn_supervised(
                    "central-clipboard-watcher",
                    central_clipboard_watcher_loop(cb_state.clone(), cfg.clone(), emit.clone()),
                );

                let (connect_done_tx, mut connect_done_rx) =
                    tmpsc::channel::<(PeerKey, DeviceEndpoint, Result<Session, String>)>(16);

                let (mut mdns_watcher, mut mdns_rx) = MdnsWatcher::start();
                let mut net_check_tick = tokio::time::interval(Duration::from_secs(3));
                net_check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut reconnect_tick = tokio::time::interval(Duration::from_secs(2));
                reconnect_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                // Load saved account if present.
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
                                mi_core::warn_on_err!(
                                    store_bg.update_profile(
                                        &rid,
                                        profile.nickname.clone(),
                                        profile.avatar_path.clone(),
                                    ),
                                    "更新本机账号资料失败"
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

                let broadcast_devices =
                    |map: &BTreeMap<String, DeviceEndpoint>, emit_fn: &dyn Fn(DaemonEvent)| {
                        let mut dedup: BTreeMap<PeerKey, DeviceEndpoint> = BTreeMap::new();
                        for ep in map.values() {
                            dedup.entry((ep.ip, ep.port)).or_insert_with(|| ep.clone());
                        }
                        emit_fn(DaemonEvent::DevicesUpdated(dedup.into_values().collect()));
                    };

                let broadcast_connected =
                    |pool: &BTreeMap<PeerKey, ConnectedPeer>, emit_fn: &dyn Fn(DaemonEvent)| {
                        let keys: Vec<PeerKey> = pool.keys().copied().collect();
                        emit_fn(DaemonEvent::ConnectedPeersUpdated(keys));
                        if pool.is_empty() {
                            emit_fn(DaemonEvent::SessionState(
                                "后台服务运行中，正在监听附近设备…".into(),
                            ));
                        } else if let Some(first) = pool.values().next()
                            && pool.len() == 1
                        {
                            let ep = &first.endpoint;
                            emit_fn(DaemonEvent::SessionState(format!(
                                "已连接：{} ({})",
                                ep.name, ep.ip
                            )));
                        } else {
                            let names: Vec<String> = pool
                                .values()
                                .map(|p| p.endpoint.name.clone())
                                .collect();
                            emit_fn(DaemonEvent::SessionState(format!(
                                "已同时连接 {} 台设备：{}",
                                pool.len(),
                                names.join("、")
                            )));
                        }
                    };

                let schedule_connect = |ep: DeviceEndpoint,
                                        acc: &Account,
                                        cfg_arc: &Arc<Mutex<AppConfig>>,
                                        sessions_ref: &BTreeMap<PeerKey, ConnectedPeer>,
                                        connecting_ref: &mut BTreeSet<PeerKey>,
                                        backoff_ref: &BTreeMap<PeerKey, (u32, Instant)>,
                                        done_tx: &tmpsc::Sender<(PeerKey, DeviceEndpoint, Result<Session, String>)>,
                                        force: bool| {
                    let key = (ep.ip, ep.port);
                    // Ignore the temporary Wi-Fi Direct SoftAP subnet (192.168.49.0/24) so
                    // we do not open a duplicate LAN session while a secondary P2P transfer runs.
                    if ep.ip.octets()[..3] == [192, 168, 49] {
                        return;
                    }
                    if !force {
                        if sessions_ref.contains_key(&key) || connecting_ref.contains(&key) {
                            return;
                        }
                        if let Some((_, retry_after)) = backoff_ref.get(&key)
                            && Instant::now() < *retry_after
                        {
                            return;
                        }
                    } else if connecting_ref.contains(&key) {
                        return;
                    }
                    connecting_ref.insert(key);
                    let acc_c = acc.clone();
                    let dev_name = lock_unpoisoned(cfg_arc).device_name.clone();
                    let tx_c = done_tx.clone();
                    tokio::spawn(async move {
                        let wlan = tokio::task::spawn_blocking(mi_core::transport::p2p_win::detect_windows_wlan)
                            .await
                            .ok()
                            .flatten();
                        let mut ep = ep;
                        if let Some(ref w) = wlan
                            && let Some(wired_ip) = mi_core::discovery::prefer_other_interface_in_subnet(
                                ep.ip,
                                ep.local_ip,
                                &w.interface_name,
                            )
                        {
                            tracing::info!(
                                "preferring non-WLAN interface {} over {} for {}",
                                wired_ip, ep.local_ip, ep.name
                            );
                            ep.local_ip = wired_ip;
                        }
                        let opts = ConnectOptions {
                            device_name: dev_name,
                            wifi_capabilities: wlan.as_ref().map(|_| mi_core::WifiCapabilities::gc_capable()),
                            p2p_device_address: wlan.as_ref().map(|w| w.mac_address.clone()),
                            ..Default::default()
                        };
                        let res = Session::connect(&acc_c, &ep, opts)
                            .await
                            .map_err(|e| format!("{e:#}"));
                        if let Ok(ref sess) = res {
                            if let Some(w) = wlan {
                                mi_core::transport::p2p_win::spawn_inbound_p2p_handler(
                                    sess.clone(),
                                    w.interface_name,
                                    w.mac_address,
                                );
                            }
                        }
                        let _ = tx_c.send((key, ep, res)).await;
                    });
                };

                loop {
                    // Reap disconnected sessions cleanly without stalling other live peers.
                    let mut dropped_keys = Vec::new();
                    for (&key, peer) in &mut sessions {
                        let mut disconnected = None;
                        while let Ok(ev) = peer.events.try_recv() {
                            if let SessionEvent::Disconnected(reason) = ev {
                                disconnected = Some(reason);
                            }
                        }
                        if disconnected.is_none() && peer.receive_task.is_finished() {
                            tracing::warn!(
                                "receive worker exited unexpectedly for {} ({}:{})",
                                peer.endpoint.name, key.0, key.1
                            );
                            disconnected = Some("receive worker exited".into());
                        }
                        if disconnected.is_none() && peer.session.is_closed() {
                            disconnected = Some("session closed".into());
                        }
                        if let Some(reason) = disconnected {
                            dropped_keys.push((key, peer.endpoint.name.clone(), reason));
                        }
                    }
                    if !dropped_keys.is_empty() {
                        for (key, name, reason) in dropped_keys {
                            if let Some(peer) = sessions.remove(&key) {
                                let _ = peer.abort_workers();
                            }
                            lock_unpoisoned(&cb_state.peers).remove(&key);
                            tracing::warn!("peer disconnected: {name} ({}:{}): {reason}", key.0, key.1);
                            emit(DaemonEvent::Log(format!("设备 {name} 已断开：{reason}")));
                        }
                        broadcast_connected(&sessions, &emit);
                        mdns_watcher.refresh();
                    }

                    tokio::select! {
                        Some((key, ep, res)) = connect_done_rx.recv() => {
                            connecting.remove(&key);
                            match res {
                                Ok(sess) => {
                                    connect_backoff.remove(&key);
                                    if let Some(old) = sessions.remove(&key) {
                                        let old_sess = old.abort_workers();
                                        lock_unpoisoned(&cb_state.peers).remove(&key);
                                        tokio::spawn(async move { let _ = old_sess.close().await; });
                                    }
                                    let events = sess.events();
                                    let dev_name = lock_unpoisoned(&cfg).device_name.clone();
                                    let (receive_task, clipboard_task) = spawn_peer_workers(
                                        key,
                                        &sess,
                                        ep.name.clone(),
                                        dev_name,
                                        cfg.clone(),
                                        cb_state.clone(),
                                        emit.clone(),
                                    );
                                    emit(DaemonEvent::Log(format!(
                                        "Lyra 会话建立成功：{} ({})",
                                        ep.name, ep.ip
                                    )));
                                    sessions.insert(
                                        key,
                                        ConnectedPeer {
                                            endpoint: ep,
                                            session: sess,
                                            events,
                                            receive_task,
                                            clipboard_task,
                                        },
                                    );
                                    broadcast_connected(&sessions, &emit);
                                }
                                Err(err) => {
                                    let attempts = connect_backoff.get(&key).map(|(n, _)| *n + 1).unwrap_or(1);
                                    let wait_secs = (1u64 << attempts.min(4)).min(15);
                                    connect_backoff.insert(key, (attempts, Instant::now() + Duration::from_secs(wait_secs)));
                                    tracing::warn!("connect {} ({}:{}) failed (retry in {wait_secs}s): {err}", ep.name, key.0, key.1);
                                    if sessions.is_empty() {
                                        emit(DaemonEvent::SessionState(format!(
                                            "等待设备重连（{wait_secs}s 后重试：{err}）"
                                        )));
                                    }
                                }
                            }
                        }
                        Some((rec, acc)) = login_done_rx.recv() => {
                            emit(DaemonEvent::AccountUpdated(Some(rec.clone())));
                            emit(DaemonEvent::QrStatus("登录成功，设备证书已签发。".into()));
                            emit(DaemonEvent::Log(format!(
                                "账号已登录：{} ({})",
                                rec.display_name(),
                                acc.short_id()
                            )));
                            active_account = Some((rec, acc.clone()));
                            connect_backoff.clear();
                            mdns_watcher.refresh();
                            if service_running {
                                let unique: BTreeMap<PeerKey, DeviceEndpoint> = devices_by_instance
                                    .values()
                                    .map(|e| ((e.ip, e.port), e.clone()))
                                    .collect();
                                for ep in unique.into_values() {
                                    schedule_connect(ep, &acc, &cfg, &sessions, &mut connecting, &connect_backoff, &connect_done_tx, false);
                                }
                            }
                        }
                        Some(mdns_ev) = mdns_rx.recv() => {
                            match mdns_ev {
                                MdnsEvent::Upsert(ep) => {
                                    if ep.ip.octets()[..3] == [192, 168, 49] {
                                        tracing::debug!(
                                            "ignoring temporary P2P subnet mDNS endpoint: {} ({}:{})",
                                            ep.name, ep.ip, ep.port
                                        );
                                        continue;
                                    }
                                    let is_new = !devices_by_instance.contains_key(&ep.instance);
                                    let key = (ep.ip, ep.port);
                                    if is_new {
                                        tracing::info!(
                                            "mDNS instant device discovered: {} ({}:{}) via {}",
                                            ep.name, ep.ip, ep.port, ep.local_ip
                                        );
                                        emit(DaemonEvent::Log(format!(
                                            "发现设备：{} ({})",
                                            ep.name, ep.ip
                                        )));
                                        connect_backoff.remove(&key);
                                    }
                                    devices_by_instance.insert(ep.instance.clone(), ep.clone());
                                    broadcast_devices(&devices_by_instance, &emit);
                                    if service_running
                                        && let Some((_, acc)) = &active_account
                                    {
                                        schedule_connect(ep, acc, &cfg, &sessions, &mut connecting, &connect_backoff, &connect_done_tx, false);
                                    }
                                }
                                MdnsEvent::Removed { instance } => {
                                    if let Some(removed) = devices_by_instance.remove(&instance) {
                                        let key = (removed.ip, removed.port);
                                        let is_connected = sessions
                                            .get(&key)
                                            .is_some_and(|p| !p.session.is_closed());
                                        if is_connected {
                                            tracing::debug!(
                                                "ignoring transient mDNS goodbye for active peer {} ({})",
                                                removed.name, removed.ip
                                            );
                                            devices_by_instance.insert(instance, removed);
                                        } else {
                                            tracing::info!(
                                                "mDNS device removed: {} ({})",
                                                removed.name, removed.ip
                                            );
                                            emit(DaemonEvent::Log(format!(
                                                "设备已离开局域网：{}",
                                                removed.name
                                            )));
                                            connect_backoff.remove(&key);
                                            broadcast_devices(&devices_by_instance, &emit);
                                        }
                                    }
                                }
                                MdnsEvent::NetworkChanged(new_ips) => {
                                    let p2p_busy = mi_core::transport::p2p_win::is_p2p_busy();
                                    let has_direct = sessions.values().any(|p| {
                                        p.session.link_kind() == Some(mi_core::session::LinkKind::Direct)
                                    });
                                    if p2p_busy || has_direct {
                                        emit(DaemonEvent::Log(format!(
                                            "检测到网络变更：{new_ips:?}（P2P 直连传输中，保留当前会话与设备列表）"
                                        )));
                                    } else {
                                        emit(DaemonEvent::Log(format!(
                                            "检测到网络变更：{new_ips:?}，已立即重置发现通道"
                                        )));
                                        devices_by_instance.clear();
                                        connect_backoff.clear();
                                        broadcast_devices(&devices_by_instance, &emit);
                                    }
                                    let stale: Vec<PeerKey> = sessions
                                        .iter()
                                        .filter(|(_, p)| {
                                            !new_ips.contains(&p.endpoint.local_ip)
                                                && !p2p_busy
                                                && p.session.link_kind() != Some(mi_core::session::LinkKind::Direct)
                                        })
                                        .map(|(&k, _)| k)
                                        .collect();
                                    for key in stale {
                                        if let Some(peer) = sessions.remove(&key) {
                                            let s = peer.abort_workers();
                                            lock_unpoisoned(&cb_state.peers).remove(&key);
                                            tokio::spawn(async move { let _ = s.close().await; });
                                        }
                                    }
                                    if sessions.is_empty() {
                                        emit(DaemonEvent::ConnectedPeersUpdated(Vec::new()));
                                        emit(DaemonEvent::SessionState(
                                            "网络已切换，正在重新搜索设备…".into(),
                                        ));
                                    } else {
                                        broadcast_connected(&sessions, &emit);
                                    }
                                }
                            }
                        }
                        _ = net_check_tick.tick() => {
                            if cb_watcher.is_finished() {
                                tracing::error!("central clipboard watcher exited unexpectedly; restarting");
                                emit(DaemonEvent::Log("剪贴板监听任务异常退出，已自动重启。".into()));
                                cb_watcher = spawn_supervised(
                                    "central-clipboard-watcher",
                                    central_clipboard_watcher_loop(
                                        cb_state.clone(),
                                        cfg.clone(),
                                        emit.clone(),
                                    ),
                                );
                            }
                            let changed = mdns_watcher.sync_interfaces(false);
                            if !changed && service_running && devices_by_instance.is_empty() {
                                static EMPTY_COUNTER: AtomicU32 = AtomicU32::new(0);
                                let n = EMPTY_COUNTER.fetch_add(1, Ordering::Relaxed);
                                if n % 4 == 3 {
                                    mdns_watcher.refresh();
                                }
                            }
                        }
                        _ = reconnect_tick.tick(), if service_running => {
                            if let Some((_, acc)) = &active_account {
                                let unique: BTreeMap<PeerKey, DeviceEndpoint> = devices_by_instance
                                    .values()
                                    .map(|e| ((e.ip, e.port), e.clone()))
                                    .collect();
                                for ep in unique.into_values() {
                                    schedule_connect(ep, acc, &cfg, &sessions, &mut connecting, &connect_backoff, &connect_done_tx, false);
                                }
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
                                                            mi_core::warn_on_err!(
                                                                store_q.update_profile(&rec.id, profile.nickname.clone(), profile.avatar_path.clone()),
                                                                "保存扫码账号资料失败"
                                                            );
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
                                    let keys: Vec<PeerKey> = sessions.keys().copied().collect();
                                    for key in keys {
                                        if let Some(peer) = sessions.remove(&key) {
                                            let s = peer.abort_workers();
                                            let _ = s.close().await;
                                        }
                                    }
                                    lock_unpoisoned(&cb_state.peers).clear();
                                    connecting.clear();
                                    if let Some((rec, _)) = active_account.take() {
                                        mi_core::warn_on_err!(store.remove(&rec.id), "删除本机账号凭证失败");
                                    }
                                    emit(DaemonEvent::AccountUpdated(None));
                                    emit(DaemonEvent::ConnectedPeersUpdated(Vec::new()));
                                    emit(DaemonEvent::SessionState("未登录".into()));
                                    emit(DaemonEvent::Log("已退出当前小米账号并清理本机证书。".into()));
                                }
                                DaemonCommand::RefreshDevices => {
                                    emit(DaemonEvent::Log("正在刷新局域网小米设备…".into()));
                                    mdns_watcher.sync_interfaces(false);
                                    mdns_watcher.refresh();
                                    connect_backoff.clear();
                                    if devices_by_instance.is_empty() {
                                        let found = discovery::discover_all(Duration::from_millis(1800)).await.unwrap_or_default();
                                        for ep in found {
                                            devices_by_instance.insert(ep.instance.clone(), ep);
                                        }
                                    }
                                    broadcast_devices(&devices_by_instance, &emit);
                                    if service_running
                                        && let Some((_, acc)) = &active_account
                                    {
                                        let unique: BTreeMap<PeerKey, DeviceEndpoint> = devices_by_instance
                                            .values()
                                            .map(|e| ((e.ip, e.port), e.clone()))
                                            .collect();
                                        for ep in unique.into_values() {
                                            schedule_connect(ep, acc, &cfg, &sessions, &mut connecting, &connect_backoff, &connect_done_tx, false);
                                        }
                                    }
                                    emit(DaemonEvent::Log(format!(
                                        "当前已发现 {} 台局域网设备，已连接 {} 台。",
                                        devices_by_instance.len(),
                                        sessions.len()
                                    )));
                                }
                                DaemonCommand::ConnectDevice(ep) => {
                                    let Some((_, acc)) = &active_account else {
                                        emit(DaemonEvent::SessionState("请先登录小米账号".into()));
                                        continue;
                                    };
                                    let key = (ep.ip, ep.port);
                                    connect_backoff.remove(&key);
                                    emit(DaemonEvent::Log(format!("正在连接 {} ({})…", ep.name, ep.ip)));
                                    schedule_connect(ep, acc, &cfg, &sessions, &mut connecting, &connect_backoff, &connect_done_tx, true);
                                }
                                DaemonCommand::SendFiles(ep, raw_paths) => {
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
                                            show_popup: lock_unpoisoned(&cfg).show_transfer_popup,
                                        })));
                                        continue;
                                    };
                                    let key = (ep.ip, ep.port);
                                    let cached_live = sessions
                                        .get(&key)
                                        .filter(|p| !p.session.is_closed())
                                        .map(|p| p.session.clone());
                                    let device_name = lock_unpoisoned(&cfg).device_name.clone();
                                    let cfg_s = cfg.clone();
                                    let emit_s = emit.clone();
                                    tokio::spawn(async move {
                                        let files = expand_send_paths(raw_paths);
                                        if files.is_empty() {
                                            emit_s(DaemonEvent::Log("发送失败：未找到可发送的常规文件。".into()));
                                            emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                                direction: "发送".into(),
                                                filename: "无有效文件".into(),
                                                transferred: 0,
                                                total: 1,
                                                status: "所选路径为空或不包含常规文件".into(),
                                                done: true,
                                                failed: true,
                                                show_popup: lock_unpoisoned(&cfg_s).show_transfer_popup,
                                            })));
                                            return;
                                        }
                                        let show_popup = lock_unpoisoned(&cfg_s).show_transfer_popup;
                                        let first_name = files
                                            .first()
                                            .and_then(|p| p.file_name())
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| "文件".into());
                                        let dir_label = format!("发送 → {}", ep.name);
                                        emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                            direction: dir_label.clone(),
                                            filename: first_name.clone(),
                                            transferred: 0,
                                            total: 1,
                                            status: format!("正在准备发送（共 {} 个文件）…", files.len()),
                                            done: false,
                                            failed: false,
                                            show_popup,
                                        })));
                                        let (sess, owns_session) = match cached_live {
                                            Some(s) => (s, false),
                                            None => match Session::connect(&acc, &ep, ConnectOptions { device_name: device_name.clone(), ..Default::default() }).await {
                                                Ok(s) => (s, true),
                                                Err(e) => {
                                                    let msg = format!("发送建连失败：{e:#}");
                                                    tracing::error!("{msg}");
                                                    emit_s(DaemonEvent::Log(msg.clone()));
                                                    emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                                        direction: dir_label,
                                                        filename: first_name,
                                                        transferred: 0,
                                                        total: 1,
                                                        status: msg,
                                                        done: true,
                                                        failed: true,
                                                        show_popup: lock_unpoisoned(&cfg_s).show_transfer_popup,
                                                    })));
                                                    return;
                                                }
                                            }
                                        };
                                        let dir_c = dir_label.clone();
                                        let send_once = |target_sess: Session, target_files: Vec<PathBuf>| {
                                            let dname = device_name.clone();
                                            let em = emit_s.clone();
                                            let cf = cfg_s.clone();
                                            let dl = dir_c.clone();
                                            async move {
                                                let mishare = MiShare::new(target_sess, dname);
                                                let task = mishare.send_files(target_files);
                                                let mut events = task.subscribe();
                                                let mut failed_err = None;
                                                while let Ok(ev) = events.recv().await {
                                                    if let TransferEvent::Failed(ref err) = ev {
                                                        failed_err = Some(err.clone());
                                                    } else {
                                                        let sp = lock_unpoisoned(&cf).show_transfer_popup;
                                                        em(DaemonEvent::TransferUpdated(Some(map_transfer_event(&dl, &ev, sp))));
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
                                            emit_s(DaemonEvent::TransferUpdated(Some(TransferSnapshot {
                                                direction: dir_label,
                                                filename: first_name,
                                                transferred: 0,
                                                total: 1,
                                                status: err_msg,
                                                done: true,
                                                failed: true,
                                                show_popup: lock_unpoisoned(&cfg_s).show_transfer_popup,
                                            })));
                                        }
                                    });
                                }
                                DaemonCommand::UpdateConfig(mut new_cfg) => {
                                    let (autostart_changed, shell_changed) = {
                                        let mut g = lock_unpoisoned(&cfg);
                                        let a = g.auto_start != new_cfg.auto_start;
                                        let s = g.show_shell_menu != new_cfg.show_shell_menu;
                                        // Preserve latest window positions owned by UpdateWindowPos so
                                        // concurrent Settings and SendFiles processes never clobber each other.
                                        new_cfg.settings_window_pos = g.settings_window_pos.or(new_cfg.settings_window_pos);
                                        new_cfg.send_window_pos = g.send_window_pos.or(new_cfg.send_window_pos);
                                        *g = new_cfg.clone();
                                        (a, s)
                                    };
                                    tokio::task::spawn_blocking(move || {
                                        mi_core::warn_on_err!(new_cfg.save(), "保存配置失败");
                                        if autostart_changed {
                                            mi_core::warn_on_err!(
                                                crate::autostart::set_enabled(new_cfg.auto_start),
                                                "更新开机自启设置失败"
                                            );
                                        }
                                        if shell_changed {
                                            mi_core::warn_on_err!(
                                                crate::shell_menu::set_enabled(new_cfg.show_shell_menu),
                                                "更新右键菜单设置失败"
                                            );
                                        }
                                    });
                                    emit(DaemonEvent::Log("设置已保存并实时生效。".into()));
                                }
                                DaemonCommand::UpdateWindowPos { is_send, pos } => {
                                    let snapshot_cfg = {
                                        let mut g = lock_unpoisoned(&cfg);
                                        if is_send {
                                            g.send_window_pos = Some(pos);
                                        } else {
                                            g.settings_window_pos = Some(pos);
                                        }
                                        g.clone()
                                    };
                                    tokio::task::spawn_blocking(move || {
                                        mi_core::warn_on_err!(snapshot_cfg.save(), "保存窗口位置失败");
                                    });
                                }
                                DaemonCommand::StartService => {
                                    if !service_running {
                                        service_running = true;
                                        emit(DaemonEvent::SessionState("后台服务运行中，正在监听附近设备…".into()));
                                        emit(DaemonEvent::Log("独立纯 Rust 协议后台服务已启动（多设备同时在线 + 代理直连绕过）。".into()));
                                        mdns_watcher.sync_interfaces(false);
                                        mdns_watcher.refresh();
                                    }
                                    if let Some((_, acc)) = &active_account {
                                        let unique: BTreeMap<PeerKey, DeviceEndpoint> = devices_by_instance
                                            .values()
                                            .map(|e| ((e.ip, e.port), e.clone()))
                                            .collect();
                                        for ep in unique.into_values() {
                                            schedule_connect(ep, acc, &cfg, &sessions, &mut connecting, &connect_backoff, &connect_done_tx, false);
                                        }
                                    }
                                }
                                DaemonCommand::Shutdown => {
                                    if let Some(h) = qr_abort.take() { h.abort(); }
                                    let keys: Vec<PeerKey> = sessions.keys().copied().collect();
                                    for key in keys {
                                        if let Some(peer) = sessions.remove(&key) {
                                            let s = peer.abort_workers();
                                            let _ = s.close().await;
                                        }
                                    }
                                    lock_unpoisoned(&cb_state.peers).clear();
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

/// Recursively expand directories into regular files (capped at 500 files for safety).
pub fn expand_send_paths(inputs: Vec<PathBuf>) -> Vec<PathBuf> {
    const MAX_FILES: usize = 500;
    let mut out = Vec::new();
    let mut stack = inputs;
    stack.reverse();
    while let Some(path) = stack.pop() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            out.push(path);
        } else if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&path)
        {
            let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            children.sort();
            for c in children.into_iter().rev() {
                stack.push(c);
            }
        }
    }
    out
}

fn spawn_peer_workers<F>(
    key: PeerKey,
    session: &Session,
    peer_label: String,
    device_name: String,
    cfg: Arc<Mutex<AppConfig>>,
    cb_state: SharedClipboardState,
    emit: F,
) -> (SupervisedTask, SupervisedTask)
where
    F: Fn(DaemonEvent) + Send + Sync + Clone + 'static,
{
    // 1. Per-device MiShare receive loop.
    let mishare = MiShare::new(session.clone(), device_name);
    let sess_r = session.clone();
    let cfg_r = cfg.clone();
    let emit_r = emit.clone();
    let peer_r = peer_label.clone();
    let receive_task = spawn_supervised("mishare-receive", async move {
        let dir_label = format!("来自 {peer_r}");
        loop {
            if sess_r.is_closed() {
                break;
            }
            let dest = lock_unpoisoned(&cfg_r).receive_dir.clone();
            mi_core::warn_on_err!(
                std::fs::create_dir_all(&dest),
                "创建接收目录 {} 失败",
                dest.display()
            );
            let task = mishare.receive_files_with_mode(dest.clone(), true);
            let mut events = task.subscribe();
            let mut session_ended = false;
            while let Ok(ev) = events.recv().await {
                if matches!(ev, TransferEvent::WaitingForIncoming | TransferEvent::Preparing) {
                    continue;
                }
                let show_popup = lock_unpoisoned(&cfg_r).show_transfer_popup;
                if let TransferEvent::Failed(ref err) = ev {
                    if sess_r.is_closed()
                        || err.contains("connection is closed")
                        || err.contains("channel closed")
                    {
                        tracing::info!("MiShare receive stopped cleanly ({peer_r}): {err}");
                        session_ended = true;
                        break;
                    }
                    tracing::error!("MiShare receive failed ({peer_r}): {err}");
                    emit_r(DaemonEvent::Log(format!("接收失败 ({peer_r})：{err}")));
                    if show_popup {
                        emit_r(DaemonEvent::TransferUpdated(Some(map_transfer_event(
                            &dir_label, &ev, true,
                        ))));
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    break;
                }
                if show_popup {
                    emit_r(DaemonEvent::TransferUpdated(Some(map_transfer_event(
                        &dir_label, &ev, true,
                    ))));
                }
                if let TransferEvent::Complete(_) = ev {
                    if lock_unpoisoned(&cfg_r).auto_open_folder_on_receive {
                        mi_core::warn_on_err!(
                            open::that(&dest),
                            "打开接收目录 {} 失败",
                            dest.display()
                        );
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
    });

    // 2. Per-device UniversalClipboard inbound listener (registers into shared pool for outbound broadcast).
    let sess_cb = session.clone();
    let cb_task = spawn_supervised("clipboard-peer", async move {
        let Ok(cb) = Clipboard::open_with_cache(&sess_cb, &cb_state.cache_dir).await else {
            emit(DaemonEvent::Log(format!(
                "剪贴板通道未就绪 ({peer_label})，请确认对端已开启跨设备剪贴板。"
            )));
            return;
        };
        lock_unpoisoned(&cb_state.peers).insert(key, (peer_label.clone(), cb.clone()));
        emit(DaemonEvent::Log(format!("跨设备剪贴板通道已连接：{peer_label}")));

        let mut incoming = cb.subscribe();
        while let Ok(content) = incoming.recv().await {
            if sess_cb.is_closed() {
                break;
            }
            if !lock_unpoisoned(&cfg).clipboard_sync_enabled {
                continue;
            }
            if let Some(text) = content.text {
                {
                    let mut guard = lock_unpoisoned(&cb_state.last_text);
                    if *guard == text {
                        continue;
                    }
                    *guard = text.clone();
                }
                let (preview, meta) = clip_text_preview(&text);
                if let Ok(mut sys_cb) = arboard::Clipboard::new() {
                    mi_core::warn_on_err!(sys_cb.set_text(text.clone()), "写入系统文本剪贴板失败");
                }
                // SAFETY: `GetClipboardSequenceNumber` takes no arguments and returns a monotonic u32.
                #[cfg(windows)]
                cb_state
                    .last_seq
                    .store(unsafe { GetClipboardSequenceNumber() }, Ordering::Release);
                emit(DaemonEvent::Log(format!("已同步来自 {peer_label} 的文本剪贴板。")));
                if lock_unpoisoned(&cfg).show_clipboard_popup {
                    emit(DaemonEvent::ClipboardToast {
                        direction: format!("{peer_label} → 电脑"),
                        preview,
                        kind: "text".into(),
                        meta,
                        thumb_path: None,
                    });
                }
                // Relay to any other connected peer (e.g. Phone -> PC -> Tablet) without echoing back.
                let others: Vec<Clipboard> = lock_unpoisoned(&cb_state.peers)
                    .iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(_, (_, c))| c.clone())
                    .collect();
                for other in others {
                    let _ = other.send_text(&text).await;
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
                if cb_state.last_img_hash.swap(digest, Ordering::AcqRel) == digest {
                    continue;
                }
                *lock_unpoisoned(&cb_state.last_text) = String::new();
                let data = arboard::ImageData {
                    width: w as usize,
                    height: h as usize,
                    bytes: std::borrow::Cow::Owned(raw),
                };
                if let Ok(mut sys_cb) = arboard::Clipboard::new() {
                    mi_core::warn_on_err!(sys_cb.set_image(data), "写入系统图片剪贴板失败");
                }
                // SAFETY: `GetClipboardSequenceNumber` takes no arguments and returns a monotonic u32.
                #[cfg(windows)]
                cb_state
                    .last_seq
                    .store(unsafe { GetClipboardSequenceNumber() }, Ordering::Release);
                emit(DaemonEvent::Log(format!("已同步来自 {peer_label} 的图片剪贴板。")));
                if lock_unpoisoned(&cfg).show_clipboard_popup {
                    emit(DaemonEvent::ClipboardToast {
                        direction: format!("{peer_label} → 电脑"),
                        preview: format!("图片 · {w}×{h}"),
                        kind: "image".into(),
                        meta: format!("{} · 已写入系统剪贴板", format_bytes(bytes.len() as u64)),
                        thumb_path: Some(first_img.path.to_string_lossy().into_owned()),
                    });
                }
                let others: Vec<Clipboard> = lock_unpoisoned(&cb_state.peers)
                    .iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(_, (_, c))| c.clone())
                    .collect();
                for other in others {
                    let _ = other
                        .publish(&ClipboardContent {
                            text: None,
                            html: None,
                            files: vec![ClipboardFile {
                                path: first_img.path.clone(),
                                mime_type: first_img.mime_type.clone(),
                            }],
                        })
                        .await;
                }
            } else if !content.files.is_empty() {
                let count = content.files.len();
                let first_name = content.files[0]
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "文件".into());
                emit(DaemonEvent::Log(format!(
                    "收到来自 {peer_label} 的 {count} 个剪贴板文件。"
                )));
                if lock_unpoisoned(&cfg).show_clipboard_popup {
                    emit(DaemonEvent::ClipboardToast {
                        direction: format!("{peer_label} → 电脑"),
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
        lock_unpoisoned(&cb_state.peers).remove(&key);
    });

    (receive_task, cb_task)
}

/// Single centralized OS clipboard watcher broadcasting changes to every connected peer.
async fn central_clipboard_watcher_loop<F>(
    cb_state: SharedClipboardState,
    cfg: Arc<Mutex<AppConfig>>,
    emit: F,
) where
    F: Fn(DaemonEvent) + Send + Sync + Clone + 'static,
{
    #[cfg(windows)]
    let poll_ms = 600;
    #[cfg(not(windows))]
    let poll_ms = 1400;

    let mut poll = tokio::time::interval(Duration::from_millis(poll_ms));
    let mut cached_cb: Option<arboard::Clipboard> = None;
    loop {
            poll.tick().await;
            if !lock_unpoisoned(&cfg).clipboard_sync_enabled {
                continue;
            }
            let targets: Vec<(String, Clipboard)> = lock_unpoisoned(&cb_state.peers)
                .values()
                .cloned()
                .collect();
            if targets.is_empty() {
                continue;
            }
            #[cfg(windows)]
            {
                // SAFETY: `GetClipboardSequenceNumber` takes no arguments and returns a monotonic u32.
                let seq = unsafe { GetClipboardSequenceNumber() };
                if seq != 0 && seq == cb_state.last_seq.load(Ordering::Acquire) {
                    continue;
                }
                cb_state.last_seq.store(seq, Ordering::Release);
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
                    let mut guard = lock_unpoisoned(&cb_state.last_text);
                    if *guard != txt {
                        *guard = txt.clone();
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    let mut sent_names = Vec::new();
                    for (name, cb) in &targets {
                        if cb.send_text(&txt).await.is_ok() {
                            sent_names.push(name.clone());
                        }
                    }
                    if !sent_names.is_empty() {
                        let target_label = if sent_names.len() == 1 {
                            sent_names[0].clone()
                        } else {
                            format!("{} 台设备", sent_names.len())
                        };
                        emit(DaemonEvent::Log(format!("已同步文本剪贴板至 {target_label}。")));
                        if lock_unpoisoned(&cfg).show_clipboard_popup {
                            let (preview, meta) = clip_text_preview(&txt);
                            emit(DaemonEvent::ClipboardToast {
                                direction: format!("电脑 → {target_label}"),
                                preview,
                                kind: "text".into(),
                                meta,
                                thumb_path: None,
                            });
                        }
                    }
                }
                continue;
            }
            if let Ok(img) = sys_cb.get_image() {
                let raw = img.bytes.into_owned();
                let digest = image_hash(img.width, img.height, &raw);
                if digest != cb_state.last_img_hash.load(Ordering::Acquire) {
                    cb_state.last_img_hash.store(digest, Ordering::Release);
                    *lock_unpoisoned(&cb_state.last_text) = String::new();
                    let w = img.width as u32;
                    let he = img.height as u32;
                    let tmp = cb_state.cache_dir.join(format!("clip-{digest}.png"));
                    if let Some(buf) = image::RgbaImage::from_raw(w, he, raw)
                        && buf.save(&tmp).is_ok()
                    {
                        let byte_len = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
                        prune_clipboard_cache(&cb_state.cache_dir);
                        let mut sent_names = Vec::new();
                        for (name, cb) in &targets {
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
                            {
                                sent_names.push(name.clone());
                            }
                        }
                        if !sent_names.is_empty() {
                            let target_label = if sent_names.len() == 1 {
                                sent_names[0].clone()
                            } else {
                                format!("{} 台设备", sent_names.len())
                            };
                            emit(DaemonEvent::Log(format!("已同步图片剪贴板至 {target_label}。")));
                            if lock_unpoisoned(&cfg).show_clipboard_popup {
                                emit(DaemonEvent::ClipboardToast {
                                    direction: format!("电脑 → {target_label}"),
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
        }
}

fn map_transfer_event(direction: &str, ev: &TransferEvent, show_popup: bool) -> TransferSnapshot {
    match ev {
        TransferEvent::Preparing => TransferSnapshot {
            direction: direction.into(),
            filename: "正在准备…".into(),
            transferred: 0,
            total: 1,
            status: "准备中".into(),
            done: false,
            failed: false,
            show_popup,
        },
        TransferEvent::WaitingForIncoming => TransferSnapshot {
            direction: direction.into(),
            filename: "等待对端发送".into(),
            transferred: 0,
            total: 1,
            status: "等待中".into(),
            done: false,
            failed: false,
            show_popup,
        },
        TransferEvent::WaitingForPhone => TransferSnapshot {
            direction: direction.into(),
            filename: "等待对端确认接收…".into(),
            transferred: 0,
            total: 1,
            status: "等待确认".into(),
            done: false,
            failed: false,
            show_popup,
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
            show_popup,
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
            status: format!("正在传输 ({file_index}/{file_count})"),
            done: false,
            failed: false,
            show_popup,
        },
        TransferEvent::FileComplete(f) => TransferSnapshot {
            direction: direction.into(),
            filename: f.info.name.clone(),
            transferred: f.info.size,
            total: f.info.size.max(1),
            status: "文件已完成".into(),
            done: false,
            failed: false,
            show_popup,
        },
        TransferEvent::Complete(s) => TransferSnapshot {
            direction: direction.into(),
            filename: format!("已完成 {} 个文件", s.files.len()),
            transferred: s.bytes,
            total: s.bytes.max(1),
            status: "传输完成".into(),
            done: true,
            failed: false,
            show_popup,
        },
        TransferEvent::Cancelled => TransferSnapshot {
            direction: direction.into(),
            filename: "已取消".into(),
            transferred: 0,
            total: 1,
            status: "已取消".into(),
            done: true,
            failed: true,
            show_popup,
        },
        TransferEvent::Failed(e) => TransferSnapshot {
            direction: direction.into(),
            filename: "传输失败".into(),
            transferred: 0,
            total: 1,
            status: e.clone(),
            done: true,
            failed: true,
            show_popup,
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

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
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
    files.sort_by_key(|a| std::cmp::Reverse(a.2));
    let mut total_bytes: u64 = 0;
    for (idx, (path, size, mtime)) in files.into_iter().enumerate() {
        if idx >= 20 || total_bytes + size > 32 * 1024 * 1024 || mtime < cutoff {
            let _ = std::fs::remove_file(path);
        } else {
            total_bytes = total_bytes.saturating_add(size);
        }
    }
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetClipboardSequenceNumber() -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_send_paths_recursively_collects_regular_files() {
        let root = std::env::temp_dir().join(format!("mh-expand-{}", uuid::Uuid::new_v4()));
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let f1 = root.join("a.txt");
        let f2 = sub.join("b.txt");
        std::fs::write(&f1, b"1").unwrap();
        std::fs::write(&f2, b"22").unwrap();
        let expanded = expand_send_paths(vec![root.clone()]);
        assert_eq!(expanded.len(), 2);
        assert!(expanded.contains(&f1));
        assert!(expanded.contains(&f2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clip_text_preview_caps_lines_and_reports_count() {
        let (preview, meta) = clip_text_preview("line1\nline2\nline3\nline4");
        assert!(preview.contains("line1\nline2\nline3…"));
        assert!(!preview.contains("line4"));
        assert!(meta.contains("4 行"));
    }
}
