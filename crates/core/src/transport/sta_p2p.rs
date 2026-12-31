// Dedicated Wi-Fi Direct session on a Windows-paired peer. No profile changes here.
use super::{CurrentWlanProfile, Guid, WlanSession};
use anyhow::{Context, Result, bail, ensure};
use std::{
    net::Ipv4Addr,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[link(name = "wlanapi")]
unsafe extern "system" {
    fn WFDOpenHandle(version: u32, negotiated: *mut u32, handle: *mut isize) -> u32;
    fn WFDStartOpenSession(
        client: isize,
        address: *const [u8; 6],
        context: *mut std::ffi::c_void,
        callback: unsafe extern "system" fn(isize, *mut std::ffi::c_void, Guid, u32, u32),
        session: *mut isize,
    ) -> u32;
    fn WFDCancelOpenSession(session: isize) -> u32;
    fn WFDCloseSession(session: isize) -> u32;
    fn WFDCloseHandle(client: isize) -> u32;
}

type Completion = (usize, mpsc::Sender<(Guid, u32)>);
// The parent holds JOIN_IN_PROGRESS. A generation token prevents late callback delivery
// to a subsequent attempt. No Rust pointer crosses the asynchronous FFI boundary.
static PENDING: Mutex<Option<Completion>> = Mutex::new(None);
static GENERATION: AtomicUsize = AtomicUsize::new(1);

unsafe extern "system" fn completed(
    _: isize,
    ctx: *mut std::ffi::c_void,
    guid: Guid,
    error: u32,
    _: u32,
) {
    let mut slot = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, tx)) = slot.take_if(|(id, _)| *id == ctx as usize) {
        let _ = tx.send((guid, error));
    }
}

pub(super) struct Native {
    client: isize,
    session: isize,
    sta: Guid,
    profile: String,
}
impl Drop for Native {
    fn drop(&mut self) {
        let (session, client) = (self.session, self.client);
        // SAFETY: move both owned handles together; close only a completed session.
        let close = move || unsafe {
            if session != 0 { WFDCloseSession(session); }
            WFDCloseHandle(client);
        };
        // A cancelled async owner can drop its lease on a runtime worker.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(close);
        } else {
            close();
        }
    }
}
impl Native {
    pub(super) fn preserved(&self) -> bool {
        matches!(WlanSession::open_guid(self.sta).map(|w|w.current_profile_state()),
            Some(CurrentWlanProfile::Connected(name)) if name==self.profile)
    }
}
fn address(s: &str) -> Option<[u8; 6]> {
    let plain = s.replace([':', '-'], "");
    if plain.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    hex::decode_to_slice(plain, &mut mac).ok()?;
    (mac != [0; 6] && mac[0] & 1 == 0).then_some(mac)
}
fn guid_id(g: Guid) -> uuid::Uuid {
    uuid::Uuid::from_fields(g.data1, g.data2, g.data3, &g.data4)
}
fn compatible(ip: Ipv4Addr, mask: Ipv4Addr, peer: Ipv4Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_multicast()
        && ip != peer
        && !mask.is_unspecified()
        && (!mask).to_bits().leading_zeros() == mask.to_bits().count_ones()
        && ip != (peer | !mask) && ip != (peer & mask)
        && !peer.is_loopback() && !peer.is_multicast() && !peer.is_unspecified()
        && (ip & mask) == (peer & mask)
}
pub(super) fn join(
    sta: Guid,
    profile: String,
    server: &str,
    peer: Ipv4Addr,
    hint: Option<Ipv4Addr>,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(Ipv4Addr, Native)> {
    let mac = address(server).context("no usable peer WFD address")?;
    ensure!(!cancel.load(Ordering::Acquire), "cancelled");
    let mut version = 0;
    let mut client = 0;
    // SAFETY: SDK version 1, valid writable outputs.
    let rc = unsafe { WFDOpenHandle(1, &mut version, &mut client) };
    ensure!(rc == 0 && client != 0, "WFD unavailable ({rc})");
    let mut guard = Native {
        client,
        session: 0,
        sta,
        profile,
    };
    ensure!(
        version == 1 && guard.preserved(),
        "STA changed before WFD request"
    );
    let id = GENERATION.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(pending.is_none(), "previous WFD cancellation still draining");
        *pending = Some((id, tx));
    }
    let mut handle = 0;
    // SAFETY: live client, six-byte MAC, opaque integer context and static callback.
    let rc = unsafe { WFDStartOpenSession(client, &mac, id as *mut _, completed, &mut handle) };
    let until = deadline.min(Instant::now() + Duration::from_secs(6));
    let result = if rc == 0 && handle != 0 {
        loop {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(v) => break Some(v),
                Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                Err(_) if cancel.load(Ordering::Acquire) || Instant::now() >= until => {
                    // SAFETY: handle belongs to this outstanding request. CloseHandle drains callbacks.
                    unsafe {
                        WFDCancelOpenSession(handle);
                    }
                    // Windows still delivers a callback after cancellation. Keep the
                    // client alive and close a late success only after completion.
                    std::thread::spawn(move || {
                        if let Ok((_, 0)) = rx.recv() { guard.session = handle; }
                        drop(guard);
                    });
                    bail!("WFD cancelled or timed out");
                }
                Err(_) => {}
            }
        }
    } else {
        None
    };
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_if(|(k, _)| *k == id);
    let (guid, error) =
        result.with_context(|| format!("WFD unavailable, timed out or not paired ({rc})"))?;
    ensure!(error == 0, "WFD session rejected ({error})");
    guard.session = handle;
    ensure!(
        guid != sta && !guid_id(guid).is_nil(),
        "WFD did not provide a separate interface"
    );
    let until = deadline.min(Instant::now() + Duration::from_secs(4));
    while Instant::now() < until && !cancel.load(Ordering::Acquire) {
        ensure!(guard.preserved(), "STA changed during WFD setup");
        let mut fallback = None;
        for nic in if_addrs::get_if_addrs()? {
            if uuid::Uuid::parse_str(&nic.adapter_name).ok() != Some(guid_id(guid)) {
                continue;
            }
            if let if_addrs::IfAddr::V4(v) = nic.addr
                && compatible(v.ip, v.netmask, peer)
            {
                if hint == Some(v.ip) { return Ok((v.ip, guard)); }
                fallback.get_or_insert(v.ip);
            }
        }
        if let Some(ip) = fallback { return Ok((ip, guard)); }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("no matching IPv4 on the WFD session interface")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wfd_callback_ignores_late_cancelled_requests() {
        let g = Guid {
            data1: 1,
            data2: 2,
            data3: 3,
            data4: [4; 8],
        };
        let (tx, rx) = mpsc::channel();
        let token = 42usize;
        *PENDING.lock().unwrap() = Some((token, tx));
        // SAFETY: synthetic generation values only, no API or pointer access.
        unsafe { completed(0, 41usize as *mut _, g, 1, 0) };
        assert!(rx.try_recv().is_err());
        // SAFETY: synthetic generation values only, no API or pointer access.
        unsafe { completed(0, token as *mut _, g, 0, 0) };
        let (result, error) = rx.try_recv().unwrap();
        assert!(result == g && error == 0);
        assert!(PENDING.lock().unwrap().is_none());
        // SAFETY: synthetic generation values only, no API or pointer access.
        unsafe { completed(0, token as *mut _, g, 0, 0) };
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn wfd_peer_address() {
        assert_eq!(address("02:11:22:33:44:55"), Some([2, 17, 34, 51, 68, 85]));
        for s in [
            "00:00:00:00:00:00",
            "01:11:22:33:44:55",
            "bad",
            "ff:ff:ff:ff:ff:ff",
        ] {
            assert!(address(s).is_none());
        }
    }
    #[test]
    fn wfd_route_must_match_offer() {
        let ip = Ipv4Addr::new(192, 168, 49, 2);
        let mask = Ipv4Addr::new(255, 255, 255, 0);
        let peer = Ipv4Addr::new(192, 168, 49, 1);
        assert!(compatible(ip, mask, peer));
        assert!(!compatible(Ipv4Addr::new(192,168,49,255), mask, peer));
        assert!(!compatible(ip, mask, Ipv4Addr::new(192, 168, 1, 1)));
        assert!(!compatible(ip, mask, ip));
    }
}
