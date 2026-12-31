//! `mi-mirror-linux` — Linux Mirror ("妙享桌面") plugin process launched by
//! the hyperconnect host daemon over authenticated loopback IPC
//! (`mirror-ipc-v1`). Connects to the phone's WFD RTSP endpoint, decodes the
//! H.264/HEVC video with FFmpeg, plays AAC/LPCM audio through ALSA, renders
//! the stream in an egui window and forwards pointer/keyboard input.

mod app;
mod audio_out;
mod decode;
mod ipc;
mod state;

use std::io::Write;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::Parser;
use mi_core::mirror::{MediaSample, WfdSinkConfig, run_wfd_sink};
use tokio::sync::{mpsc as tokio_mpsc, watch};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::writer::MakeWriterExt;

use crate::linux::app::App;
use crate::linux::audio_out::AudioOutput;
use crate::linux::decode::{AudioDecoder, VideoDecoder};
use crate::linux::ipc::{HostEvent, IpcClient, PluginCommand};
use crate::linux::state::Shared;

#[derive(Parser, Debug)]
#[command(
    name = "mi-mirror-linux",
    version,
    about = "Linux Mirror (妙享桌面) shell"
)]
struct Args {
    /// Loopback IPC port opened by the host daemon.
    #[arg(long)]
    ipc_port: u16,
    /// Directory containing runtime assets (kept for host compatibility).
    #[arg(long, default_value = ".")]
    runtime_dir: PathBuf,
    /// Directory where the plugin log file is written.
    #[arg(long, default_value = ".")]
    log_dir: PathBuf,
}

#[derive(Clone)]
struct SharedFileWriter(Arc<Mutex<std::fs::File>>);

struct SharedFileHandle(Arc<Mutex<std::fs::File>>);

impl Write for SharedFileHandle {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("log mutex poisoned"))?
            .write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("log mutex poisoned"))?
            .flush()
    }
}

impl<'a> MakeWriter<'a> for SharedFileWriter {
    type Writer = SharedFileHandle;

    fn make_writer(&'a self) -> Self::Writer {
        SharedFileHandle(self.0.clone())
    }
}

fn init_logging(log_dir: &std::path::Path) {
    let filter =
        EnvFilter::try_from_env("MI_MIRROR_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    if std::fs::create_dir_all(log_dir).is_ok()
        && let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("mi-mirror-linux.log"))
    {
        let writer = std::io::stderr.and(SharedFileWriter(Arc::new(Mutex::new(file))));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(writer)
            .try_init();
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .try_init();
}

fn parse_mouse_map() -> [u8; 4] {
    let mut map = [1u8, 0, 2, 2];
    if let Ok(raw) = std::env::var("MI_MIRROR_MOUSE") {
        for (slot, part) in map.iter_mut().zip(raw.split(',')) {
            if let Ok(v) = part.trim().parse::<u8>() {
                *slot = v.min(3);
            }
        }
    }
    map
}

struct DecodeThread {
    shared: Arc<Shared>,
    audio_decode: AudioDecoder,
    audio_out: Option<Arc<AudioOutput>>,
}

impl DecodeThread {
    fn run(
        mut self,
        mut sample_rx: tokio_mpsc::Receiver<MediaSample>,
        cancel_rx: watch::Receiver<bool>,
    ) {
        let mut video: Option<VideoDecoder> = None;
        let mut last_idr_request: Option<std::time::Instant> = None;
        loop {
            if *cancel_rx.borrow() {
                break;
            }
            let sample = match sample_rx.blocking_recv() {
                Some(sample) => sample,
                None => break,
            };
            match sample {
                MediaSample::Video { codec, data, .. } => {
                    let needs_new = match video.as_ref() {
                        Some(existing) => existing.codec() != codec,
                        None => true,
                    };
                    if needs_new {
                        match VideoDecoder::new(codec) {
                            Ok(fresh) => {
                                video = Some(fresh);
                            }
                            Err(err) => {
                                tracing::warn!("[mirror-linux] video decoder init failed: {err:#}");
                                continue;
                            }
                        }
                    }
                    let Some(decoder) = video.as_mut() else {
                        continue;
                    };
                    if decoder.wants_keyframe() {
                        let now = std::time::Instant::now();
                        let due = last_idr_request.is_none_or(|t| {
                            now.duration_since(t) >= std::time::Duration::from_millis(400)
                        });
                        if due {
                            last_idr_request = Some(now);
                            self.shared.request_idr();
                        }
                    }
                    for frame in decoder.push(&data) {
                        self.shared
                            .push_frame(frame.width, frame.height, frame.pixels);
                        self.shared.repaint();
                    }
                }
                MediaSample::Audio { .. } => {
                    let pcm = self.audio_decode.push(sample);
                    if let Some(out) = self.audio_out.as_ref() {
                        out.push(pcm);
                    }
                }
            }
        }
    }
}

/// Runs the IPC reader/writer and WFD sink inside the given tokio runtime.
async fn ipc_task(
    port: u16,
    token: String,
    shared: Arc<Shared>,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<PluginCommand>,
    sample_tx: tokio_mpsc::Sender<MediaSample>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let client = match IpcClient::connect(port, &token).await {
        Ok(client) => client,
        Err(err) => {
            tracing::error!("[mirror-linux] IPC connect failed: {err:#}");
            shared.set_error(format!("连接宿主失败：{err}"));
            shared.request_close();
            return;
        }
    };
    let (mut reader, mut writer) = client.split();

    let mut writer_cancel = cancel_rx.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = wait_cancel(&mut writer_cancel) => break,
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if let Err(err) = writer.send(&cmd).await {
                        tracing::warn!("[mirror-linux] IPC send failed: {err:#}");
                        break;
                    }
                }
            }
        }
    });

    let mut sink_cancel: Option<watch::Sender<bool>> = None;
    let mut sink_task: Option<tokio::task::JoinHandle<()>> = None;

    loop {
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel_rx) => break,
            event = reader.recv() => {
                let event = match event {
                    Ok(Some(event)) => event,
                    Ok(None) => {
                        tracing::info!("[mirror-linux] host closed IPC");
                        break;
                    }
                    Err(err) => {
                        tracing::warn!("[mirror-linux] IPC read failed: {err:#}");
                        break;
                    }
                };
                match event {
                    HostEvent::ScreenUpdate {
                        device_name,
                        session_id,
                        screen_id,
                        width,
                        height,
                        app_name,
                        volume,
                        supports_volume,
                        ..
                    } => {
                        tracing::info!(
                            "[mirror-linux] screen update {device_name} {width}x{height} sid={session_id} scid={screen_id}"
                        );
                        shared.update_session(|s| {
                            s.device_name = device_name;
                            s.session_id = session_id;
                            s.screen_id = screen_id;
                            s.width = width;
                            s.height = height;
                            s.app_name = app_name;
                            s.volume = volume;
                            s.supports_volume = supports_volume;
                            s.session_ready = true;
                        });
                        shared.set_status("已连接设备，等待画面…");
                        if supports_volume
                            && let Ok(slot) = shared.audio.lock()
                            && let Some(audio) = slot.as_ref()
                        {
                            audio.set_volume((volume as f32 / 100.0).clamp(0.0, 1.0));
                        }
                        shared.repaint();
                    }
                    HostEvent::ScreenResize {
                        session_id,
                        screen_id,
                        width,
                        height,
                        ..
                    } => {
                        tracing::info!("[mirror-linux] screen resize {width}x{height}");
                        shared.update_session(|s| {
                            s.session_id = session_id;
                            s.screen_id = screen_id;
                            s.width = width;
                            s.height = height;
                        });
                    }
                    HostEvent::MediaEndpoint {
                        session_id,
                        screen_id,
                        host,
                        port,
                        codec,
                    } => {
                        shared.update_session(|s| {
                            s.session_id = session_id;
                            s.screen_id = screen_id;
                        });
                        let Ok(peer_ip) = host.parse::<Ipv4Addr>() else {
                            tracing::warn!("[mirror-linux] invalid media host: {host}");
                            shared.set_error(format!("无效的投屏地址：{host}"));
                            continue;
                        };
                        if let Some(cancel) = sink_cancel.take() {
                            let _ = cancel.send(true);
                        }
                        if let Some(task) = sink_task.take() {
                            task.abort();
                        }
                        let (new_cancel_tx, sink_rx) = watch::channel(false);
                        sink_cancel = Some(new_cancel_tx);
                        let cfg = WfdSinkConfig {
                            peer_ip,
                            peer_port: port,
                            local_ip: Ipv4Addr::UNSPECIFIED,
                            prefer_tcp_interleaved: false,
                            support_hevc: codec.eq_ignore_ascii_case("hevc"),
                        };
                        let tx = sample_tx.clone();
                        let (new_idr_tx, idr_rx) = tokio_mpsc::channel::<()>(8);
                        shared.set_idr_sender(new_idr_tx);
                        let shared_c = shared.clone();
                        sink_task = Some(tokio::spawn(async move {
                            tracing::info!(
                                "[mirror-linux] starting WFD sink to {peer_ip}:{port} codec={codec}"
                            );
                            let result = run_wfd_sink(cfg, tx, idr_rx, sink_rx).await;
                            if let Err(err) = result {
                                tracing::warn!("[mirror-linux] WFD sink ended: {err:#}");
                                shared_c.set_error(format!("投屏流中断：{err}"));
                            }
                        }));
                        shared.set_status("正在接收投屏流…");
                    }
                    HostEvent::AudioFocus {
                        muted,
                        package_name,
                        ..
                    } => {
                        tracing::info!("[mirror-linux] audio focus muted={muted} pkg={package_name}");
                        shared
                            .host_audio_muted
                            .store(muted, std::sync::atomic::Ordering::SeqCst);
                        shared.apply_audio_mute();
                    }
                    HostEvent::RecentApps { .. } | HostEvent::Telemetry { .. } => {}
                    HostEvent::Log { message } => {
                        tracing::info!("[mirror-linux] host: {message}");
                    }
                    HostEvent::Disconnected { reason } => {
                        tracing::info!("[mirror-linux] host disconnected: {reason}");
                        shared.set_error(format!("设备已断开：{reason}"));
                        shared.request_close();
                        break;
                    }
                }
            }
        }
    }

    if let Some(cancel) = sink_cancel.take() {
        let _ = cancel.send(true);
    }
    if let Some(task) = sink_task.take() {
        let _ = task.await;
    }
    writer_task.abort();
    let _ = shared.cancel_tx.send(true);
    shared.request_close();
}

async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

pub fn run() -> Result<()> {
    let args = Args::parse();
    init_logging(&args.log_dir);
    let token = std::env::var("MI_MIRROR_IPC_TOKEN")
        .context("MI_MIRROR_IPC_TOKEN is not set by the host")?;
    let mouse_map = parse_mouse_map();
    ffmpeg_next::init().context("ffmpeg init")?;
    tracing::info!(
        "[mirror-linux] starting pid={} port={} runtime={} log={}",
        std::process::id(),
        args.ipc_port,
        args.runtime_dir.display(),
        args.log_dir.display()
    );

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .thread_name("mirror-ipc")
        .build()
        .context("build tokio runtime")?;

    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel::<PluginCommand>();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let shared = Shared::new(cmd_tx.clone(), cancel_tx.clone(), mouse_map);
    let (sample_tx, sample_rx) = tokio_mpsc::channel::<MediaSample>(128);

    let ipc_shared = shared.clone();
    let ipc_cancel = cancel_rx.clone();
    let ipc_port = args.ipc_port;
    std::thread::Builder::new()
        .name("mirror-ipc".into())
        .spawn(move || {
            runtime.block_on(ipc_task(
                ipc_port, token, ipc_shared, cmd_rx, sample_tx, ipc_cancel,
            ));
        })
        .context("spawn IPC thread")?;

    let audio_out = AudioOutput::start(0.8).map(Arc::new);
    if audio_out.is_none() {
        tracing::warn!("[mirror-linux] no ALSA playback device; running silently");
    }
    if let Ok(mut slot) = shared.audio.lock() {
        *slot = audio_out.clone();
    }
    let decode = DecodeThread {
        shared: shared.clone(),
        audio_decode: AudioDecoder::new(),
        audio_out,
    };
    let decode_cancel = cancel_rx.clone();
    std::thread::Builder::new()
        .name("mirror-decode".into())
        .spawn(move || decode.run(sample_rx, decode_cancel))
        .context("spawn decode thread")?;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([420.0, 900.0])
            .with_min_inner_size([240.0, 320.0])
            .with_title("妙享桌面")
            .with_app_id("mi-mirror-linux"),
        ..Default::default()
    };
    let ui_shared = shared.clone();
    let eframe_result = eframe::run_native(
        "妙享桌面",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, ui_shared)))),
    );
    // Give the IPC writer a brief window to flush CloseScreen before shutting down.
    std::thread::sleep(std::time::Duration::from_millis(250));
    let _ = cancel_tx.send(true);
    tracing::info!("[mirror-linux] UI loop exited: {eframe_result:?}");
    eframe_result.map_err(|err| anyhow::anyhow!("eframe: {err}"))
}
