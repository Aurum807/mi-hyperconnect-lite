//! Native Windows Wi-Fi Direct GC (SoftAP client) joiner for inbound MiShare transfers.
//!
//! HyperOS (CN) phones insist on upgrading `pcmanager:miLyraShareTransfer` to `MEDIUM_P2P` (32):
//! the phone starts a regular 5 GHz WPA2-PSK SoftAP (`DIRECT-...`) and sends credentials in
//! `LinkUpgradeFrame::ServerAvailable`. On Windows PCs with a Wi-Fi adapter, this module joins
//! that SoftAP temporarily via native `wlanapi.dll` (with hidden `netsh wlan` fallback), runs the
//! secondary KCP link pinned to the `192.168.49.x` interface (never dropping wired Ethernet), and
//! removes the profile + restores the previous WLAN SSID once the direct link ends.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

static P2P_ACTIVE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Returns `true` while an inbound P2P SoftAP join, active direct transfer, or
/// WLAN profile restore is in progress so network-change handlers do not tear down sessions.
pub fn is_p2p_busy() -> bool {
    P2P_ACTIVE_COUNT.load(Ordering::Acquire) > 0
}

#[cfg(target_os = "windows")]
struct P2pBusyGuard;

#[cfg(target_os = "windows")]
impl P2pBusyGuard {
    fn enter() -> Self {
        P2P_ACTIVE_COUNT.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

#[cfg(target_os = "windows")]
impl Drop for P2pBusyGuard {
    fn drop(&mut self) {
        P2P_ACTIVE_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Debug)]
pub struct WlanAdapterInfo {
    pub interface_name: String,
    pub mac_address: String,
    pub connected_ssid: Option<String>,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::WlanAdapterInfo;
    use crate::{
        Result,
        common::write_private_file_sync,
        protocol::messages::upgrade::{self, UpgradeOffer},
        session::{LinkKind, Session, SessionEvent, SessionState, UpgradePhysicalParams},
        transport::{lan::PhysicalIo, link::MEDIUM_P2P, net_bypass},
    };
    use anyhow::{Context, bail, ensure};
    use std::{
        net::{Ipv4Addr, SocketAddr},
        os::windows::process::CommandExt,
        path::PathBuf,
        process::Command,
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::sync::broadcast;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const JOIN_TIMEOUT: Duration = Duration::from_secs(14);
    const WLAN_PROFILE_USER: u32 = 2;
    const WLAN_INTF_OPCODE_CURRENT_CONNECTION: u32 = 7;
    const WLAN_INTERFACE_STATE_CONNECTED: u32 = 1;
    const WLAN_CONNECTION_MODE_PROFILE: u32 = 0;
    const DOT11_BSS_TYPE_INFRASTRUCTURE: u32 = 1;
    const P2P_PROFILE_PREFIX: &str = "MiHC-P2P-";
    const TEMP_XML_PREFIX: &str = "mi-p2p-";
    const TEMP_XML_MAX_AGE: Duration = Duration::from_secs(300);

    #[derive(serde::Serialize, serde::Deserialize)]
    struct P2pRestoreState {
        profile_name: String,
        prev_profile_name: Option<String>,
        iface: String,
        #[serde(default)]
        owner_pid: u32,
    }

    pub(super) fn should_skip_restore_cleanup(
        owner_pid: Option<u32>,
        self_pid: u32,
        is_alive: impl Fn(u32) -> bool,
    ) -> bool {
        matches!(owner_pid, Some(pid) if pid != 0 && pid != self_pid && is_alive(pid))
    }

    pub(super) fn is_process_alive(pid: u32) -> bool {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_ACCESS_DENIED: u32 = 5;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> isize;
            fn GetExitCodeProcess(process: isize, exit_code: *mut u32) -> i32;
            fn GetLastError() -> u32;
            fn CloseHandle(h_object: isize) -> i32;
        }

        if pid == 0 {
            return false;
        }
        // SAFETY: `OpenProcess` takes plain scalars; any returned handle is closed below.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle == 0 {
            // Conservatively treat access-denied PIDs as alive to avoid interrupting another process.
            // SAFETY: `GetLastError` reads the calling thread's error slot with no preconditions.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        let mut exit_code: u32 = 0;
        // SAFETY: `handle` is open and `exit_code` points to valid writable stack storage.
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        // SAFETY: `handle` was acquired above and is closed once.
        unsafe {
            let _ = CloseHandle(handle);
        }
        ok != 0 && exit_code == STILL_ACTIVE
    }

    fn restore_state_path() -> PathBuf {
        crate::paths::data_dir().join("p2p_restore.json")
    }

    fn p2p_profile_name(ssid: &str) -> String {
        format!("{P2P_PROFILE_PREFIX}{ssid}")
    }

    fn save_restore_state(state: &P2pRestoreState) {
        if let Ok(json) = serde_json::to_vec(state) {
            crate::warn_on_err!(
                write_private_file_sync(&restore_state_path(), &json),
                "[p2p] save restore state failed"
            );
        }
    }

    fn clear_restore_state() {
        let path = restore_state_path();
        if path.exists()
            && let Err(err) = std::fs::remove_file(&path)
        {
            tracing::debug!("[p2p] remove restore state {}: {err}", path.display());
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WlanInterfaceInfo {
        guid: Guid,
        description: [u16; 256],
        state: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WlanInterfaceInfoList {
        num_items: u32,
        index: u32,
        items: [WlanInterfaceInfo; 1],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WlanProfileInfo {
        profile_name: [u16; 256],
        flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WlanProfileInfoList {
        num_items: u32,
        index: u32,
        items: [WlanProfileInfo; 1],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WlanConnectionParameters {
        mode: u32,
        profile: *const u16,
        dot11_ssid: *const core::ffi::c_void,
        desired_bssid_list: *const core::ffi::c_void,
        bss_type: u32,
        flags: u32,
    }

    #[link(name = "wlanapi")]
    unsafe extern "system" {
        fn WlanOpenHandle(
            client_version: u32,
            reserved: *mut core::ffi::c_void,
            negotiated_version: *mut u32,
            client_handle: *mut isize,
        ) -> u32;
        fn WlanCloseHandle(client_handle: isize, reserved: *mut core::ffi::c_void) -> u32;
        fn WlanEnumInterfaces(
            client_handle: isize,
            reserved: *mut core::ffi::c_void,
            interface_list: *mut *mut WlanInterfaceInfoList,
        ) -> u32;
        fn WlanGetProfileList(
            client_handle: isize,
            interface_guid: *const Guid,
            reserved: *mut core::ffi::c_void,
            profile_list: *mut *mut WlanProfileInfoList,
        ) -> u32;
        fn WlanFreeMemory(memory: *mut core::ffi::c_void);
        fn WlanSetProfile(
            client_handle: isize,
            interface_guid: *const Guid,
            flags: u32,
            profile_xml: *const u16,
            all_user_profile_security: *const u16,
            overwrite: i32,
            reserved: *mut core::ffi::c_void,
            reason_code: *mut u32,
        ) -> u32;
        fn WlanConnect(
            client_handle: isize,
            interface_guid: *const Guid,
            params: *const WlanConnectionParameters,
            reserved: *mut core::ffi::c_void,
        ) -> u32;
        fn WlanDisconnect(
            client_handle: isize,
            interface_guid: *const Guid,
            reserved: *mut core::ffi::c_void,
        ) -> u32;
        fn WlanDeleteProfile(
            client_handle: isize,
            interface_guid: *const Guid,
            profile_name: *const u16,
            reserved: *mut core::ffi::c_void,
        ) -> u32;
        fn WlanQueryInterface(
            client_handle: isize,
            interface_guid: *const Guid,
            op_code: u32,
            reserved: *mut core::ffi::c_void,
            data_size: *mut u32,
            data: *mut *mut u8,
            value_type: *mut u32,
        ) -> u32;
    }

    fn wide(s: &str) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn utf16_z_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    struct WlanSession {
        handle: isize,
        guid: Guid,
    }

    impl WlanSession {
        fn open_primary() -> Option<Self> {
            let mut negotiated = 0u32;
            let mut handle = 0isize;
            // SAFETY: Out-pointers reference valid writable locals; `reserved` is null per Win32 spec.
            let rc =
                unsafe { WlanOpenHandle(2, core::ptr::null_mut(), &mut negotiated, &mut handle) };
            if rc != 0 || handle == 0 {
                return None;
            }
            let mut list_ptr: *mut WlanInterfaceInfoList = core::ptr::null_mut();
            // SAFETY: `handle` is live from `WlanOpenHandle`; `list_ptr` receives a wlanapi buffer.
            let rc = unsafe { WlanEnumInterfaces(handle, core::ptr::null_mut(), &mut list_ptr) };
            if rc != 0 || list_ptr.is_null() {
                // SAFETY: `handle` is owned by this function on error return.
                unsafe {
                    let _ = WlanCloseHandle(handle, core::ptr::null_mut());
                }
                return None;
            }
            // SAFETY: `WlanEnumInterfaces` returned success with non-null `list_ptr` containing
            // `num_items` contiguous `WlanInterfaceInfo` entries; freed via `WlanFreeMemory` below.
            let guid = unsafe {
                let count = (*list_ptr).num_items as usize;
                let base = (*list_ptr).items.as_ptr();
                let mut chosen: Option<Guid> = None;
                for idx in 0..count {
                    let item = &*base.add(idx);
                    if item.state == WLAN_INTERFACE_STATE_CONNECTED {
                        chosen = Some(item.guid);
                        break;
                    }
                    if chosen.is_none() {
                        chosen = Some(item.guid);
                    }
                }
                WlanFreeMemory(list_ptr.cast());
                chosen
            };
            let Some(guid) = guid else {
                // SAFETY: `handle` is owned by this function on error return.
                unsafe {
                    let _ = WlanCloseHandle(handle, core::ptr::null_mut());
                }
                return None;
            };
            Some(Self { handle, guid })
        }

        fn list_profiles(&self) -> Vec<String> {
            let mut list_ptr: *mut WlanProfileInfoList = core::ptr::null_mut();
            // SAFETY: `self.handle` and `self.guid` are valid; `list_ptr` receives a wlanapi buffer.
            let rc = unsafe {
                WlanGetProfileList(
                    self.handle,
                    &self.guid,
                    core::ptr::null_mut(),
                    &mut list_ptr,
                )
            };
            if rc != 0 || list_ptr.is_null() {
                return Vec::new();
            }
            // SAFETY: `list_ptr` holds `num_items` contiguous `WlanProfileInfo` structs and is
            // released via `WlanFreeMemory` before returning.
            unsafe {
                let count = (*list_ptr).num_items as usize;
                let base = (*list_ptr).items.as_ptr();
                let mut names = Vec::with_capacity(count);
                for idx in 0..count {
                    let item = &*base.add(idx);
                    let name = utf16_z_to_string(&item.profile_name);
                    if !name.is_empty() {
                        names.push(name);
                    }
                }
                WlanFreeMemory(list_ptr.cast());
                names
            }
        }

        fn current_profile_name(&self) -> Option<String> {
            let mut size = 0u32;
            let mut data: *mut u8 = core::ptr::null_mut();
            let mut vtype = 0u32;
            // SAFETY: Valid handle, guid pointer, and writable out-parameters.
            let rc = unsafe {
                WlanQueryInterface(
                    self.handle,
                    &self.guid,
                    WLAN_INTF_OPCODE_CURRENT_CONNECTION,
                    core::ptr::null_mut(),
                    &mut size,
                    &mut data,
                    &mut vtype,
                )
            };
            if rc != 0 || data.is_null() || (size as usize) < 8 + 512 {
                if !data.is_null() {
                    // SAFETY: `data` was allocated by `WlanQueryInterface`.
                    unsafe { WlanFreeMemory(data.cast()) };
                }
                return None;
            }
            // SAFETY: Checked `size >= 8 + 512`; `WLAN_CONNECTION_ATTRIBUTES` begins with
            // `WLAN_INTERFACE_STATE` (u32 at offset 0) and `strProfileName[256]` (u16 at offset 8).
            unsafe {
                let is_state = core::ptr::read_unaligned(data.cast::<u32>());
                let out = if is_state == WLAN_INTERFACE_STATE_CONNECTED {
                    let mut buf = [0u16; 256];
                    core::ptr::copy_nonoverlapping(
                        data.add(8),
                        buf.as_mut_ptr().cast::<u8>(),
                        buf.len() * 2,
                    );
                    let s = utf16_z_to_string(&buf);
                    (!s.is_empty()).then_some(s)
                } else {
                    None
                };
                WlanFreeMemory(data.cast());
                out
            }
        }

        fn set_profile(&self, xml: &str) -> std::result::Result<(), (u32, u32)> {
            let wxml = wide(xml);
            let mut reason = 0u32;
            // SAFETY: `wxml` is NUL-terminated UTF-16 and lives across the call; `reason` is writable.
            let rc = unsafe {
                WlanSetProfile(
                    self.handle,
                    &self.guid,
                    WLAN_PROFILE_USER,
                    wxml.as_ptr(),
                    core::ptr::null(),
                    1,
                    core::ptr::null_mut(),
                    &mut reason,
                )
            };
            if rc == 0 { Ok(()) } else { Err((rc, reason)) }
        }

        fn connect_profile(&self, name: &str) -> u32 {
            let wname = wide(name);
            let params = WlanConnectionParameters {
                mode: WLAN_CONNECTION_MODE_PROFILE,
                profile: wname.as_ptr(),
                dot11_ssid: core::ptr::null(),
                desired_bssid_list: core::ptr::null(),
                bss_type: DOT11_BSS_TYPE_INFRASTRUCTURE,
                flags: 0,
            };
            // SAFETY: `params` and the referenced `wname` live for the duration of `WlanConnect`.
            unsafe { WlanConnect(self.handle, &self.guid, &params, core::ptr::null_mut()) }
        }

        fn disconnect(&self) -> u32 {
            // SAFETY: `self.handle` and `self.guid` remain valid while `&self` is borrowed.
            unsafe { WlanDisconnect(self.handle, &self.guid, core::ptr::null_mut()) }
        }

        fn delete_profile(&self, name: &str) -> u32 {
            let wname = wide(name);
            // SAFETY: `wname` is NUL-terminated UTF-16 and lives across the call.
            unsafe {
                WlanDeleteProfile(
                    self.handle,
                    &self.guid,
                    wname.as_ptr(),
                    core::ptr::null_mut(),
                )
            }
        }
    }

    impl Drop for WlanSession {
        fn drop(&mut self) {
            // SAFETY: `self.handle` was returned by `WlanOpenHandle` and is closed exactly once.
            unsafe {
                let _ = WlanCloseHandle(self.handle, core::ptr::null_mut());
            }
        }
    }

    #[cfg(test)]
    pub(super) fn check_wlan_struct_sizes() {
        assert_eq!(core::mem::size_of::<Guid>(), 16);
        assert_eq!(core::mem::size_of::<WlanInterfaceInfo>(), 532);
        assert_eq!(core::mem::size_of::<WlanInterfaceInfoList>(), 540);
        assert_eq!(core::mem::size_of::<WlanProfileInfo>(), 516);
        assert_eq!(core::mem::size_of::<WlanProfileInfoList>(), 524);
        assert_eq!(core::mem::size_of::<WlanConnectionParameters>(), 40);
    }

    fn hidden_cmd(program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    fn run_netsh(args: &[&str]) -> std::io::Result<std::process::Output> {
        hidden_cmd("netsh").args(args).output()
    }

    fn read_interfaces_utf8() -> Option<String> {
        let out = hidden_cmd("cmd")
            .args(["/c", "chcp 65001 >nul && netsh wlan show interfaces"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn parse_wlan_interfaces(text: &str) -> Option<WlanAdapterInfo> {
        let mut iface: Option<String> = None;
        let mut mac: Option<String> = None;
        let mut connected = false;
        let mut ssid: Option<String> = None;
        let mut radio_hw_off = false;
        let mut radio_sw_off = false;

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if (key == "name" || key == "名称") && iface.is_none() && !val.is_empty() {
                iface = Some(val.to_string());
            } else if (key == "physical address" || key == "物理地址")
                && mac.is_none()
                && val.len() >= 17
            {
                mac = Some(val.to_ascii_lowercase());
            } else if key == "state" || key == "状态" {
                let lv = val.to_ascii_lowercase();
                if lv == "connected" || lv == "已连接" {
                    connected = true;
                }
            } else if (key == "ssid") && !val.is_empty() && connected && ssid.is_none() {
                ssid = Some(val.to_string());
            } else if (key == "hardware" || key == "硬件")
                && (val.eq_ignore_ascii_case("off") || val == "关")
            {
                radio_hw_off = true;
            } else if (key == "software" || key == "软件")
                && (val.eq_ignore_ascii_case("off") || val == "关")
            {
                radio_sw_off = true;
            }
        }

        if radio_hw_off || radio_sw_off {
            return None;
        }
        Some(WlanAdapterInfo {
            interface_name: iface?,
            mac_address: mac?,
            connected_ssid: ssid,
        })
    }

    pub fn detect_windows_wlan() -> Option<WlanAdapterInfo> {
        let text = read_interfaces_utf8()?;
        parse_wlan_interfaces(&text)
    }

    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }

    pub(super) fn build_wpa2_profile_xml(profile_name: &str, ssid: &str, password: &str) -> String {
        let escaped_profile = xml_escape(profile_name);
        let escaped_ssid = xml_escape(ssid);
        let escaped_pw = xml_escape(password);
        let hex_ssid = hex::encode_upper(ssid.as_bytes());
        format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{escaped_profile}</name>
  <SSIDConfig>
    <SSID>
      <hex>{hex_ssid}</hex>
      <name>{escaped_ssid}</name>
    </SSID>
  </SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>manual</connectionMode>
  <MSM>
    <security>
      <authEncryption>
        <authentication>WPA2PSK</authentication>
        <encryption>AES</encryption>
        <useOneX>false</useOneX>
      </authEncryption>
      <sharedKey>
        <keyType>passPhrase</keyType>
        <protected>false</protected>
        <keyMaterial>{escaped_pw}</keyMaterial>
      </sharedKey>
    </security>
  </MSM>
</WLANProfile>
"#
        )
    }

    /// Removes leftover `mi-p2p-*.xml` temp files (older than 5 min) and any orphaned
    /// `MiHC-P2P-*` WLAN profiles left behind after a crash or forced termination, restoring
    /// the prior profile only when disconnected or still attached to a `MiHC-P2P-*` profile.
    ///
    /// Must only run from the primary daemon instance (after `single_instance::acquire_daemon()`).
    /// Also skips destructive cleanup if `p2p_restore.json` records a different still-live PID.
    pub fn cleanup_stale_p2p_state() {
        let now = std::time::SystemTime::now();
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with(TEMP_XML_PREFIX) && name_str.ends_with(".xml") {
                    let path = entry.path();
                    let age = std::fs::metadata(&path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| now.duration_since(t).ok())
                        .unwrap_or_default();
                    if age < TEMP_XML_MAX_AGE {
                        continue;
                    }
                    match std::fs::remove_file(&path) {
                        Ok(()) => {
                            tracing::info!("[p2p] removed stale temp XML: {}", path.display())
                        }
                        Err(err) => tracing::warn!(
                            "[p2p] failed to remove stale temp XML {}: {err}",
                            path.display()
                        ),
                    }
                }
            }
        }

        let restore = std::fs::read(restore_state_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<P2pRestoreState>(&bytes).ok());
        if should_skip_restore_cleanup(
            restore.as_ref().map(|r| r.owner_pid),
            std::process::id(),
            is_process_alive,
        ) {
            tracing::warn!(
                "[p2p] skipping stale P2P cleanup because owner PID {:?} is still alive",
                restore.as_ref().map(|r| r.owner_pid)
            );
            return;
        }
        clear_restore_state();

        let Some(wlan) = WlanSession::open_primary() else {
            return;
        };
        let current = wlan.current_profile_name();
        let on_stale_p2p = current
            .as_deref()
            .is_some_and(|name| name.starts_with(P2P_PROFILE_PREFIX));
        if on_stale_p2p {
            let rc = wlan.disconnect();
            tracing::info!("[p2p] disconnected from stale P2P profile {current:?} (rc={rc})");
        }
        let mut removed = 0usize;
        for name in wlan.list_profiles() {
            if name.starts_with(P2P_PROFILE_PREFIX) {
                let rc = wlan.delete_profile(&name);
                if rc == 0 {
                    removed += 1;
                    tracing::info!("[p2p] deleted stale P2P WLAN profile: {name}");
                } else {
                    tracing::warn!("[p2p] failed to delete stale profile {name} (rc={rc})");
                }
            }
        }
        if (current.is_none() || on_stale_p2p)
            && let Some(prev) = restore
                .and_then(|r| r.prev_profile_name)
                .filter(|s| !s.starts_with(P2P_PROFILE_PREFIX))
        {
            let rc = wlan.connect_profile(&prev);
            tracing::info!(
                "[p2p] restored previous WLAN profile after crash recovery: {prev} (rc={rc})"
            );
        } else if removed > 0 {
            tracing::info!("[p2p] startup cleanup removed {removed} stale P2P WLAN profile(s)");
        }
    }

    struct P2pProfileGuard {
        iface: String,
        profile_name: String,
        prev_ssid: Option<String>,
        cleaned: bool,
    }

    impl P2pProfileGuard {
        fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;
            if let Some(wlan) = WlanSession::open_primary() {
                let d_rc = wlan.disconnect();
                let del_rc = wlan.delete_profile(&self.profile_name);
                if d_rc != 0 {
                    tracing::debug!("[p2p] WlanDisconnect rc={d_rc}");
                }
                if del_rc != 0 {
                    tracing::debug!("[p2p] WlanDeleteProfile({}) rc={del_rc}", self.profile_name);
                }
                if let Some(ref prev) = self.prev_ssid {
                    tracing::info!(
                        "[p2p] restoring previous WLAN profile on interface={} (profile={prev})",
                        self.iface
                    );
                    let c_rc = wlan.connect_profile(prev);
                    if c_rc != 0 {
                        tracing::warn!("[p2p] WlanConnect({prev}) failed rc={c_rc}");
                    }
                } else {
                    tracing::info!(
                        "[p2p] removed temporary P2P WLAN profile on interface={}",
                        self.iface
                    );
                }
                clear_restore_state();
                return;
            }
            crate::warn_on_err!(
                run_netsh(&["wlan", "disconnect", &format!("interface={}", self.iface),]),
                "[p2p] netsh wlan disconnect failed"
            );
            crate::warn_on_err!(
                run_netsh(&[
                    "wlan",
                    "delete",
                    "profile",
                    &format!("name={}", self.profile_name),
                    &format!("interface={}", self.iface),
                ]),
                "[p2p] netsh wlan delete profile failed"
            );
            if let Some(ref prev) = self.prev_ssid {
                tracing::info!(
                    "[p2p] restoring previous WLAN profile on interface={} (profile={prev})",
                    self.iface
                );
                crate::warn_on_err!(
                    run_netsh(&[
                        "wlan",
                        "connect",
                        &format!("name={prev}"),
                        &format!("interface={}", self.iface),
                    ]),
                    "[p2p] netsh wlan connect restore failed"
                );
            } else {
                tracing::info!(
                    "[p2p] removed temporary P2P WLAN profile on interface={}",
                    self.iface
                );
            }
            clear_restore_state();
        }
    }

    impl Drop for P2pProfileGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    fn find_p2p_local_ip(kcp_ip: Ipv4Addr, client_ip: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
        let ifaces = if_addrs::get_if_addrs().ok()?;
        let prefix = kcp_ip.octets();
        if let Some(exact) = client_ip {
            for i in &ifaces {
                if let std::net::IpAddr::V4(v4) = i.ip()
                    && v4 == exact
                {
                    return Some(v4);
                }
            }
        }
        for i in &ifaces {
            if let std::net::IpAddr::V4(v4) = i.ip()
                && !v4.is_loopback()
                && !v4.is_unspecified()
                && v4.octets()[..3] == prefix[..3]
            {
                return Some(v4);
            }
        }
        None
    }

    fn join_softap_blocking(
        iface: &str,
        ssid: &str,
        password: &str,
        kcp_ip: Ipv4Addr,
        client_ip: Option<Ipv4Addr>,
        deadline: Instant,
    ) -> Result<(Ipv4Addr, P2pProfileGuard)> {
        ensure!(
            !ssid.is_empty() && ssid.len() <= 32,
            "invalid P2P SSID length"
        );
        ensure!(!password.is_empty(), "empty P2P passphrase");

        let profile_name = p2p_profile_name(ssid);
        let xml = build_wpa2_profile_xml(&profile_name, ssid, password);

        // Fast native path via wlanapi.dll: zero subprocess spawns, WPA2 passphrase never touches disk!
        if let Some(wlan) = WlanSession::open_primary() {
            let prev_ssid = wlan
                .current_profile_name()
                .filter(|s| s != ssid && !s.starts_with(P2P_PROFILE_PREFIX));
            save_restore_state(&P2pRestoreState {
                profile_name: profile_name.clone(),
                prev_profile_name: prev_ssid.clone(),
                iface: iface.to_string(),
                owner_pid: std::process::id(),
            });
            match wlan.set_profile(&xml) {
                Ok(()) => {
                    let mut guard = P2pProfileGuard {
                        iface: iface.to_string(),
                        profile_name: profile_name.clone(),
                        prev_ssid,
                        cleaned: false,
                    };
                    let mut connected_issued = false;
                    let mut last_connect_try = Instant::now() - Duration::from_secs(5);
                    while Instant::now() < deadline {
                        if let Some(local_ip) = find_p2p_local_ip(kcp_ip, client_ip) {
                            tracing::info!(
                                "[p2p] joined phone GO subnet via wlanapi interface={iface} local_ip={local_ip} peer_kcp={kcp_ip}"
                            );
                            return Ok((local_ip, guard));
                        }
                        let retry_after = if connected_issued {
                            Duration::from_millis(2500)
                        } else {
                            Duration::from_millis(200)
                        };
                        if !connected_issued || last_connect_try.elapsed() >= retry_after {
                            let rc = wlan.connect_profile(&profile_name);
                            last_connect_try = Instant::now();
                            if rc == 0 {
                                connected_issued = true;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    guard.cleanup();
                    bail!(
                        "timed out waiting for DHCP address in P2P subnet {kcp_ip}/24 on {iface}"
                    );
                }
                Err((rc, reason)) => {
                    clear_restore_state();
                    tracing::warn!(
                        "[p2p] WlanSetProfile failed (code={rc} reason={reason}); falling back to netsh"
                    );
                }
            }
        }

        // Fallback if wlanapi handle could not be opened.
        let ssid_owned = ssid.to_string();
        let prev_handle = std::thread::spawn(move || {
            detect_windows_wlan()
                .and_then(|info| info.connected_ssid)
                .filter(|s| s != &ssid_owned && !s.starts_with(P2P_PROFILE_PREFIX))
        });

        let xml_path: PathBuf = std::env::temp_dir().join(format!(
            "{TEMP_XML_PREFIX}{}.xml",
            uuid::Uuid::new_v4().simple()
        ));
        write_private_file_sync(&xml_path, xml.as_bytes())
            .context("write temporary WLAN profile XML")?;

        let add_res = run_netsh(&[
            "wlan",
            "add",
            "profile",
            &format!("filename={}", xml_path.display()),
            &format!("interface={iface}"),
            "user=current",
        ]);
        let _ = std::fs::remove_file(&xml_path);
        let prev_ssid = prev_handle.join().ok().flatten();

        let add_out = add_res.context("invoke netsh wlan add profile")?;
        if !add_out.status.success() {
            bail!(
                "netsh wlan add profile failed: status={:?}",
                add_out.status.code()
            );
        }

        save_restore_state(&P2pRestoreState {
            profile_name: profile_name.clone(),
            prev_profile_name: prev_ssid.clone(),
            iface: iface.to_string(),
            owner_pid: std::process::id(),
        });

        let mut guard = P2pProfileGuard {
            iface: iface.to_string(),
            profile_name: profile_name.clone(),
            prev_ssid,
            cleaned: false,
        };

        let mut connected_issued = false;
        let mut last_connect_try = Instant::now() - Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(local_ip) = find_p2p_local_ip(kcp_ip, client_ip) {
                tracing::info!(
                    "[p2p] joined phone GO subnet on interface={iface} local_ip={local_ip} peer_kcp={kcp_ip}"
                );
                return Ok((local_ip, guard));
            }
            let retry_after = if connected_issued {
                Duration::from_millis(2500)
            } else {
                Duration::from_millis(350)
            };
            if !connected_issued || last_connect_try.elapsed() >= retry_after {
                let conn = run_netsh(&[
                    "wlan",
                    "connect",
                    &format!("name={profile_name}"),
                    &format!("interface={iface}"),
                ]);
                last_connect_try = Instant::now();
                if let Ok(out) = conn
                    && out.status.success()
                {
                    connected_issued = true;
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }

        guard.cleanup();
        bail!("timed out waiting for DHCP address in P2P subnet {kcp_ip}/24 on {iface}");
    }

    async fn handle_offer(
        session: &Session,
        full: u32,
        offer: UpgradeOffer,
        iface: String,
        own_mac: String,
        timeout: Duration,
    ) -> Result<()> {
        if !offer.medium.is_p2p() {
            return Ok(());
        }
        let busy_guard = super::P2pBusyGuard::enter();
        let deadline = Instant::now() + timeout;
        let ssid = offer.wifi.ssid.clone();
        let password = offer.wifi.password.clone();
        let kcp_ip = offer.wifi.kcp_ip;
        let kcp_port = offer.wifi.kcp_port;
        let client_ip = offer.wifi.client_ip;
        let server_id = offer.server_id.clone();

        tracing::info!(
            "[p2p] joining phone GO ssid={ssid} ch={} kcp={kcp_ip}:{kcp_port} via interface={iface}",
            offer.wifi.channel
        );

        let (local_ip, mut guard) = tokio::task::spawn_blocking(move || {
            join_softap_blocking(&iface, &ssid, &password, kcp_ip, client_ip, deadline)
        })
        .await
        .context("P2P join worker panicked")??;

        let socket = match net_bypass::bind_udp_to_local(local_ip).await {
            Ok(sock) => Arc::new(sock),
            Err(e) => {
                guard.cleanup();
                return Err(anyhow::Error::from(e).context("bind secondary P2P UDP socket"));
            }
        };
        let tunnel_port = socket.local_addr().ok().map(|a| a.port());
        let introduction = upgrade::introduction(
            session.account().short_id().as_bytes(),
            &server_id,
            &own_mac,
            offer.medium,
        );
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(4));

        if let Err(e) = session
            .upgrade_physical(UpgradePhysicalParams {
                io: PhysicalIo {
                    socket,
                    peer: SocketAddr::from((kcp_ip, kcp_port)),
                    incoming: None,
                },
                medium: MEDIUM_P2P,
                full,
                introduction,
                tunnel_port,
                local: local_ip,
                peer: kcp_ip,
                timeout: remaining,
            })
            .await
        {
            let _ = session.cancel_link_upgrade(full).await;
            guard.cleanup();
            return Err(e.context("attach secondary P2P physical link"));
        }

        tracing::info!(
            "[p2p] session={} secondary P2P link active: {local_ip} -> {kcp_ip}:{kcp_port}",
            session.log_id()
        );

        // Keep temporary WLAN association alive while secondary Direct link is active;
        // clean up and restore previous Wi-Fi once the phone tears down P2P or session closes.
        let sess_watch = session.clone();
        let mut events = session.events();
        tokio::spawn(async move {
            let mut saw_direct = sess_watch.link_kind() == Some(LinkKind::Direct);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {
                        if sess_watch.is_closed() {
                            break;
                        }
                        let kind = sess_watch.link_kind();
                        if kind == Some(LinkKind::Direct) {
                            saw_direct = true;
                        } else if saw_direct {
                            break;
                        }
                    }
                    ev = events.recv() => match ev {
                        Ok(SessionEvent::State(SessionState::Active { kind })) => {
                            if kind == LinkKind::Direct {
                                saw_direct = true;
                            } else if saw_direct {
                                break;
                            }
                        }
                        Ok(SessionEvent::Disconnected(_))
                        | Err(broadcast::error::RecvError::Closed) => break,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        _ => {}
                    }
                }
            }
            let _ = tokio::task::spawn_blocking(move || guard.cleanup()).await;
            drop(busy_guard);
        });

        Ok(())
    }

    pub fn spawn_inbound_p2p_handler(
        session: Session,
        wlan_iface: String,
        own_mac: String,
    ) -> tokio::task::JoinHandle<()> {
        let mut events = session.events();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(SessionEvent::LinkUpgrade {
                        full,
                        outgoing: false,
                        frame,
                        ..
                    }) => match UpgradeOffer::decode(&frame) {
                        Ok(Some(offer)) if offer.medium.is_p2p() => {
                            if let Err(err) = handle_offer(
                                &session,
                                full,
                                offer,
                                wlan_iface.clone(),
                                own_mac.clone(),
                                JOIN_TIMEOUT,
                            )
                            .await
                            {
                                tracing::warn!(
                                    "[p2p] session={} inbound P2P upgrade failed full={full}: {err:#}",
                                    session.log_id()
                                );
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                "[p2p] session={} failed to decode LinkUpgrade offer full={full}: {err:#}",
                                session.log_id()
                            );
                            let _ = session.cancel_link_upgrade(full).await;
                        }
                    },
                    Ok(SessionEvent::Disconnected(_))
                    | Err(broadcast::error::RecvError::Closed) => break,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    _ => {}
                }
            }
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::WlanAdapterInfo;
    use crate::session::Session;

    pub fn cleanup_stale_p2p_state() {}

    pub fn detect_windows_wlan() -> Option<WlanAdapterInfo> {
        None
    }

    pub fn spawn_inbound_p2p_handler(
        _session: Session,
        _wlan_iface: String,
        _own_mac: String,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async {})
    }
}

pub use imp::{cleanup_stale_p2p_state, detect_windows_wlan, spawn_inbound_p2p_handler};

/// Helper for tests and diagnostics.
pub const DEFAULT_P2P_JOIN_TIMEOUT: Duration = Duration::from_secs(14);

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::imp::parse_wlan_interfaces;

    #[test]
    fn parses_english_and_disconnected_wlan() {
        let sample = "\
There is 1 interface on the system:
    Name                   : WLAN
    Description            : Realtek 8852CE WiFi 6E PCI-E NIC
    Physical address       : 9C:C7:D3:86:DE:4A
    State                  : disconnected
    Radio status           : Hardware On
                             Software On
";
        let info = parse_wlan_interfaces(sample).unwrap();
        assert_eq!(info.interface_name, "WLAN");
        assert_eq!(info.mac_address, "9c:c7:d3:86:de:4a");
        assert_eq!(info.connected_ssid, None);
    }

    #[test]
    fn wlan_api_struct_layouts_match_windows_sdk() {
        super::imp::check_wlan_struct_sizes();
    }

    #[test]
    fn parses_connected_utf8_ssid() {
        let sample = "\
    名称                   : WLAN
    物理地址               : 9c:c7:d3:86:de:4a
    状态                   : 已连接
    SSID                   : 今川金
    硬件                   : 开
    软件                   : 开
";
        let info = parse_wlan_interfaces(sample).unwrap();
        assert_eq!(info.interface_name, "WLAN");
        assert_eq!(info.connected_ssid.as_deref(), Some("今川金"));
    }

    #[test]
    fn profile_xml_separates_prefixed_profile_name_from_ssid() {
        let xml = super::imp::build_wpa2_profile_xml(
            "MiHC-P2P-DIRECT-AB-1234",
            "DIRECT-AB-1234",
            "pass&word<1>",
        );
        assert!(xml.contains("<name>MiHC-P2P-DIRECT-AB-1234</name>"));
        assert!(xml.contains("<name>DIRECT-AB-1234</name>"));
        assert!(xml.contains("pass&amp;word&lt;1&gt;"));
    }

    #[test]
    fn skip_restore_cleanup_respects_live_owner_pid() {
        let me = std::process::id();
        assert!(!super::imp::should_skip_restore_cleanup(None, me, |_| true));
        assert!(!super::imp::should_skip_restore_cleanup(
            Some(0),
            me,
            |_| true
        ));
        assert!(!super::imp::should_skip_restore_cleanup(
            Some(me),
            me,
            |_| true
        ));
        assert!(super::imp::should_skip_restore_cleanup(
            Some(me + 1),
            me,
            |_| true
        ));
        assert!(!super::imp::should_skip_restore_cleanup(
            Some(me + 1),
            me,
            |_| false
        ));
        assert!(super::imp::is_process_alive(me));
    }
}
