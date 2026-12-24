//! One account-local, previously authenticated LAN peer. An address alone never grants access.
use super::{connect_error, endpoint, field, progress};
use anyhow::{Context, Result, ensure};
use mi_core::{
    Account, ConnectOptions, Session,
    common::write_private_file_sync,
    discovery::{DeviceEndpoint, apple_lan_route},
};
use serde_json::{Value, json};
use std::{
    net::Ipv4Addr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::watch;

fn file(root: &Path) -> PathBuf {
    root.join("identity/last-lan.json")
}
pub fn forget(root: &Path) -> Result<()> {
    match std::fs::remove_file(file(root)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn read(root: &Path) -> Result<Value> {
    let p = file(root);
    let m = p.symlink_metadata()?;
    ensure!(m.is_file() && m.len() < 4096, "无效的设备记录");
    let v: Value = serde_json::from_slice(&std::fs::read(&p)?)?;
    let pin = field(&v, "pin")?;
    ensure!(
        pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()),
        "设备标识无效"
    );
    Ok(v)
}

pub fn summary(root: &Path) -> Value {
    match read(root) {
        Ok(v) => json!({"name":v["name"],"ip":v["ip"],"port":v["port"],"route":v["route"]}),
        Err(_) => json!({}),
    }
}

fn save(root: &Path, peer: &DeviceEndpoint, pin: &str) -> Result<()> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let record = json!({"ip":peer.ip,"port":peer.port,"name":peer.name,
                      "kind":peer.device_type,"pin":pin,"route":id});
    write_private_file_sync(&file(root), &serde_json::to_vec(&record)?)
}

pub fn selected(request: &Value, root: &Path) -> Result<(DeviceEndpoint, Option<String>)> {
    if let Some(address) = request["known"].as_str() {
        // Only an explicit connect action can use a single manually entered
        // address. No discovery ranges or transfers before authentication.
        ensure!(request["action"] == "join", "请先连接并验证该设备");
        let target = address
            .trim()
            .parse::<std::net::SocketAddrV4>()
            .context("请输入已知的局域网 IPv4 地址和互传端口")?;
        ensure!(
            target.ip().is_private() && target.port() >= 1024,
            "请使用本地私有地址和设备公布的互传端口"
        );
        let peer = apple_lan_route(*target.ip(), target.port(), "小米设备", 0)
            .context("地址不在当前局域网，请核对 Wi-Fi")?;
        return Ok((peer, None));
    }
    if let Some(handle) = request["route"].as_str() {
        let v = read(root).context("上次的设备记录不可用，请重新发现")?;
        ensure!(
            !handle.is_empty() && v["route"] == handle,
            "设备记录已更新，请重新选择"
        );
        let ip: Ipv4Addr = field(&v, "ip")?.parse()?;
        let port = u16::try_from(v["port"].as_u64().context("端口不可用")?)?;
        let peer = apple_lan_route(
            ip,
            port,
            field(&v, "name")?,
            v["kind"].as_u64().unwrap_or(0) as u32,
        )
        .context("上次的地址不在当前局域网内，请通过蓝牙重新发现")?;
        return Ok((peer, Some(field(&v, "pin")?.to_owned())));
    }
    Ok((endpoint(request)?, None))
}

fn check_pin<'a>(actual: Option<&'a str>, expected: Option<&str>) -> Result<&'a str> {
    let value = actual.context("对方未提供可验证的设备身份，已停止连接")?;
    ensure!(
        expected.is_none_or(|p| p == value),
        "设备身份已变化，已阻止连接。请重新发现并选中设备"
    );
    Ok(value)
}

/// Automatic discovery may learn a new address, but cannot silently replace
/// an existing device. A missing, unreadable or stale expected record fails closed.
pub fn check_recovery(root: &Path, route: Option<&str>, actual: &str) -> Result<Option<String>> {
    if route.is_none() && !file(root).try_exists()? {
        return Ok(None);
    }
    let previous = read(root).context("无法核对原设备记录，请重新选择设备")?;
    ensure!(
        route.is_some_and(|id| !id.is_empty() && previous["route"] == id),
        "已保存的设备发生变化，本次自动连接已停止"
    );
    check_pin(Some(actual), Some(field(&previous, "pin")?))?;
    Ok(previous["name"].as_str().map(str::to_owned))
}

pub async fn connect(
    root: &Path,
    account: &Account,
    peer: &DeviceEndpoint,
    expected: Option<&str>,
    mut options: ConnectOptions,
    stop: watch::Receiver<bool>,
) -> Result<Session> {
    if expected.is_some() {
        options.timeout = Duration::from_secs(8);
        progress(json!({"text":"正在校验同账号和已配对设备的身份…"}));
    }
    let session = Session::connect_cancellable(account, peer, options, stop)
        .await
        .map_err(|e| {
            if expected.is_some()
                && (e.to_string().contains("timed out") || e.to_string().contains("refused"))
            {
                anyhow::anyhow!("上次的互传地址已失效，请重新扫描蓝牙或刷新附近设备")
            } else {
                connect_error(e)
            }
        })?;
    let actual = session.authenticated_device_pin();
    let pin = match check_pin(actual.as_deref(), expected) {
        Ok(pin) => pin,
        Err(error) => {
            let _ = session.close().await;
            return Err(error);
        }
    };
    let route_changed = expected.is_none()
        || read(root).ok().is_none_or(|v| {
            v["pin"] != pin || v["port"] != peer.port || v["ip"] != peer.ip.to_string()
        });
    if route_changed && save(root, peer, pin).is_err() {
        let _ = session.close().await;
        anyhow::bail!("无法安全地保存设备记录");
    }
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_route_is_for_local_handshake_only() {
        for v in [
            "127.0.0.1:8888",
            "203.0.113.4:8989",
            "192.168.1.2:0",
            "example.org:2080",
            "192.168.1.2:443",
        ] {
            assert!(selected(&json!({"action":"join","known":v}), Path::new(".")).is_err());
        }
        assert!(
            selected(
                &json!({"action":"send","known":"192.168.1.2:12345"}),
                Path::new(".")
            )
            .is_err()
        );
    }
    #[test]
    fn identity_continuity() {
        assert!(check_pin(None, None).is_err());
        assert!(check_pin(Some("device-a"), Some("device-b")).is_err());
        assert!(check_pin(Some("device-a"), Some("device-a")).is_ok());
    }
    #[test]
    fn saved_route_is_local_and_revocable() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
        let mut dev = DeviceEndpoint::new(Ipv4Addr::LOCALHOST, Ipv4Addr::LOCALHOST, 6767);
        dev.name = "test".into();
        let pin = "c".repeat(64);
        assert!(check_recovery(&root, None, &pin).unwrap().is_none());
        assert!(check_recovery(&root, Some("missing"), &pin).is_err());
        save(&root, &dev, &pin).unwrap();
        let summary1 = summary(&root);
        let id = summary1["route"].as_str();
        assert_eq!(
            check_recovery(&root, id, &pin).unwrap().as_deref(),
            Some("test")
        );
        assert!(check_recovery(&root, None, &pin).is_err());
        assert!(check_recovery(&root, id, &"e".repeat(64)).is_err());
        assert!(summary1.get("pin").is_none());
        assert!(selected(&summary1, &root).is_err());
        save(&root, &dev, &pin).unwrap();
        assert!(check_recovery(&root, id, &pin).is_err());
        assert_ne!(summary1["route"], summary(&root)["route"]);
        assert!(
            selected(&summary1, &root)
                .unwrap_err()
                .to_string()
                .contains("记录已更新")
        );
        forget(&root).unwrap();
        assert_eq!(summary(&root), json!({}));
        std::fs::remove_dir_all(root).unwrap();
    }
}
