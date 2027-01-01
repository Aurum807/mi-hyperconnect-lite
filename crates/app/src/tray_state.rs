//! Platform-independent tray menu state, device deduplication, phone-only
//! mirror filtering, duplicate-name disambiguation, and extensible module gating.
use mi_core::{
    AppConfig,
    config::{TrayCustomAction, TrayOpenMode, is_phone_device_type},
    discovery::DeviceEndpoint,
    modules::{MODULE_ID_MIRROR, ModuleStatus, inspect_module},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    time::{Duration, Instant},
};

pub type PeerKey = (Ipv4Addr, u16);

const DISCONNECTED_RETENTION: Duration = Duration::from_secs(120);

/// Subpage target when opening the Settings window directly from the tray menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayHubPage {
    Mirror,
    #[allow(dead_code)]
    Modules,
    #[allow(dead_code)]
    TrayMenu,
}

/// High-level action emitted by tray icon clicks or tray menu items.
#[derive(Clone, Debug)]
pub enum TrayAction {
    ShowSend,
    ShowHub,
    ShowHubSubPage(TrayHubPage),
    SelectMirrorDevice(DeviceEndpoint),
    StopMirror,
    RefreshDevices,
    ToggleQuickAction(TrayCustomAction),
    TriggerExtension {
        id: String,
        device: Option<DeviceEndpoint>,
    },
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    SystemPowerEvent {
        resumed: bool,
    },
    Quit,
}

/// Unified state shown for each phone entry in the tray Mirror submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrayDeviceState {
    Mirroring,
    MirrorConnecting,
    Connected,
    Connecting,
    Discovered,
    Disconnected,
}

impl TrayDeviceState {
    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Mirroring => "投屏中 · 点击激活窗口",
            Self::MirrorConnecting => "正在启动投屏…",
            Self::Connected => "已连接 · 点击启动投屏",
            Self::Connecting => "正在连接…",
            Self::Discovered => "已发现 · 点击连接并投屏",
            Self::Disconnected => "已断开 · 点击重连并投屏",
        }
    }
}

/// Normalized mirror-capable phone entry rendered in the tray submenu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMirrorDevice {
    pub stable_key: String,
    pub display_name: String,
    pub raw_name: String,
    pub endpoint: DeviceEndpoint,
    pub state: TrayDeviceState,
}

/// Dynamic availability of the `mi-mirror` module for the tray root menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayMirrorCapability {
    Hidden,
    NeedsDependencies {
        missing_count: usize,
        total_count: usize,
    },
    Ready {
        version: String,
    },
}

impl TrayMirrorCapability {
    pub fn is_visible(&self) -> bool {
        !matches!(self, Self::Hidden)
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

/// Extensible capability record tracked for optional modules (`mi-mirror`, `mi-camera`, `mi-notify`, `mi-ble`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionQuickState {
    pub id: &'static str,
    pub installed: bool,
    pub ready: bool,
    pub incompatible: bool,
    pub active: bool,
    pub active_device: Option<String>,
}

/// Resolved customizable root menu entry (already filtered by module readiness).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayQuickItem {
    pub action: TrayCustomAction,
    pub label: String,
    pub checked: Option<bool>,
    pub active_hint: Option<String>,
}

/// Immutable snapshot handed to Windows custom tray popup and Linux native menu.
#[derive(Clone, Debug)]
pub struct TrayMenuSnapshot {
    pub show_tray_icon: bool,
    pub open_mode: TrayOpenMode,
    pub mirror_capability: TrayMirrorCapability,
    pub mirror_active: bool,
    #[allow(dead_code)]
    pub mirror_connecting: bool,
    #[allow(dead_code)]
    pub mirror_device_key: Option<String>,
    pub mirror_device_name: Option<String>,
    pub mirror_devices: Vec<TrayMirrorDevice>,
    pub custom_slots: [TrayCustomAction; 2],
    pub high_speed_transfer: bool,
    pub auto_start: bool,
    pub clipboard_sync_enabled: bool,
    pub auto_accept_incoming: bool,
    pub extensions: BTreeMap<String, ExtensionQuickState>,
}

impl Default for TrayMenuSnapshot {
    fn default() -> Self {
        Self {
            show_tray_icon: true,
            open_mode: TrayOpenMode::DoubleClick,
            mirror_capability: TrayMirrorCapability::Hidden,
            mirror_active: false,
            mirror_connecting: false,
            mirror_device_key: None,
            mirror_device_name: None,
            mirror_devices: Vec::new(),
            custom_slots: [TrayCustomAction::None, TrayCustomAction::None],
            high_speed_transfer: false,
            auto_start: true,
            clipboard_sync_enabled: true,
            auto_accept_incoming: false,
            extensions: BTreeMap::new(),
        }
    }
}

impl TrayMenuSnapshot {
    /// Returns the active customizable root menu entries (0..=2), hiding `None`
    /// and hiding any extension-backed action whose module is not installed & ready.
    pub fn resolved_custom_items(&self) -> Vec<TrayQuickItem> {
        let mut out = Vec::with_capacity(2);
        let mut seen = BTreeSet::new();
        for &action in &self.custom_slots {
            if action == TrayCustomAction::None {
                continue;
            }
            if !seen.insert(action) {
                continue;
            }
            if let Some(mod_id) = action.required_module_id() {
                let ext = self.extensions.get(mod_id);
                if !ext.is_some_and(|e| e.ready) {
                    continue;
                }
                let active_hint = ext.and_then(|e| {
                    if e.active {
                        Some(
                            e.active_device
                                .clone()
                                .unwrap_or_else(|| "运行中".to_owned()),
                        )
                    } else {
                        None
                    }
                });
                out.push(TrayQuickItem {
                    action,
                    label: action.short_label().to_owned(),
                    checked: Some(ext.is_some_and(|e| e.active)),
                    active_hint,
                });
                continue;
            }
            let checked = match action {
                TrayCustomAction::HighSpeedTransfer => Some(self.high_speed_transfer),
                TrayCustomAction::AutoStart => Some(self.auto_start),
                TrayCustomAction::ClipboardSync => Some(self.clipboard_sync_enabled),
                TrayCustomAction::AutoAcceptIncoming => Some(self.auto_accept_incoming),
                TrayCustomAction::RefreshDevices => None,
                _ => None,
            };
            out.push(TrayQuickItem {
                action,
                label: action.short_label().to_owned(),
                checked,
                active_hint: None,
            });
        }
        out
    }
}

/// Computes a stable per-device identifier surviving DHCP IP changes and
/// distinguishing two phones that share the same custom display name.
pub fn stable_device_key(ep: &DeviceEndpoint) -> String {
    let inst = ep.instance.trim();
    if !inst.is_empty()
        && !inst.starts_with("lan-in:")
        && !inst.starts_with("ble-in:")
        && !inst.starts_with("rfcomm:")
    {
        inst.to_ascii_lowercase()
    } else {
        format!("{}:{}", ep.ip, ep.port)
    }
}

fn short_disambiguator(stable_key: &str) -> String {
    let alnum: String = stable_key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if alnum.len() <= 4 {
        alnum.to_ascii_uppercase()
    } else {
        alnum[alnum.len() - 4..].to_ascii_uppercase()
    }
}

fn map_mirror_capability(status: &ModuleStatus) -> TrayMirrorCapability {
    match status {
        ModuleStatus::Ready { version, .. } => TrayMirrorCapability::Ready {
            version: version.clone(),
        },
        ModuleStatus::NeedsOfficialDeps {
            missing_count,
            total_count,
            ..
        } => TrayMirrorCapability::NeedsDependencies {
            missing_count: *missing_count,
            total_count: *total_count,
        },
        ModuleStatus::NotInstalled | ModuleStatus::Incompatible { .. } => {
            TrayMirrorCapability::Hidden
        }
    }
}

fn map_ext_quick_state(
    id: &'static str,
    status: &ModuleStatus,
    active_device: Option<String>,
    active: bool,
) -> ExtensionQuickState {
    match status {
        ModuleStatus::Ready { .. } => ExtensionQuickState {
            id,
            installed: true,
            ready: true,
            incompatible: false,
            active,
            active_device,
        },
        ModuleStatus::NeedsOfficialDeps { .. } => ExtensionQuickState {
            id,
            installed: true,
            ready: false,
            incompatible: false,
            active,
            active_device,
        },
        ModuleStatus::Incompatible { .. } => ExtensionQuickState {
            id,
            installed: true,
            ready: false,
            incompatible: true,
            active: false,
            active_device: None,
        },
        ModuleStatus::NotInstalled => ExtensionQuickState {
            id,
            installed: false,
            ready: false,
            incompatible: false,
            active: false,
            active_device: None,
        },
    }
}

/// Stateful tracker consolidating discovery, connection, mirror, extension,
/// and config events into consistent `TrayMenuSnapshot` values.
pub struct TrayStateTracker {
    profile: mi_core::DeviceProfile,
    show_tray_icon: bool,
    open_mode: TrayOpenMode,
    custom_slots: [TrayCustomAction; 2],
    high_speed_transfer: bool,
    auto_start: bool,
    clipboard_sync_enabled: bool,
    auto_accept_incoming: bool,
    devices: Vec<DeviceEndpoint>,
    connected_peers: BTreeSet<PeerKey>,
    connecting_peers: BTreeSet<PeerKey>,
    /// Recently seen connected phones remembered briefly after disconnect so the
    /// tray submenu can clearly distinguish `Disconnected` from `Discovered`.
    known_phones: BTreeMap<String, (DeviceEndpoint, Instant)>,
    mirror_active: bool,
    mirror_connecting: bool,
    mirror_device_key: Option<String>,
    mirror_device_name: Option<String>,
    module_statuses: BTreeMap<&'static str, ModuleStatus>,
    active_extensions: BTreeMap<String, Option<String>>,
}

impl TrayStateTracker {
    pub fn from_config(cfg: &AppConfig) -> Self {
        let mut tracker = Self {
            profile: mi_core::DeviceProfile::Pc,
            show_tray_icon: cfg.show_tray_icon,
            open_mode: cfg.tray_open_mode,
            custom_slots: mi_core::config::sanitize_tray_custom_slots(cfg.tray_custom_slots),
            high_speed_transfer: cfg.high_speed_transfer,
            auto_start: cfg.auto_start,
            clipboard_sync_enabled: cfg.clipboard_sync_enabled,
            auto_accept_incoming: cfg.auto_accept_incoming,
            devices: Vec::new(),
            connected_peers: BTreeSet::new(),
            connecting_peers: BTreeSet::new(),
            known_phones: BTreeMap::new(),
            mirror_active: false,
            mirror_connecting: false,
            mirror_device_key: None,
            mirror_device_name: None,
            module_statuses: BTreeMap::new(),
            active_extensions: BTreeMap::new(),
        };
        tracker.refresh_modules();
        tracker
    }

    pub fn set_profile(&mut self, profile: mi_core::DeviceProfile) {
        self.profile = profile;
    }

    pub fn apply_config(&mut self, cfg: &AppConfig) {
        self.show_tray_icon = cfg.show_tray_icon;
        self.open_mode = cfg.tray_open_mode;
        self.custom_slots = mi_core::config::sanitize_tray_custom_slots(cfg.tray_custom_slots);
        self.high_speed_transfer = cfg.high_speed_transfer;
        self.auto_start = cfg.auto_start;
        self.clipboard_sync_enabled = cfg.clipboard_sync_enabled;
        self.auto_accept_incoming = cfg.auto_accept_incoming;
    }

    pub fn refresh_modules(&mut self) {
        for id in [MODULE_ID_MIRROR, "mi-camera", "mi-notify", "mi-ble"] {
            self.module_statuses.insert(id, inspect_module(id));
        }
    }

    /// Directly injects module statuses (for deterministic unit tests).
    #[cfg(test)]
    pub fn set_module_status_for_test(&mut self, id: &'static str, status: ModuleStatus) {
        self.module_statuses.insert(id, status);
    }

    pub fn set_devices(&mut self, devices: Vec<DeviceEndpoint>) {
        let now = Instant::now();
        for ep in &devices {
            if is_phone_device_type(ep.device_type) {
                let key = stable_device_key(ep);
                if self.connected_peers.contains(&(ep.ip, ep.port)) {
                    self.known_phones.insert(key, (ep.clone(), now));
                }
            }
        }
        self.devices = devices;
        self.known_phones
            .retain(|_, (_, seen)| now.saturating_duration_since(*seen) < DISCONNECTED_RETENTION);
    }

    pub fn set_connected_peers(&mut self, peers: Vec<PeerKey>) {
        let now = Instant::now();
        let next_set: BTreeSet<PeerKey> = peers.into_iter().collect();
        for ep in &self.devices {
            if is_phone_device_type(ep.device_type) {
                let key = (ep.ip, ep.port);
                if next_set.contains(&key) || self.connected_peers.contains(&key) {
                    self.known_phones
                        .insert(stable_device_key(ep), (ep.clone(), now));
                }
            }
        }
        self.connected_peers = next_set;
    }

    pub fn set_connecting_peers(&mut self, peers: Vec<PeerKey>) {
        self.connecting_peers = peers.into_iter().collect();
    }

    pub fn set_mirror_state(
        &mut self,
        active: bool,
        connecting: bool,
        device_key: Option<String>,
        device_name: Option<String>,
    ) {
        self.mirror_active = active;
        self.mirror_connecting = connecting;
        self.mirror_device_key = device_key;
        self.mirror_device_name = device_name;
    }

    pub fn set_extension_state(&mut self, id: String, active: bool, device_name: Option<String>) {
        if active {
            self.active_extensions.insert(id, device_name);
        } else {
            self.active_extensions.remove(&id);
        }
    }

    pub fn build_snapshot(&self) -> TrayMenuSnapshot {
        let mirror_status = self
            .module_statuses
            .get(MODULE_ID_MIRROR)
            .cloned()
            .unwrap_or(ModuleStatus::NotInstalled);
        let mirror_capability = map_mirror_capability(&mirror_status);

        let mut extensions = BTreeMap::new();
        for id in [MODULE_ID_MIRROR, "mi-camera", "mi-notify", "mi-ble"] {
            let status = self
                .module_statuses
                .get(id)
                .cloned()
                .unwrap_or(ModuleStatus::NotInstalled);
            let (active, active_device) = if id == MODULE_ID_MIRROR {
                (self.mirror_active, self.mirror_device_name.clone())
            } else {
                match self.active_extensions.get(id) {
                    Some(dev) => (true, dev.clone()),
                    None => (false, None),
                }
            };
            extensions.insert(
                id.to_owned(),
                map_ext_quick_state(id, &status, active_device, active),
            );
        }

        let mirror_devices = self.build_mirror_devices();
        TrayMenuSnapshot {
            show_tray_icon: self.show_tray_icon,
            open_mode: self.open_mode,
            mirror_capability,
            mirror_active: self.mirror_active,
            mirror_connecting: self.mirror_connecting,
            mirror_device_key: self.mirror_device_key.clone(),
            mirror_device_name: self.mirror_device_name.clone(),
            mirror_devices,
            custom_slots: self.custom_slots.map(|action| {
                if self.profile == mi_core::DeviceProfile::OtherPc
                    && action == TrayCustomAction::HighSpeedTransfer
                {
                    TrayCustomAction::None
                } else {
                    action
                }
            }),
            high_speed_transfer: self.profile == mi_core::DeviceProfile::Pc
                && self.high_speed_transfer,
            auto_start: self.auto_start,
            clipboard_sync_enabled: self.clipboard_sync_enabled,
            auto_accept_incoming: self.auto_accept_incoming,
            extensions,
        }
    }

    fn classify_device_state(
        &self,
        stable_key: &str,
        ep: &DeviceEndpoint,
        is_known_disconnected: bool,
    ) -> TrayDeviceState {
        let is_target_mirror = self
            .mirror_device_key
            .as_deref()
            .is_some_and(|k| k == stable_key)
            || (self.mirror_device_key.is_none()
                && self
                    .mirror_device_name
                    .as_deref()
                    .is_some_and(|n| n == ep.name));
        if self.mirror_active && is_target_mirror {
            return TrayDeviceState::Mirroring;
        }
        if self.mirror_connecting && is_target_mirror {
            return TrayDeviceState::MirrorConnecting;
        }
        let pk = (ep.ip, ep.port);
        if self.connected_peers.contains(&pk) {
            TrayDeviceState::Connected
        } else if self.connecting_peers.contains(&pk) {
            TrayDeviceState::Connecting
        } else if is_known_disconnected {
            TrayDeviceState::Disconnected
        } else {
            TrayDeviceState::Discovered
        }
    }

    fn build_mirror_devices(&self) -> Vec<TrayMirrorDevice> {
        let now = Instant::now();
        // Deduplicate multiple network addresses for the same stable device identity,
        // preferring the highest-priority state (Mirroring > MirrorConnecting > Connected > Connecting > Discovered).
        let mut by_key: BTreeMap<String, (DeviceEndpoint, TrayDeviceState)> = BTreeMap::new();

        for ep in &self.devices {
            if !is_phone_device_type(ep.device_type) {
                continue;
            }
            let key = stable_device_key(ep);
            let state = self.classify_device_state(&key, ep, false);
            match by_key.get(&key) {
                Some((_, existing_state)) if *existing_state <= state => {}
                _ => {
                    by_key.insert(key, (ep.clone(), state));
                }
            }
        }

        // Include recently disconnected known phones so users can see disconnect state
        // and trigger one-click reconnect + mirror from the tray submenu.
        for (key, (ep, seen)) in &self.known_phones {
            if now.saturating_duration_since(*seen) >= DISCONNECTED_RETENTION {
                continue;
            }
            if by_key.contains_key(key) {
                continue;
            }
            let state = self.classify_device_state(key, ep, true);
            by_key.insert(key.clone(), (ep.clone(), state));
        }

        // Detect duplicate trimmed names to append unambiguous short suffixes.
        let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
        for (ep, _) in by_key.values() {
            let trimmed = ep.name.trim();
            let norm = if trimmed.is_empty() {
                "小米手机".to_owned()
            } else {
                trimmed.to_owned()
            };
            *name_counts.entry(norm).or_insert(0) += 1;
        }

        let mut list: Vec<TrayMirrorDevice> = by_key
            .into_iter()
            .map(|(stable_key, (endpoint, state))| {
                let raw_name = if endpoint.name.trim().is_empty() {
                    "小米手机".to_owned()
                } else {
                    endpoint.name.trim().to_owned()
                };
                let display_name = if name_counts.get(&raw_name).copied().unwrap_or(0) > 1 {
                    format!("{raw_name} ({})", short_disambiguator(&stable_key))
                } else {
                    raw_name.clone()
                };
                TrayMirrorDevice {
                    stable_key,
                    display_name,
                    raw_name,
                    endpoint,
                    state,
                }
            })
            .collect();

        list.sort_by(|a, b| {
            a.state
                .cmp(&b.state)
                .then_with(|| a.display_name.cmp(&b.display_name))
                .then_with(|| a.stable_key.cmp(&b.stable_key))
        });
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn phone(ip: &str, port: u16, name: &str, instance: &str) -> DeviceEndpoint {
        DeviceEndpoint {
            local_ip: Ipv4Addr::new(192, 168, 1, 10),
            ip: ip.parse().unwrap(),
            port,
            name: name.into(),
            device_type: 1,
            instance: instance.into(),
        }
    }

    fn tablet(ip: &str, port: u16, name: &str, instance: &str) -> DeviceEndpoint {
        DeviceEndpoint {
            local_ip: Ipv4Addr::new(192, 168, 1, 10),
            ip: ip.parse().unwrap(),
            port,
            name: name.into(),
            device_type: 2,
            instance: instance.into(),
        }
    }

    fn pc(ip: &str, port: u16, name: &str, instance: &str) -> DeviceEndpoint {
        DeviceEndpoint {
            local_ip: Ipv4Addr::new(192, 168, 1, 10),
            ip: ip.parse().unwrap(),
            port,
            name: name.into(),
            device_type: 4,
            instance: instance.into(),
        }
    }

    fn ready_status(version: &str) -> ModuleStatus {
        ModuleStatus::Ready {
            version: version.into(),
            entry_path: PathBuf::from("entry.exe"),
            extractor_path: None,
            manifest_path: PathBuf::from("module-manifest.json"),
            install_dir: PathBuf::from("."),
            runtime_dir: PathBuf::from("."),
            official_note: String::new(),
            managed: true,
            can_rollback: false,
        }
    }

    #[test]
    fn zero_devices_and_module_visibility_gating() {
        let mut tracker = TrayStateTracker::from_config(&AppConfig::default());
        tracker.set_module_status_for_test(MODULE_ID_MIRROR, ModuleStatus::NotInstalled);
        let snap = tracker.build_snapshot();
        assert!(!snap.mirror_capability.is_visible());
        assert!(snap.mirror_devices.is_empty());

        tracker.set_module_status_for_test(
            MODULE_ID_MIRROR,
            ModuleStatus::Incompatible {
                version: "0.9.0".into(),
                reason: "incompatible".into(),
                install_dir: PathBuf::from("."),
                managed: true,
                can_rollback: false,
            },
        );
        assert!(!tracker.build_snapshot().mirror_capability.is_visible());

        tracker.set_module_status_for_test(
            MODULE_ID_MIRROR,
            ModuleStatus::NeedsOfficialDeps {
                version: "1.0.2".into(),
                entry_path: PathBuf::from("mi-mirror.exe"),
                extractor_path: None,
                manifest_path: PathBuf::from("m.json"),
                install_dir: PathBuf::from("."),
                runtime_dir: PathBuf::from("."),
                missing_count: 2,
                total_count: 15,
                managed: true,
                can_rollback: false,
            },
        );
        let needs = tracker.build_snapshot().mirror_capability;
        assert!(needs.is_visible());
        assert!(!needs.is_ready());

        tracker.set_module_status_for_test(MODULE_ID_MIRROR, ready_status("1.0.2"));
        assert!(tracker.build_snapshot().mirror_capability.is_ready());
    }

    #[test]
    fn filters_tablets_and_pcs_dedupes_multi_ip_and_disambiguates_duplicate_names() {
        let mut tracker = TrayStateTracker::from_config(&AppConfig::default());
        tracker.set_module_status_for_test(MODULE_ID_MIRROR, ready_status("1.0.2"));

        let p1_lan = phone("192.168.1.20", 50001, "Xiaomi 15", "peer-aaaa1111");
        let p1_wifi2 = phone("192.168.1.21", 50001, "Xiaomi 15", "peer-aaaa1111");
        let p2 = phone("192.168.1.30", 50002, "Xiaomi 15", "peer-bbbb2222");
        let pad = tablet("192.168.1.40", 50003, "Xiaomi Pad 7", "pad-1111");
        let other_pc = pc("192.168.1.50", 50004, "Office PC", "pc-1111");

        tracker.set_connected_peers(vec![(p1_wifi2.ip, p1_wifi2.port)]);
        tracker.set_devices(vec![p1_lan, p1_wifi2.clone(), p2, pad, other_pc]);

        let snap = tracker.build_snapshot();
        assert_eq!(
            snap.mirror_devices.len(),
            2,
            "tablets/PCs and duplicate IP must be filtered"
        );
        // Connected endpoint wins dedupe for peer-aaaa1111 and sorts first.
        assert_eq!(snap.mirror_devices[0].endpoint.ip, p1_wifi2.ip);
        assert_eq!(snap.mirror_devices[0].state, TrayDeviceState::Connected);
        assert_eq!(snap.mirror_devices[0].display_name, "Xiaomi 15 (1111)");
        assert_eq!(snap.mirror_devices[1].state, TrayDeviceState::Discovered);
        assert_eq!(snap.mirror_devices[1].display_name, "Xiaomi 15 (2222)");
    }

    #[test]
    fn handles_disconnect_reconnect_and_mirroring_states() {
        let mut tracker = TrayStateTracker::from_config(&AppConfig::default());
        tracker.set_module_status_for_test(MODULE_ID_MIRROR, ready_status("1.0.2"));
        let p1 = phone("192.168.1.20", 50001, "我的手机", "inst-phone-1");

        tracker.set_devices(vec![p1.clone()]);
        tracker.set_connected_peers(vec![(p1.ip, p1.port)]);
        tracker.set_mirror_state(
            true,
            false,
            Some("inst-phone-1".into()),
            Some("我的手机".into()),
        );
        let s1 = tracker.build_snapshot();
        assert_eq!(s1.mirror_devices[0].state, TrayDeviceState::Mirroring);

        // Device disconnects and temporarily vanishes from mDNS.
        tracker.set_mirror_state(false, false, None, None);
        tracker.set_connected_peers(vec![]);
        tracker.set_devices(vec![]);
        let s2 = tracker.build_snapshot();
        assert_eq!(s2.mirror_devices.len(), 1);
        assert_eq!(s2.mirror_devices[0].state, TrayDeviceState::Disconnected);

        // Device reconnects.
        tracker.set_devices(vec![p1.clone()]);
        tracker.set_connected_peers(vec![(p1.ip, p1.port)]);
        let s3 = tracker.build_snapshot();
        assert_eq!(s3.mirror_devices.len(), 1);
        assert_eq!(s3.mirror_devices[0].state, TrayDeviceState::Connected);
    }

    #[test]
    fn lan_profile_masks_only_the_direct_transfer_shortcut() {
        let cfg = AppConfig {
            tray_custom_slots: [
                TrayCustomAction::HighSpeedTransfer,
                TrayCustomAction::ClipboardSync,
            ],
            high_speed_transfer: true,
            ..Default::default()
        };
        let mut tracker = TrayStateTracker::from_config(&cfg);
        for profile in [
            mi_core::DeviceProfile::OtherPc,
            mi_core::DeviceProfile::Pc,
            mi_core::DeviceProfile::OtherPc,
        ] {
            tracker.set_profile(profile);
            tracker.apply_config(&cfg);
            let snap = tracker.build_snapshot();
            assert_eq!(
                snap.high_speed_transfer,
                profile == mi_core::DeviceProfile::Pc
            );
            assert_eq!(
                snap.custom_slots[0] == TrayCustomAction::HighSpeedTransfer,
                profile == mi_core::DeviceProfile::Pc
            );
            assert_eq!(snap.custom_slots[1], TrayCustomAction::ClipboardSync);
        }
    }

    #[test]
    fn custom_slots_gate_extension_items_by_install_readiness() {
        let cfg = AppConfig {
            tray_custom_slots: [TrayCustomAction::PhoneNotify, TrayCustomAction::AutoStart],
            ..AppConfig::default()
        };
        let mut tracker = TrayStateTracker::from_config(&cfg);
        tracker.set_module_status_for_test("mi-notify", ModuleStatus::NotInstalled);

        let items = tracker.build_snapshot().resolved_custom_items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].action, TrayCustomAction::AutoStart);
        assert_eq!(items[0].checked, Some(true));

        tracker.set_module_status_for_test("mi-notify", ready_status("0.2.1"));
        tracker.set_extension_state("mi-notify".into(), true, Some("Xiaomi 15".into()));
        let items2 = tracker.build_snapshot().resolved_custom_items();
        assert_eq!(items2.len(), 2);
        assert_eq!(items2[0].action, TrayCustomAction::PhoneNotify);
        assert_eq!(items2[0].active_hint.as_deref(), Some("Xiaomi 15"));
    }
}
