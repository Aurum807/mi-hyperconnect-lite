//! Shared state between the IPC/network/decode background tasks and the
//! egui window thread.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::watch;

use crate::linux::ipc::PluginCommand;

/// Latest decoded frame ready for display.
pub struct FrameSlot {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Connection status shown in the window.
#[derive(Clone, Debug, Default)]
pub struct SessionInfo {
    pub device_name: String,
    pub session_id: u64,
    pub screen_id: u32,
    pub width: u32,
    pub height: u32,
    pub app_name: String,
    pub supports_volume: bool,
    pub volume: i32,
    pub session_ready: bool,
}

pub struct Shared {
    pub frame: Mutex<Option<FrameSlot>>,
    pub session: Mutex<SessionInfo>,
    pub status: Mutex<String>,
    pub error: Mutex<Option<String>>,
    pub close_requested: AtomicBool,
    pub first_frame_sent: AtomicBool,
    pub ctx: Mutex<Option<egui::Context>>,
    /// Commands sent to the IPC writer task.
    pub cmd_tx: tokio_mpsc::UnboundedSender<PluginCommand>,
    /// Requests an IDR keyframe from the WFD sink task (set once the endpoint arrives).
    pub idr_tx: Mutex<Option<tokio_mpsc::Sender<()>>>,
    /// Stops the WFD sink and IPC tasks when set to true.
    pub cancel_tx: watch::Sender<bool>,
    /// Mouse button mapping from `MI_MIRROR_MOUSE`: [right, middle, side1, side2].
    pub mouse_map: [u8; 4],
    /// Audio playback control shared with the decode thread.
    pub audio: Mutex<Option<Arc<crate::linux::audio_out::AudioOutput>>>,
    pub host_audio_muted: AtomicBool,
    pub local_audio_muted: AtomicBool,
}

impl Shared {
    pub fn new(
        cmd_tx: tokio_mpsc::UnboundedSender<PluginCommand>,
        cancel_tx: watch::Sender<bool>,
        mouse_map: [u8; 4],
    ) -> Arc<Self> {
        Arc::new(Self {
            frame: Mutex::new(None),
            session: Mutex::new(SessionInfo::default()),
            status: Mutex::new("正在连接设备…".into()),
            error: Mutex::new(None),
            close_requested: AtomicBool::new(false),
            first_frame_sent: AtomicBool::new(false),
            ctx: Mutex::new(None),
            cmd_tx,
            idr_tx: Mutex::new(None),
            cancel_tx,
            mouse_map,
            audio: Mutex::new(None),
            host_audio_muted: AtomicBool::new(false),
            local_audio_muted: AtomicBool::new(false),
        })
    }

    pub fn set_ctx(&self, ctx: egui::Context) {
        if let Ok(mut slot) = self.ctx.lock() {
            *slot = Some(ctx);
        }
    }

    pub fn repaint(&self) {
        if let Ok(slot) = self.ctx.lock()
            && let Some(ctx) = slot.as_ref()
        {
            ctx.request_repaint();
        }
    }

    pub fn set_status(&self, text: impl Into<String>) {
        if let Ok(mut s) = self.status.lock() {
            *s = text.into();
        }
        self.repaint();
    }

    pub fn set_error(&self, text: impl Into<String>) {
        if let Ok(mut e) = self.error.lock() {
            *e = Some(text.into());
        }
        self.repaint();
    }

    pub fn request_close(&self) {
        self.close_requested.store(true, Ordering::SeqCst);
        self.repaint();
    }

    pub fn send(&self, cmd: PluginCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn set_idr_sender(&self, tx: tokio_mpsc::Sender<()>) {
        if let Ok(mut slot) = self.idr_tx.lock() {
            *slot = Some(tx);
        }
    }

    pub fn request_idr(&self) {
        if let Ok(slot) = self.idr_tx.lock()
            && let Some(tx) = slot.as_ref()
        {
            let _ = tx.try_send(());
        }
    }

    pub fn first_frame_pending(&self) -> bool {
        !self.first_frame_sent.load(Ordering::SeqCst)
    }

    pub fn mark_first_frame_sent(&self) {
        self.first_frame_sent.store(true, Ordering::SeqCst);
    }

    pub fn push_frame(&self, width: u32, height: u32, pixels: Vec<u8>) {
        if let Ok(mut slot) = self.frame.lock() {
            *slot = Some(FrameSlot {
                width,
                height,
                pixels,
            });
        }
    }

    pub fn session_snapshot(&self) -> SessionInfo {
        self.session.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn update_session(&self, f: impl FnOnce(&mut SessionInfo)) {
        if let Ok(mut s) = self.session.lock() {
            f(&mut s);
        }
    }

    pub fn apply_audio_mute(&self) {
        let muted = self.host_audio_muted.load(Ordering::SeqCst)
            || self.local_audio_muted.load(Ordering::SeqCst);
        if let Ok(slot) = self.audio.lock()
            && let Some(audio) = slot.as_ref()
        {
            audio.set_muted(muted);
        }
    }
}
