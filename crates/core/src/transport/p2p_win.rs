//! Native Windows Wi-Fi Direct GC (SoftAP client) joiner for inbound MiShare transfers.
//!
//! HyperOS (CN) phones insist on upgrading `pcmanager:miLyraShareTransfer` to `MEDIUM_P2P` (32):
//! the phone starts a regular 5 GHz WPA2-PSK SoftAP (`DIRECT-...`) and sends credentials in
//! `LinkUpgradeFrame::ServerAvailable`. On Windows PCs with a Wi-Fi adapter, this module joins
//! that SoftAP temporarily via hidden `netsh wlan`, runs the secondary KCP link pinned to the
//! `192.168.49.x` interface (never dropping wired Ethernet), deletes the temporary XML file
//! immediately after `add profile`, and removes the profile + restores the previous WLAN SSID
//! once the direct link ends.

use crate::session::Session;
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
            } else if key == "hardware" || key == "硬件" {
                if val.eq_ignore_ascii_case("off") || val == "关" {
                    radio_hw_off = true;
                }
            } else if key == "software" || key == "软件" {
                if val.eq_ignore_ascii_case("off") || val == "关" {
                    radio_sw_off = true;
                }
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

    fn build_wpa2_profile_xml(ssid: &str, password: &str) -> String {
        let escaped_ssid = xml_escape(ssid);
        let escaped_pw = xml_escape(password);
        let hex_ssid = hex::encode_upper(ssid.as_bytes());
        format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{escaped_ssid}</name>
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

    struct P2pProfileGuard {
        iface: String,
        temp_ssid: String,
        prev_ssid: Option<String>,
        cleaned: bool,
    }

    impl P2pProfileGuard {
        fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;
            let _ = run_netsh(&[
                "wlan",
                "disconnect",
                &format!("interface={}", self.iface),
            ]);
            let _ = run_netsh(&[
                "wlan",
                "delete",
                "profile",
                &format!("name={}", self.temp_ssid),
                &format!("interface={}", self.iface),
            ]);
            if let Some(ref prev) = self.prev_ssid {
                tracing::info!(
                    "[p2p] restoring previous WLAN profile on interface={} (ssid={prev})",
                    self.iface
                );
                let _ = run_netsh(&[
                    "wlan",
                    "connect",
                    &format!("name={prev}"),
                    &format!("interface={}", self.iface),
                ]);
            } else {
                tracing::info!(
                    "[p2p] removed temporary P2P WLAN profile on interface={}",
                    self.iface
                );
            }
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
        ensure!(!ssid.is_empty() && ssid.len() <= 32, "invalid P2P SSID length");
        ensure!(!password.is_empty(), "empty P2P passphrase");

        // Query current SSID concurrently with temp XML write + `add profile` (which does not
        // alter the active association) to shave ~60-100ms off pre-transfer setup.
        let ssid_owned = ssid.to_string();
        let prev_handle = std::thread::spawn(move || {
            detect_windows_wlan()
                .and_then(|info| info.connected_ssid)
                .filter(|s| s != &ssid_owned)
        });

        let xml_path: PathBuf =
            std::env::temp_dir().join(format!("mi-p2p-{}.xml", uuid::Uuid::new_v4().simple()));
        let xml = build_wpa2_profile_xml(ssid, password);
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
        // Delete plaintext XML immediately regardless of add_profile outcome.
        let _ = std::fs::remove_file(&xml_path);

        let prev_ssid = prev_handle.join().ok().flatten();

        let add_out = add_res.context("invoke netsh wlan add profile")?;
        if !add_out.status.success() {
            bail!(
                "netsh wlan add profile failed: status={:?}",
                add_out.status.code()
            );
        }

        let mut guard = P2pProfileGuard {
            iface: iface.to_string(),
            temp_ssid: ssid.to_string(),
            prev_ssid,
            cleaned: false,
        };

        // Phone GO may take 0.5-2s to become visible in WLAN scan cache; poll tightly so DHCP
        // completion is noticed immediately without inflating pre-transfer wait.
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
                    &format!("name={ssid}"),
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

pub use imp::{detect_windows_wlan, spawn_inbound_p2p_handler};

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
}
