//! Optional 2.7 phone services. The host owns Lyra, the extensions own presentation.
use super::DaemonEvent;
use anyhow::{Context, Result, bail, ensure};
use mi_core::{
    Session,
    protocol::service::{CAMERA_COMMAND, CAMERA_METADATA},
    session::{Channel, ChannelEvent, NOTICE_A2A, NOTICE_TRANS},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::oneshot,
    time::timeout,
};

type Reporter = Box<dyn Fn(&str) + Send + Sync>;
pub struct Running {
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}
impl Running {
    pub fn done(&self) -> bool {
        self.task.is_finished()
    }
    pub fn watching(&self) -> bool {
        self.stop.is_some() && !self.done()
    }
    pub fn stop(&mut self) {
        self.stop.take();
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Stream(Channel);
impl Drop for Stream {
    fn drop(&mut self) {
        let ch = self.0.clone();
        tokio::spawn(async move {
            let _ = ch.close().await;
        });
    }
}

pub fn start(
    id: &'static str,
    device_name: String,
    session: Session,
    emit: impl Fn(DaemonEvent) + Send + Sync + 'static,
) -> Running {
    let (tx, mut stop) = oneshot::channel();
    let emit = std::sync::Arc::new(emit);
    let task = tokio::spawn(async move {
        emit(DaemonEvent::PhoneExtensionStateChanged {
            id: id.to_owned(),
            active: true,
            device_name: Some(device_name),
        });
        let emit_for_log = std::sync::Arc::clone(&emit);
        let log: Reporter = Box::new(move |s| {
            tracing::info!("[{id}] {s}");
            emit_for_log(DaemonEvent::Log(format!("[{id}] {s}")));
        });
        let services: &[&str] = if id == "mi-notify" {
            &[NOTICE_TRANS, NOTICE_A2A]
        } else {
            &[CAMERA_METADATA, CAMERA_COMMAND]
        };
        let work = async {
            let exe = tokio::task::spawn_blocking(move || mi_core::modules::verified_extension(id))
                .await??;
            let mut registered = 0;
            for service in services {
                let registration = timeout(
                    Duration::from_secs(5),
                    session.extension_advertise(service, true),
                )
                .await
                .context("手机服务注册超时")
                .and_then(|r| r);
                match registration {
                    Ok(_) => registered += 1,
                    Err(_) if id == "mi-notify" => log("一个通知通道注册失败，正在尝试其他通道"),
                    Err(e) => return Err(e),
                }
            }
            if id == "mi-notify" {
                ensure!(registered > 0, "手机未接受通知服务注册");
                notifications(&session, &exe, &log).await
            } else {
                camera(&session, &exe, &log).await
            }
        };
        let outcome = tokio::select! {
            biased;
            _=&mut stop=>Ok(()),
            _=async{while !session.is_closed(){tokio::time::sleep(Duration::from_millis(250)).await;}}=>Ok(()),
            result=work=>result,
        };
        for service in services {
            if session.is_closed() {
                break;
            }
            let _ = timeout(
                Duration::from_secs(2),
                session.extension_advertise(service, false),
            )
            .await;
        }
        match outcome {
            Ok(()) => log("已停止"),
            Err(err) => log(&format!("已停止 · {err}")),
        }
        emit(DaemonEvent::PhoneExtensionStateChanged {
            id: id.to_owned(),
            active: false,
            device_name: None,
        });
    });
    Running {
        stop: Some(tx),
        task,
    }
}
fn child(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    c.creation_flags(0x08000000);
    c
}

// Treat transport labels as data only. No credentials or remote launch URLs
// are forwarded to the card renderer. Source identity comes from the session.
fn notice(data: &[u8], peer: &str) -> Option<Vec<u8>> {
    if data.len() > 65536 {
        return None;
    }
    fn object(v: &Value) -> Option<Value> {
        match v {
            Value::String(s) => serde_json::from_str::<Value>(s)
                .ok()
                .filter(Value::is_object),
            Value::Object(_) => Some(v.clone()),
            _ => None,
        }
    }
    let data = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
    let root: Value = serde_json::from_slice(data.strip_suffix(&[0]).unwrap_or(data)).ok()?;
    let rpc = if root.get("method")?.as_str()? == "rpc/call" {
        object(root.get("params")?)?
    } else {
        root.clone()
    };
    let method = rpc.get("method")?.as_str()?;
    if !matches!(method, "notif.forward" | "notif.remove") {
        return None;
    }
    let params = object(rpc.get("params")?)?;
    let payload = if params.get("packageName").is_some() {
        params.clone()
    } else {
        object(params.get("payload").or_else(|| params.get("data"))?)?
    };
    let p = payload.as_object()?;
    let mid = [
        rpc.get("mid"),
        root.get("mid"),
        params.get("mid"),
        p.get("mid"),
        rpc.get("id"),
        root.get("id"),
    ]
    .into_iter()
    .flatten()
    .find(|v| v.is_u64() || v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 128))
    .cloned()
    .unwrap_or_else(|| {
        // JSON-RPC notifications need no request id. Derive a local replay key.
        use sha2::{Digest, Sha256};
        json!(format!("local-{}", hex::encode(Sha256::digest(data))))
    });
    let mut clean = json!({"sourceDeviceId":peer});
    for key in [
        "packageName",
        "notificationId",
        "notificationTag",
        "notificationKey",
        "postTime",
        "title",
        "content",
        "expiresAt",
    ] {
        if let Some(v) = p.get(key)
            && (v.is_string() || v.is_u64() || v.is_i64())
        {
            clean[key] = v.clone();
        }
    }
    if clean["packageName"].as_str().is_none_or(str::is_empty)
        || clean["postTime"].is_null()
        || (clean["notificationKey"].is_null() && clean["notificationId"].is_null())
    {
        return None;
    }
    if [&root, &rpc, &params, &payload].iter().any(|layer| {
        layer
            .get("verifyCode")
            .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
    }) {
        clean["title"] = json!("验证码通知");
        clean["content"] = json!("请在手机上查看");
    }
    let mut out = serde_json::to_vec(
        &json!({"method":method,"mid":mid,"params":clean,"transportChannel":"continuity"}),
    )
    .ok()?;
    if out.len() > 65536 {
        return None;
    }
    out.push(b'\n');
    Some(out)
}

async fn incoming(
    s: &Session,
    service: &str,
    tx: tokio::sync::mpsc::Sender<Option<Vec<u8>>>,
) -> Result<()> {
    let peer = s.peer_short_id();
    ensure!(!peer.is_empty(), "手机标识不可用");
    loop {
        let ch = match s.extension_accept(service).await {
            Ok(ch) => Stream(ch),
            Err(_) if !s.is_closed() => {
                // A failure on one service must not tear down the other active channel.
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            Err(_) => bail!("通知会话已断开"),
        };
        let mut events = ch.0.subscribe();
        tracing::info!("[mi-notify] 已建立入站通道 {service}");
        loop {
            match events.recv().await {
                Ok(ChannelEvent::Data(data)) => {
                    tx.send(notice(&data, &peer))
                        .await
                        .context("通知模块已停止")?;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                _ => break,
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn notifications(s: &Session, exe: &Path, log: &Reporter) -> Result<()> {
    let mut proc = child(exe)
        .arg("--cards")
        .stdout(Stdio::piped())
        .spawn()
        .context("无法启动通知模块")?;
    let mut stdin = proc.stdin.take().context("通知输入不可用")?;
    let mut replies = BufReader::new(proc.stdout.take().context("通知回执不可用")?).lines();
    let feedback = async {
        while let Some(line) = replies.next_line().await? {
            let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match (reply["action"].as_str(), reply["display"].as_str()) {
                (Some("invalid"), _) => log("通知字段校验失败，未记录正文"),
                (Some("remove"), Some("windows")) => log("已请求撤回 Windows 通知"),
                (_, Some("windows")) => log("已提交通知到 Windows 通知中心"),
                (_, Some("disabled")) => log("Windows 通知不可用或已关闭"),
                (_, Some("fallback")) => log("Windows 通知调用失败，已改用本地提示"),
                _ => {}
            }
        }
        bail!("通知回执通道已关闭")
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Option<Vec<u8>>>(16);
    log("正在监听手机通知 · 可发送一条非敏感测试消息");
    let render = async {
        let mut reported = None;
        while let Some(data) = rx.recv().await {
            let good = data.is_some();
            if let Some(line) = data {
                timeout(Duration::from_secs(3), stdin.write_all(&line))
                    .await
                    .context("通知处理超时")??;
            }
            if reported != Some(good) {
                log(if good {
                    "已识别手机通知，正在等待显示回执"
                } else {
                    "收到暂不支持的通知格式，未记录正文"
                });
                reported = Some(good);
            }
        }
        Ok(())
    };
    tokio::select! {
        r=incoming(s,NOTICE_TRANS,tx.clone())=>r,
        r=incoming(s,NOTICE_A2A,tx)=>r,
        r=render=>r,
        r=feedback=>r,
        _=proc.wait()=>bail!("通知模块退出"),
    }
}

pub(crate) async fn camera_dependencies(install: bool) -> Result<PathBuf> {
    let setup =
        mi_core::modules::verified_extension("mi-camera")?.with_file_name("CameraSetup.exe");
    let mut cmd = Command::new(setup);
    cmd.arg(if install { "--prepare" } else { "--resolve" })
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    // Prefer architecture-isolated FFmpeg inside the active app data dir (portable/custom)
    // when the caller did not already specify RS_FFMPEG.
    let cached_ffmpeg = mi_core::paths::ffmpeg_cache_dir().join("ffmpeg.exe");
    if std::env::var_os("RS_FFMPEG").is_none() && cached_ffmpeg.is_file() {
        cmd.env("RS_FFMPEG", &cached_ffmpeg);
    }
    let result = cmd
        .output()
        .await
        .context("无法启动相机依赖检查，请一键修复")?;
    ensure!(
        result.status.success(),
        "相机依赖未就绪：{}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let path = PathBuf::from(std::str::from_utf8(&result.stdout)?.trim());
    ensure!(path.is_absolute() && path.is_file(), "FFmpeg 路径无效");
    Ok(path)
}

// Only negotiate after Windows requests a frame. Hold the channels until
// release; do not persist camera bindings or send unconfirmed control packets.
async fn camera_metadata(s: &Session) -> (Option<Stream>, String) {
    // Keep listening for an authenticated reverse connection during outbound setup.
    let open = async {
        tokio::select! {
            biased;
            Ok(ch) = s.extension_accept(CAMERA_METADATA) => (ch, "inbound"),
            Ok(ch) = async {
                tokio::time::sleep(Duration::from_millis(350)).await;
                s.camera_discovery_channel().await
            }, if s.camera_services()[0] => (ch, "outbound"),
            else => std::future::pending().await,
        }
    };
    let Ok((channel, direction)) = timeout(Duration::from_secs(8), open).await else {
        return (None, "硬件通道未就绪".into());
    };
    tracing::info!("[mi-camera] metadata ready direction={direction}");
    let stream = Stream(channel);
    let status = match timeout(Duration::from_secs(4), s.query_phone_camera(&stream.0)).await {
        Ok(Ok(n)) => format!("镜头能力 {n} 项"),
        Ok(Err(_)) => "硬件查询中断".into(),
        Err(_) => "硬件查询超时".into(),
    };
    (Some(stream), status)
}

async fn camera(s: &Session, exe: &Path, log: &Reporter) -> Result<()> {
    let decoder = camera_dependencies(false).await?;
    let mut proc = child(exe)
        .arg("--on-demand")
        .stdout(Stdio::piped())
        .spawn()
        .context("启动相机扩展失败")?;
    let mut commands = BufReader::new(proc.stdout.take().context("无相机控制管道")?).lines();
    let mut frames = proc.stdin.take().context("无相机帧管道")?;
    log("已请求创建 RS Phone Camera · 请在 Windows 相机中选择它");
    'requests: while let Some(line) = commands.next_line().await? {
        let msg: Value = serde_json::from_str(&line)?;
        if msg["event"] != "camera.request" {
            continue;
        }
        let id = msg["session"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .context("会话编号异常")?;
        log("Windows 已请求画面，尝试打开手机预览通道");
        // Only select cancellation between complete output frames. A partial
        // NV12 write would otherwise shift all subsequent session headers.
        {
            let (tx, mut rx) = tokio::sync::mpsc::channel(2);
            let preview = preview(s, &decoder, id, tx, log);
            tokio::pin!(preview);
            let mut first = true;
            loop {
                let frame: Vec<u8> = tokio::select! {
                    biased;
                    release=commands.next_line()=>{
                        let release:Value=serde_json::from_str(&release?.context("相机进程已关闭")?)?;
                        ensure!(release["event"]=="camera.release" && release["session"].as_u64()==Some(id as u64),"相机会话已变化");
                        break;
                    }
                    result=&mut preview=>{
                        if let Err(error) = result {
                            // Keep the session-scoped virtual camera registered. A new
                            // Windows reader can request a new phone stream after release.
                            log(&format!("预览失败：{error:#}。虚拟相机已保留，请关闭并重新打开相机应用重试"));
                            continue 'requests;
                        }
                        break;
                    }
                    packet=rx.recv()=>packet.context("视频流已断开")?,
                };
                timeout(Duration::from_secs(2), frames.write_all(&frame))
                    .await
                    .context("虚拟相机写帧超时")??;
                if first {
                    log("已向虚拟相机发送首帧");
                    first = false;
                }
            }
        }
        log("预览已释放，等待下一次相机请求");
    }
    bail!("相机扩展已退出，请检查 RS Phone Camera 媒体源注册")
}

async fn preview(
    s: &Session,
    decoder: &Path,
    id: u32,
    frames: tokio::sync::mpsc::Sender<Vec<u8>>,
    log: &Reporter,
) -> Result<()> {
    let services = s.camera_services();
    tracing::info!("[mi-camera] advertised metadata/command/controller/preview={services:?}");
    log("Windows 已请求画面，正在查询手机镜头");
    let metadata = camera_metadata(s);
    let controller_present = s.camera_services()[2];
    let control = async {
        if controller_present {
            log("正在连接手机镜头和控制服务");
            match timeout(Duration::from_secs(8), s.camera_controller_channel()).await {
                Ok(Ok(ch)) => (Some(Stream(ch)), "控制通道已建立"),
                Ok(Err(_)) => (None, "控制通道未建立"),
                Err(_) => (None, "控制通道超时"),
            }
        } else {
            (None, "未公布控制服务")
        }
    };
    let ((_metadata, meta), (controller, ctrl)) = tokio::join!(metadata, control);
    let status = format!("{meta} · {ctrl}");
    log(&format!("{status} · 等待手机预览"));
    let ch = Stream(
        timeout(Duration::from_secs(15), s.request_phone_preview())
            .await
            .with_context(|| format!("{status} · 等待预览超时"))?
            .map_err(|err| {
                tracing::warn!("[mi-camera] {status}; cameraPreviewService: {err:#}");
                anyhow::anyhow!("{status} · 手机未建立预览通道")
            })?,
    );
    let mut events = ch.0.subscribe();
    let _controller = controller;
    log("预览通道已建立，等待手机发送视频");
    let mut ff=child(decoder).args(["-nostdin","-v","error","-protocol_whitelist","pipe","-threads","2","-max_pixels","8294400","-probesize","32768","-analyzeduration","0","-f","h264","-i","pipe:0","-an","-vf","fps=15,scale=640:480:force_original_aspect_ratio=decrease,pad=640:480:(ow-iw)/2:(oh-ih)/2","-pix_fmt","nv12","-f","rawvideo","pipe:1"]).stdout(Stdio::piped()).spawn().context("启动 FFmpeg 失败")?;
    let mut input = ff.stdin.take().context("无解码输入")?;
    let mut output = ff.stdout.take().context("无解码输出")?;
    let pump = async {
        let mut started = false;
        let mut stream = CameraStream::default();
        loop {
            let packet = match events.recv().await {
                Ok(ChannelEvent::Data(data)) => data,
                _ => bail!("手机预览已断开或帧丢失"),
            };
            ensure!(packet.len() <= 4 * 1024 * 1024, "预览数据包过大");
            let bytes = stream.feed(&packet)?;
            if bytes.is_empty() {
                continue;
            }
            if !started {
                log(if stream.length_prefixed {
                    "已识别长度前缀视频流，正在解码"
                } else {
                    "已识别 Annex B 视频流，正在解码"
                });
                started = true;
            }
            timeout(Duration::from_secs(4), input.write_all(&bytes))
                .await
                .context("解码器输入阻塞")??;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let render = async {
        let mut buf = vec![0u8; 4 + 460800];
        buf[..4].copy_from_slice(&id.to_le_bytes());
        loop {
            timeout(Duration::from_secs(12), output.read_exact(&mut buf[4..]))
                .await
                .context("未收到可解码的 H.264 画面")??;
            frames.send(buf.clone()).await.context("相机管道已关闭")?;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {r=pump=>r,r=render=>r}
}

// The extension cannot supply routes, identity, or credentials.
pub fn start_ble(
    filter: u16,
    wake: tokio::sync::mpsc::Sender<()>,
    emit: impl Fn(DaemonEvent) + Send + Sync + 'static,
) -> Running {
    let (tx, mut stop) = oneshot::channel();
    let task = tokio::spawn(async move {
        let state = |active, label: &str| {
            emit(DaemonEvent::PhoneExtensionStateChanged {
                id: "mi-ble".into(),
                active,
                device_name: active.then(|| label.to_owned()),
            })
        };
        let run = async {
            let exe =
                tokio::task::spawn_blocking(|| mi_core::modules::verified_extension("mi-ble"))
                    .await??;
            if !matches!(stop.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                return Ok(());
            }
            let mut p = child(&exe).arg("--watch").stdout(Stdio::piped()).spawn()?;
            let mut stdin = p.stdin.take().context("缺少控制管道")?;
            stdin.write_all(format!("{filter}\n").as_bytes()).await?;
            let mut lines = BufReader::new(p.stdout.take().context("缺少发现管道")?).lines();
            tokio::select! {
                biased;
                _=&mut stop=>return Ok(()),
                r=timeout(Duration::from_secs(6),lines.next_line())=>{
                    ensure!(r??.as_deref()==Some("ready"),"请检查蓝牙适配器与权限");
                }
            }
            state(true, "正在监听");
            emit(DaemonEvent::Log(
                "[mi-ble] 已开始被动监听，等待匹配信号".into(),
            ));
            let mut last = None;
            loop {
                tokio::select! {
                    _=&mut stop=>{
                        drop(stdin);
                        let _=timeout(Duration::from_secs(1),p.wait()).await;
                        return Ok::<(),anyhow::Error>(());
                    }
                    _=async {
                        if let Some(t)=last {
                            tokio::time::sleep_until(tokio::time::Instant::from_std(t+Duration::from_secs(45))).await;
                        } else {std::future::pending::<()>().await;}
                    }=>{
                        last=None;
                        state(true,"正在监听");
                    }
                    line=lines.next_line()=>{
                        ensure!(line?.as_deref()==Some("nearby"),"蓝牙监听已中断");
                        let now=std::time::Instant::now();
                        if last.is_none_or(|t|now.duration_since(t)>=Duration::from_secs(19)){
                            last=Some(now);
                            state(true,"检测到附近候选信号");
                            let _=wake.try_send(());
                        }
                    }
                }
            }
        };
        let message = match run.await {
            Ok(()) => "已停止监听".to_owned(),
            Err(e) => format!("监听失败 · {e}"),
        };
        emit(DaemonEvent::Log(format!("[mi-ble] {message}")));
        state(false, "");
    });
    Running {
        stop: Some(tx),
        task,
    }
}

// Normalize H.264 with 4-byte big-endian NAL sizes. Preserve Annex B
// byte-for-byte. Never allocate from an untrusted declared frame length.
#[derive(Default)]
struct CameraStream {
    header: Vec<u8>,
    length_prefixed: bool,
    annex_b: bool,
    remaining: usize,
}

impl CameraStream {
    fn feed(&mut self, mut data: &[u8]) -> Result<Vec<u8>> {
        if self.annex_b {
            return Ok(data.to_vec());
        }
        let mut out = Vec::new();
        while !data.is_empty() {
            if self.remaining != 0 {
                let n = data.len().min(self.remaining);
                out.extend_from_slice(&data[..n]);
                self.remaining -= n;
                data = &data[n..];
                continue;
            }
            let n = (4 - self.header.len()).min(data.len());
            self.header.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.header.len() < 4 {
                break;
            }
            if !self.length_prefixed
                && (self.header.starts_with(&[0, 0, 1]) || self.header == [0, 0, 0, 1])
            {
                self.annex_b = true;
                out.extend_from_slice(&self.header);
                out.extend_from_slice(data);
                break;
            }
            if data.is_empty() {
                break;
            }
            let size = u32::from_be_bytes(self.header.as_slice().try_into()?) as usize;
            let kind = data[0] & 31;
            ensure!(
                (1..=4 * 1024 * 1024).contains(&size)
                    && data[0] & 128 == 0
                    && (1..=23).contains(&kind),
                "预览封装不支持或视频单元长度异常"
            );
            self.length_prefixed = true;
            self.remaining = size;
            self.header.clear();
            out.extend_from_slice(&[0, 0, 0, 1]);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod phone_notice_tests {
    use super::*;
    #[test]
    fn idless_forward_has_stable_replay_key() {
        let v=br#"{"method":"notif.forward","params":{"packageName":"test","notificationId":9,"postTime":1}}"#;
        let a = notice(v, "peer").unwrap();
        assert_eq!(a, notice(v, "peer").unwrap());
        assert!(
            serde_json::from_slice::<Value>(&a).unwrap()["mid"]
                .as_str()
                .unwrap()
                .starts_with("local-")
        );
    }
    #[test]
    fn fragmented_camera_start() {
        for bytes in [&[0, 0, 1, 0x67, 4][..], &[0, 0, 0, 1, 0x67, 4][..]] {
            for n in 1..=bytes.len() {
                let mut s = CameraStream::default();
                let out: Vec<_> = bytes.chunks(n).flat_map(|c| s.feed(c).unwrap()).collect();
                assert_eq!(out, bytes);
            }
        }
        let bytes = [0, 0, 0, 3, 0x67, 1, 2, 0, 0, 0, 2, 0x68, 4];
        for n in 1..=bytes.len() {
            let mut s = CameraStream::default();
            let out: Vec<_> = bytes.chunks(n).flat_map(|c| s.feed(c).unwrap()).collect();
            assert_eq!(out, [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 4]);
        }
        for bad in [
            [0, 0, 0, 0, 0x67],
            [0xff, 0, 0, 1, 0x67],
            [0, 0, 0, 4, 0xff],
        ] {
            assert!(CameraStream::default().feed(&bad).is_err());
        }
    }
    #[test]
    fn wrapped_messages_keep_session_identity_and_hide_codes() {
        let payload = json!({"sourceDeviceId":"fake","packageName":"demo","notificationId":0,
            "postTime":123,"title":"secret","content":"123456"});
        let rpc = json!({"method":"notif.forward","params":{"verifyCode":"123456","payload":payload.to_string()}});
        let packet = json!({"method":"rpc/call","id":42,"params":rpc.to_string()});
        let out = notice(packet.to_string().as_bytes(), "peer").unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["mid"], 42);
        assert_eq!(v["params"]["sourceDeviceId"], "peer");
        assert!(!v.to_string().contains("123456"));
        assert!(notice(br#"{"method":"other","params":{}}"#, "peer").is_none());
        assert!(notice(&vec![0; 65537], "peer").is_none());
    }
}
