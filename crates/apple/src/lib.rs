//! Native Apple bridge. Only local, user-initiated file transfers use the upstream core.
#![cfg(target_vendor = "apple")]

mod apple_profile;
mod frame;
mod gatt;
mod route;
mod standby;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use mi_core::{
    Account, ConnectOptions, DeviceProfile, QrLogin, ServiceRegion,
    discovery::{DeviceEndpoint, apple_endpoint},
    mishare::{FileInfo, MiShare, ReceivePolicy, TransferEvent},
};
use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString, c_char},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::{runtime::Runtime, sync::watch};

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("Apple runtime")
});
static PROGRESS: Mutex<Value> = Mutex::new(Value::Null);
static CANCEL: Mutex<Option<watch::Sender<bool>>> = Mutex::new(None);

struct OperationGuard;
impl Drop for OperationGuard {
    fn drop(&mut self) {
        progress(Value::Null);
        mi_core::common::lock_or_recover(&CANCEL, "apple.cancel").take();
    }
}

fn progress(value: Value) {
    *mi_core::common::lock_or_recover(&PROGRESS, "apple.progress") = value;
}

fn field<'a>(request: &'a Value, key: &str) -> Result<&'a str> {
    request[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("缺少参数")
}

fn endpoint(request: &Value) -> Result<DeviceEndpoint> {
    let ip = field(request, "ip")?.parse()?;
    let data = STANDARD.decode(field(request, "txt")?)?;
    apple_endpoint(ip, &data).context("设备已离开本地网络，或未公布小米互传端口")
}

async fn login(root: &Path, mut stop: watch::Receiver<bool>) -> Result<Value> {
    let staging = root.join("login-pending");
    let identity = root.join("identity");
    ensure!(!identity.exists(), "已有账号，请先退出登录");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    let auth = async {
        let qr =
            QrLogin::begin_with_options(&staging, "miconnect", ServiceRegion::Cn, "zh_CN").await?;
        progress(json!({"qr":STANDARD.encode(&qr.qr_bytes),"text":"请用小米设备扫码确认登录"}));
        qr.wait().await?;
        progress(json!({"text":"正在注册本机设备"}));
        Account::register_profile(&staging, DeviceProfile::OtherPc).await?;
        std::fs::remove_file(staging.join("qr.png"))?;
        std::fs::rename(&staging, &identity)?;
        Ok(json!({"text":"已登录小米账号","signed":true}))
    };
    let result = tokio::select! {
        res = tokio::time::timeout(Duration::from_secs(300),auth) => res.context("登录超时，请重新获取二维码").and_then(|v|v),
        _ = stop.changed() => Err(anyhow::anyhow!("已取消登录")),
    };
    if staging.exists() {
        let _ = std::fs::remove_dir_all(staging);
    }
    result
}

fn connect_error(error: anyhow::Error) -> anyhow::Error {
    // Don't put the raw protocol or account error chain into a screenshot.
    let reason = error.to_string();
    let os_code = error
        .downcast_ref::<std::io::Error>()
        .and_then(|e| e.raw_os_error())
        .or_else(|| {
            reason
                .rsplit_once("(os error ")?
                .1
                .strip_suffix(')')?
                .parse::<i32>()
                .ok()
        });
    let stage = if reason.starts_with("initial handshake send failed") {
        "本机未能发出握手首包，请检查本地网络权限和 Wi-Fi"
    } else if reason == "bind local LAN interface" {
        "无法使用当前局域网地址，请刷新附近设备"
    } else if reason == "connection cancelled" {
        "已取消连接"
    } else if reason.contains("timed out") {
        "等待握手回复超时，请确认平板仍可见并刷新附近设备"
    } else if reason.contains("authentication") || reason.contains("certificate") {
        "身份验证未通过，请核对两端登录状态"
    } else if reason.starts_with("phone rejected Networking: ")
        || reason.starts_with("Networking sync rejected: ")
    {
        if let Some(status) = reason
            .split_once(": ")
            .and_then(|(_, s)| s.parse::<i64>().ok())
        {
            return anyhow::anyhow!("对方拒绝建立会话（状态码 {status}）");
        }
        "对方拒绝建立会话"
    } else {
        "握手未完成，请刷新设备再试"
    };
    match os_code {
        Some(code) => anyhow::anyhow!("{stage}（系统错误 {code}）"),
        None => anyhow::anyhow!("{stage}"),
    }
}

fn allowed_offer(files: &[FileInfo]) -> bool {
    (1..=256).contains(&files.len())
        && files
            .iter()
            .try_fold(0u64, |total, file| total.checked_add(file.size))
            .is_some_and(|total| total <= 8 * 1024 * 1024 * 1024)
}

/// The Swift confirmation is scoped to the selected, previously verified peer
/// and one incoming batch. An idle foreground session has no receiver.
fn receive_policy(request: &Value, pin: Option<&str>) -> Result<ReceivePolicy> {
    ensure!(
        request["acceptOnce"] == "yes" && pin.is_some(),
        "请先连接设备并确认本次接收"
    );
    let used = std::sync::atomic::AtomicBool::new(false);
    Ok(ReceivePolicy::Confirm(std::sync::Arc::new(move |files| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let first = !used.swap(true, std::sync::atomic::Ordering::AcqRel);
        let _ = tx.send(first && allowed_offer(files));
        rx
    })))
}

async fn transfer(request: &Value, root: &Path, mut stop: watch::Receiver<bool>) -> Result<Value> {
    let (peer, expected) = route::selected(request, root)?;
    let epoch = standby::epoch();
    let keep = request["foreground"] == "1";
    let account = standby::account(root, request).await?;
    let name = field(request, "device")?.to_string();
    let options = ConnectOptions {
        device_name: name.clone(),
        publish_notifications: false,
        ..Default::default()
    };
    progress(json!({"text":"正在验证设备身份"}));
    let action = field(request, "action")?;
    if action == "check" || action == "join" {
        let session =
            standby::open(root, &account, &peer, expected.as_deref(), options, stop).await?;
        standby::park(session, epoch, keep && action == "join").await;
        return Ok(
            json!({"text":if standby::online(){"已通过同账号验证。接收前请先点「接收一次」。"}else{"设备身份验证通过，已结束测试。没有发送或接收文件。"}}),
        );
    }
    let sending = action == "send";
    let policy = if sending {
        None
    } else {
        Some(receive_policy(request, expected.as_deref())?)
    };
    let path = PathBuf::from(field(request, "path")?);
    if sending {
        ensure!(
            path.symlink_metadata()?.file_type().is_file(),
            "请选择普通文件"
        );
    } else {
        ensure!(path.is_dir() && !path.is_symlink(), "接收目录不可用");
    }
    let session = standby::open(
        root,
        &account,
        &peer,
        expected.as_deref(),
        options,
        stop.clone(),
    )
    .await?;
    let share = MiShare::new(session.clone(), name);
    // The incoming channel can already be queued when the user confirms.
    let mut events = session.events();
    let task = match policy {
        None => share.send_files(vec![path]),
        Some(policy) => share.receive_files_with_policy(path, true, policy),
    };
    let wait = task.wait();
    tokio::pin!(wait);
    let mut tick = tokio::time::interval(Duration::from_millis(180));
    let deadline = tokio::time::sleep(Duration::from_secs(120));
    tokio::pin!(deadline);
    let mut started = false;
    let mut incoming_stage = "已允许本次接收，请现在从小米设备发来文件";
    let mut did_see_request = false;
    let result = loop {
        tokio::select! {
            res = &mut wait => break res,
            event = events.recv(), if !sending && !started => {
                use mi_core::session::SessionEvent;
                match event {
                    Ok(SessionEvent::Phase(p)) if p == "MiShare receiver claimed channel" => {
                        did_see_request = true;
                        incoming_stage = "文件服务已连接，等待建立局域网数据通道";
                    }
                    Ok(SessionEvent::Phase(p)) if p == "MiShare receiver lanes ready" => {
                        incoming_stage = "数据通道已就绪，等待文件清单";
                    }
                    Ok(SessionEvent::Phase(p)) if p.starts_with("inbound LogicalSync:") &&
                        (p.contains("miLyraShare") || p.contains("miShareBasic")) => {
                        did_see_request=true;
                        incoming_stage="已收到平板连接请求，正在验证";
                    }
                    Ok(SessionEvent::Phase(p)) if p.starts_with("inbound Logical accepted:") && did_see_request => {
                        incoming_stage="平板已通过服务验证，等待数据通道";
                    }
                    Ok(SessionEvent::Phase(p)) if p.starts_with("SDK channel ended:") && did_see_request => {
                        incoming_stage="平板的数据通道已关闭，可重新分享";
                    }
                    Ok(SessionEvent::Disconnected(_)) | Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        if !started {
                            task.cancel();
                            break Err(anyhow::anyhow!("平板连接已断开，请重新点接收一次"));
                        }
                    }
                    _=>{}
                }
            }
            _ = stop.changed() => {task.cancel(); break Err(anyhow::anyhow!("已取消传输"));}
            _ = &mut deadline, if !started => {task.cancel(); break Err(if sending {anyhow::anyhow!("等待对方确认超时")} else {anyhow::anyhow!("接收已超时。最后状态为「{incoming_stage}」")});}
            _ = tick.tick() => match task.state() {
                TransferEvent::WaitingForIncoming => progress(json!({"text":format!("{incoming_stage}（最多 2 分钟）")})),
                TransferEvent::Offer(_) if !sending => {
                    incoming_stage="已收到文件清单，等待文件数据";
                    progress(json!({"text":incoming_stage}));
                }
                TransferEvent::WaitingForPhone => progress(json!({"text":"请在小米设备上确认接收"})),
                TransferEvent::Progress{transferred,total,..} => {
                    started=true;
                    progress(json!({"text":"正在传输","bytes":transferred,"total":total}));
                }
                _=>()
            }
        }
    };
    standby::park(session, epoch, keep && result.is_ok()).await;
    let summary = result.map_err(|e| {
        if !sending && e.to_string().contains("timed out waiting for phone to connect MiExpress TCP channel") {
            anyhow::anyhow!("文件服务已连接，但数据通道未建立。请确认两端在同一可互访的 Wi-Fi，保持前台并重新开始接收。")
        } else {
            e
        }
    })?;
    let action = if sending { "发送" } else { "接收" };
    Ok(
        json!({"text":format!("已{} {} 个文件，共 {} 字节",action,summary.files.len(),summary.bytes)}),
    )
}

fn run(request: &Value) -> Result<Value> {
    let op = field(request, "action")?;
    match op {
        "linkState" => return Ok(json!({"active":standby::online()})),
        "detach" => {
            standby::disconnect();
            return Ok(json!({}));
        }
        "progress" => {
            return Ok(mi_core::common::lock_or_recover(&PROGRESS, "apple.progress").clone());
        }
        "bleNext" | "blePush" | "bleEnd" => return gatt::pump(request, op),
        "cancel" => {
            if let Some(tx) = mi_core::common::lock_or_recover(&CANCEL, "apple.cancel").as_ref() {
                tx.send_replace(true);
            }
            return Ok(json!({}));
        }
        "resolve" => return Ok(serde_json::to_value(endpoint(request)?)?),
        _ => (),
    }
    let root = Path::new(field(request, "root")?);
    ensure!(
        root.is_absolute() && root.is_dir() && !root.is_symlink(),
        "本机存储不可用"
    );
    let identity = root.join("identity");
    let (tx, rx) = watch::channel(false);
    {
        let mut current = mi_core::common::lock_or_recover(&CANCEL, "apple.cancel");
        ensure!(current.is_none(), "请先结束当前任务");
        *current = Some(tx);
    }
    progress(Value::Null);
    let _operation = OperationGuard;
    RUNTIME.block_on(async {
        match op {
            "status" => {
                let ready = request["native"].as_str()
                    .and_then(|v| apple_profile::profile(v).ok())
                    .is_some_and(|kind| identity.join(kind.slug()).join("cert3.pem").is_file());
                Ok(json!({"signed":identity.is_dir(),"lanProfile":identity.join("other-pc/cert3.pem").is_file(),"nativeProfile":ready}))
            }
            "registerNative" => {
                ensure!(request["confirm"] == "yes", "请先确认添加本机身份");
                let kind = apple_profile::profile(field(request,"native")?)?;
                let mut cancel = rx;
                progress(json!({"text":"正在向小米申请本机身份…"}));
                tokio::select! {
                    result = apple_profile::register(&identity, kind) => {
                        result.context("申请或验证设备身份失败，请检查网络和登录。原身份已保留。")?;
                        Ok(json!({"nativeProfile":true,"text":"本机身份已验证，可以切回原身份。"}))
                    }
                    _ = cancel.changed() => bail!("已停止等待。再次启用时将沿用同一设备记录。")
                }
            }
            "recent" => Ok(route::summary(root)),
            "negotiate" => gatt::negotiate(request, root, rx).await,
            "forget" => {
                standby::disconnect();
                route::forget(root)?;
                Ok(json!({"text":"已移除本机保存的互传地址"}))
            }
            "login" => login(root, rx).await,
            "logout" => {
                standby::disconnect();
                if identity.is_dir() {
                    std::fs::remove_dir_all(identity)?;
                }
                Ok(json!({"signed":false,"text":"本机账号资料已删除"}))
            }
            "send" | "receive" | "check" | "join" => transfer(request, root, rx).await,
            _ => bail!("未知操作"),
        }
    })
}

/// # Safety
/// Input must be a valid NUL-terminated JSON string for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mi_request(input: *const c_char) -> *mut c_char {
    let response = std::panic::catch_unwind(|| -> Result<Value> {
        ensure!(!input.is_null(), "missing request");
        // SAFETY: the Swift caller keeps this NUL-terminated buffer alive for the call.
        let data = unsafe { CStr::from_ptr(input) }.to_bytes();
        ensure!(data.len() <= 1024 * 1024, "请求过长");
        run(&serde_json::from_slice(data)?)
    });
    let value = match response {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => json!({"error":e.to_string()}),
        Err(_) => json!({"error":"操作异常，请重新打开应用"}),
    };
    CString::new(value.to_string()).unwrap().into_raw()
}

/// # Safety
/// Release a string returned by mi_request exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mi_free(pointer: *mut c_char) {
    if !pointer.is_null() {
        // SAFETY: ownership of the pointer returned by mi_request is returned once.
        drop(unsafe { CString::from_raw(pointer) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receive_requires_an_explicit_one_shot_grant_and_pinned_peer() {
        let yes = json!({"acceptOnce":"yes"});
        assert!(receive_policy(&yes, None).is_err());
        assert!(receive_policy(&json!({}), Some("pin")).is_err());
        let ReceivePolicy::Confirm(confirm) = receive_policy(&yes, Some("pin")).unwrap() else {
            panic!()
        };
        let item = FileInfo {
            name: "test".into(),
            id: "a".into(),
            size: 1,
            hash: String::new(),
            mime_type: String::new(),
        };
        assert!(confirm(std::slice::from_ref(&item)).try_recv().unwrap());
        assert!(!confirm(std::slice::from_ref(&item)).try_recv().unwrap());
        assert!(!allowed_offer(&[]));
        assert!(!allowed_offer(&vec![item.clone(); 257]));
        let huge = FileInfo {
            size: u64::MAX,
            ..item.clone()
        };
        assert!(!allowed_offer(&[huge, item]));
    }
    #[test]
    fn connection_messages_are_bounded_and_redacted() {
        let msg = |s: &str| connect_error(anyhow::anyhow!(s.to_owned())).to_string();
        assert!(msg("initial handshake send failed (os error 56)").contains("首包"));
        assert!(msg("initial handshake send failed (os error 56)").contains("56"));
        assert!(msg("Networking sync rejected: 17").contains("17"));
        assert!(msg("Physical link timed out: peer offline").contains("超时"));
        assert!(!msg("certificate error: PRIVATE").contains("PRIVATE"));
        assert!(!msg("phone rejected Networking: PRIVATE").contains("PRIVATE"));
        assert!(!msg("PRIVATE (os error PRIVATE)").contains("PRIVATE"));
    }
    #[test]
    fn native_api_rejects_bad_inputs() {
        assert!(run(&json!({"action":"resolve","ip":"127.0.0.1","txt":"AA=="})).is_err());
        assert!(run(&json!({"action":"logout","root":"relative"})).is_err());
        let raw = CString::new("invalid").unwrap();
        // SAFETY: raw lives through the call and we free only the returned buffer.
        unsafe {
            let out = mi_request(raw.as_ptr());
            let v: Value = serde_json::from_slice(CStr::from_ptr(out).to_bytes()).unwrap();
            assert!(v["error"].is_string());
            mi_free(out);
        }
    }
}
