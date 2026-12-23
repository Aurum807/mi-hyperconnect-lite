//! A single app-foreground authenticated session. No receive task is created here.
use super::{RUNTIME, route};
use anyhow::{Context, Result, ensure};
use mi_core::{
    Account, ConnectOptions, DeviceProfile, Session, discovery::DeviceEndpoint,
    session::SessionState,
};
use serde_json::Value;
use std::{path::Path, sync::Mutex, time::Duration};
use tokio::sync::watch;

struct Foreground {
    epoch: u64,
    held: Option<Session>,
}
static FOREGROUND: Mutex<Foreground> = Mutex::new(Foreground {
    epoch: 0,
    held: None,
});
pub fn epoch() -> u64 {
    FOREGROUND.lock().unwrap().epoch
}
fn active(s: &Session) -> bool {
    !s.is_closed() && matches!(s.state(), SessionState::Active { .. })
}
pub fn online() -> bool {
    FOREGROUND.lock().unwrap().held.as_ref().is_some_and(active)
}
pub fn disconnect() {
    let mut state = FOREGROUND.lock().unwrap();
    state.epoch = state.epoch.wrapping_add(1);
    if let Some(previous) = state.held.take() {
        RUNTIME.spawn(close(previous));
    }
}
pub async fn close(session: Session) {
    let _ = tokio::time::timeout(Duration::from_secs(3), session.close()).await;
}
pub async fn park(session: Session, epoch: u64, keep: bool) {
    if keep && active(&session) {
        let mut state = FOREGROUND.lock().unwrap();
        if epoch == state.epoch && state.held.is_none() {
            state.held = Some(session);
            return;
        }
    }
    close(session).await;
}
pub async fn account(root: &Path, request: &Value) -> Result<Account> {
    if let Some(selected) = request["profile"].as_str().filter(|p| *p != "lan") {
        let kind = super::apple_profile::profile(selected)?;
        return super::apple_profile::load(&root.join("identity"), kind)
            .await
            .context("本机身份验证失败，请切回原身份");
    }
    let original = Account::load(root.join("identity"))
        .await
        .context("请检查本机小米登录状态")?;
    if request["profile"] != "lan" {
        return Ok(original);
    }
    let lan = Account::load_profile(root.join("identity/other-pc"), DeviceProfile::OtherPc)
        .await
        .context("其他电脑身份不可用，请切回原身份")?;
    ensure!(original.uid == lan.uid, "两份设备身份不属于同一账号");
    Ok(lan)
}
pub async fn open(
    root: &Path,
    acc: &Account,
    peer: &DeviceEndpoint,
    pin: Option<&str>,
    options: ConnectOptions,
    stop: watch::Receiver<bool>,
) -> Result<Session> {
    let prev = FOREGROUND.lock().unwrap().held.take();
    if let Some(s) = prev {
        if active(&s)
            && s.account().uid == acc.uid
            && s.account().device_id == acc.device_id
            && s.peer_ip() == peer.ip
            && s.peer_port() == Some(peer.port)
            && s.local_ip() == peer.local_ip
            && pin.is_some()
            && s.authenticated_device_pin().as_deref() == pin
            && !*stop.borrow()
        {
            return Ok(s);
        }
        close(s).await;
    }
    route::connect(root, acc, peer, pin, options, stop).await
}
