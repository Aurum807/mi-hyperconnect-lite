//! CoreBluetooth handles ATT. The Rust actor receives complete Lyra messages.
//! Only the active, user-selected peripheral owns the bounded queues.
use super::{field, frame, progress, route};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use mi_core::{
    ConnectOptions, Session,
    discovery::apple_lan_route,
    transport::link::{BoxFuture, Link, LinkCapabilities, LinkId, LinkKind, MEDIUM_BLE},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

struct Pump {
    id: String,
    inbound: mpsc::Sender<Vec<u8>>,
    outbound: mpsc::Receiver<Vec<u8>>,
}
static PUMP: Mutex<Option<Pump>> = Mutex::new(None);
struct Lease;
impl Drop for Lease {
    fn drop(&mut self) {
        PUMP.lock().unwrap().take();
    }
}
pub fn pump(request: &Value, op: &str) -> Result<Value> {
    let mut slot = PUMP.lock().unwrap();
    let Some(p) = slot.as_mut() else {
        return Ok(json!({"active":false}));
    };
    ensure!(field(request, "bleID")? == p.id, "蓝牙连接已切换");
    match op {
        "bleNext" => match p.outbound.try_recv() {
            Ok(data) => Ok(json!({"active":true,"packet":STANDARD.encode(data)})),
            Err(_) => Ok(json!({"active":true})),
        },
        "blePush" => {
            let bytes = STANDARD.decode(field(request, "packet")?)?;
            ensure!((8..=512).contains(&bytes.len()), "蓝牙报文长度不正确");
            p.inbound
                .try_send(bytes)
                .map_err(|_| anyhow::anyhow!("蓝牙输入已关闭或过载"))?;
            Ok(json!({"active":true}))
        }
        "bleEnd" => {
            slot.take();
            Ok(json!({}))
        }
        _ => bail!("未知蓝牙操作"),
    }
}
struct Gatt {
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<Vec<u8>>,
    queue: Mutex<(u16, Vec<Vec<u8>>)>,
    assembler: frame::Assembler,
    active: AtomicBool,
    max: usize,
    last: Instant,
}

fn attach(id: String, max: usize) -> Result<(Gatt, Lease)> {
    ensure!((9..=480).contains(&max), "蓝牙写入长度不可用");
    let (inbound, rx) = mpsc::channel(64);
    let (tx, outbound) = mpsc::channel(32);
    let mut slot = PUMP.lock().unwrap();
    ensure!(slot.is_none(), "已有蓝牙连接");
    *slot = Some(Pump {
        id,
        inbound,
        outbound,
    });
    Ok((
        Gatt {
            tx,
            rx,
            queue: Mutex::new((0, Vec::new())),
            assembler: Default::default(),
            active: AtomicBool::new(true),
            max,
            last: Instant::now(),
        },
        Lease,
    ))
}
impl Link for Gatt {
    fn kind(&self) -> LinkKind {
        LinkKind::Ble
    }
    fn id(&self) -> LinkId {
        LinkId::new(LinkKind::Ble, "CoreBluetooth")
    }
    fn capabilities(&self) -> LinkCapabilities {
        LinkCapabilities {
            mediums: MEDIUM_BLE,
            max_payload: self.max,
            rtt: None,
        }
    }
    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
    fn last_received(&self) -> Option<Instant> {
        Some(self.last)
    }
    fn queue(&self, message: &[u8]) -> Result<()> {
        let mut q = self.queue.lock().unwrap();
        let packets = frame::pack(message, q.0, self.max)?;
        ensure!(q.1.len() + packets.len() <= 512, "BLE transmit queue full");
        q.0 = q.0.wrapping_add(1);
        q.1.extend(packets);
        Ok(())
    }
    fn flush(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let packets = std::mem::take(&mut self.queue.lock().unwrap().1);
            for pkt in packets {
                tokio::time::timeout(Duration::from_secs(3), self.tx.send(pkt))
                    .await
                    .context("BLE write stalled")?
                    .map_err(|_| anyhow::anyhow!("BLE disconnected"))?;
            }
            Ok(())
        })
    }
    fn recv(&mut self) -> BoxFuture<'_, Result<Vec<u8>>> {
        Box::pin(async move {
            loop {
                let pkt = self.rx.recv().await.context("BLE disconnected")?;
                if let Some(message) = self.assembler.feed(&pkt)? {
                    self.last = Instant::now();
                    return Ok(message);
                }
            }
        })
    }
    fn close(&self) -> BoxFuture<'_, Result<()>> {
        self.active.store(false, Ordering::Release);
        Box::pin(async { Ok(()) })
    }
}

pub async fn negotiate(
    request: &Value,
    root: &Path,
    mut stop: watch::Receiver<bool>,
) -> Result<Value> {
    super::standby::disconnect();
    let epoch = super::standby::epoch();
    let account = super::standby::account(root, request).await?;
    let options = ConnectOptions {
        device_name: field(request, "device")?.into(),
        publish_notifications: false,
        timeout: Duration::from_secs(18),
        ..Default::default()
    };
    let (link, lease) = attach(
        field(request, "bleID")?.into(),
        field(request, "limit")?.parse()?,
    )?;
    progress(json!({"text":"正在通过蓝牙验证同账号设备…"}));
    let session = Session::connect_gatt(&account, options.clone(), Box::new(link), stop.clone())
        .await
        .context("蓝牙身份验证未完成，请保持平板亮屏并靠近")?;
    let mut events = session.events();
    let wait = async {
        loop {
            if let Some(lan) = session.negotiated_lan() {
                return Some(lan);
            }
            tokio::select! { _=stop.changed()=>return None, ev=events.recv()=>if ev.is_err(){return None} }
        }
    };
    let lan = tokio::time::timeout(Duration::from_secs(3), wait)
        .await
        .ok()
        .flatten();
    let pin = session.authenticated_device_pin();
    let label = session.negotiated_label();
    let _ = tokio::time::timeout(Duration::from_secs(3), session.close()).await;
    drop(lease);
    ensure!(!*stop.borrow(), "已取消蓝牙连接");
    let pin = pin.context("未能验证蓝牙设备身份")?;
    let previous_name = if request["recover"] == "1" {
        route::check_recovery(root, request["route"].as_str(), &pin)?
    } else {
        None
    };
    let (ip, port) = lan.context("蓝牙已认证，但平板未提供 Wi-Fi 地址，请确认两端在同一局域网")?;
    ensure!(
        ip.is_private() && port >= 1024,
        "设备未提供有效的局域网互传地址"
    );
    let (name, kind) = label.unwrap_or_else(|| ("小米设备".into(), 0));
    let name = previous_name
        .filter(|s| !s.is_empty() && s != "小米设备")
        .unwrap_or(name);
    let peer =
        apple_lan_route(ip, port, &name, kind).context("蓝牙已认证，但设备地址不在本机局域网")?;
    progress(json!({"text":"已通过蓝牙同账号验证，正在核对 Wi-Fi 设备…"}));
    let lan = route::connect(root, &account, &peer, Some(&pin), options, stop).await?;
    super::standby::park(lan, epoch, request["foreground"] == "1").await;
    Ok(json!({"text":"蓝牙和 Wi-Fi 上的设备身份一致。可以收发文件了。"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn gatt_roundtrip_and_stale_session_rejection() -> Result<()> {
        let (mut link, lease) = attach("test".into(), 40)?;
        let msg = vec![42; 1070];
        link.queue(&msg)?;
        let (flush, pump_result) = tokio::join!(link.flush(), async {
            let mut count = 0;
            while count < msg.len().div_ceil(32) {
                let mut r = pump(&json!({"bleID":"test"}), "bleNext")?;
                if r["packet"].is_string() {
                    r["bleID"] = "test".into();
                    pump(&r, "blePush")?;
                    count += 1;
                } else {
                    tokio::task::yield_now().await
                }
            }
            Ok::<_, anyhow::Error>(())
        });
        flush?;
        pump_result?;
        assert_eq!(link.recv().await?, msg);
        assert!(pump(&json!({"bleID":"wrong"}), "bleNext").is_err());
        drop(lease);
        assert!(link.recv().await.is_err());
        assert_eq!(pump(&json!({}), "bleNext")?["active"], false);
        Ok(())
    }
}
