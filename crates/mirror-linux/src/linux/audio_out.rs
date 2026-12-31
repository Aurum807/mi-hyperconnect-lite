//! ALSA playback worker for mirror audio. Decoded 48 kHz stereo S16 PCM is sent
//! over a bounded channel; the worker thread owns the blocking `snd_pcm_t`
//! handle and drops excess samples when the device is unavailable or slow.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender, TrySendError},
};
use std::thread::JoinHandle;
use std::time::Duration;

use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};

use mi_core::mirror::PlaybackVolume;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
const QUEUE_FRAMES: usize = 24;

pub struct AudioOutput {
    tx: SyncSender<Vec<i16>>,
    volume: Arc<Mutex<PlaybackVolume>>,
    muted: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl AudioOutput {
    /// Opens the default ALSA playback device and spawns the playback thread.
    /// Returns `None` when no audio device is available; video playback
    /// continues silently in that case.
    pub fn start(volume: f32) -> Option<Self> {
        let pcm = PCM::new("default", Direction::Playback, false).ok()?;
        {
            let hwp = HwParams::any(&pcm).ok()?;
            hwp.set_channels(CHANNELS).ok()?;
            hwp.set_rate(SAMPLE_RATE, ValueOr::Nearest).ok()?;
            hwp.set_format(Format::s16()).ok()?;
            hwp.set_access(Access::RWInterleaved).ok()?;
            pcm.hw_params(&hwp).ok()?;
            let _ = pcm.prepare();
        }
        let (tx, rx) = mpsc::sync_channel::<Vec<i16>>(QUEUE_FRAMES);
        let volume = Arc::new(Mutex::new(PlaybackVolume::new(volume)));
        let muted = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let volume_t = volume.clone();
        let muted_t = muted.clone();
        let shutdown_t = shutdown.clone();
        let handle = std::thread::Builder::new()
            .name("mirror-audio".into())
            .spawn(move || {
                let io = match pcm.io_i16() {
                    Ok(io) => io,
                    Err(err) => {
                        tracing::warn!("[mirror-linux] ALSA io_i16 unavailable: {err}");
                        return;
                    }
                };
                let channels = CHANNELS as usize;
                while !shutdown_t.load(Ordering::Relaxed) {
                    let chunk = match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(chunk) => chunk,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let gain = if muted_t.load(Ordering::Relaxed) {
                        0.0
                    } else {
                        volume_t.lock().map(|v| v.gain()).unwrap_or(0.0)
                    };
                    let mut samples = chunk;
                    if (gain - 1.0).abs() > f32::EPSILON {
                        for s in &mut samples {
                            *s = (*s as f32 * gain)
                                .clamp(f32::from(i16::MIN), f32::from(i16::MAX))
                                .round() as i16;
                        }
                    }
                    let mut offset = 0;
                    let mut failures = 0u32;
                    while offset < samples.len() && !shutdown_t.load(Ordering::Relaxed) {
                        match io.writei(&samples[offset..]) {
                            Ok(0) => {
                                failures += 1;
                                if failures > 8 {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            Ok(frames_written) => {
                                offset += frames_written * channels;
                                failures = 0;
                            }
                            Err(err) => {
                                failures += 1;
                                tracing::trace!("[mirror-linux] ALSA writei: {err}");
                                if pcm.try_recover(err, true).is_err() {
                                    let _ = pcm.prepare();
                                }
                                if failures > 8 {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(10));
                            }
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            tx,
            volume,
            muted,
            shutdown,
            handle: Some(handle),
        })
    }

    /// Queues interleaved stereo S16 at 48 kHz; drops the newest chunk when the
    /// queue is full so audio latency never grows unbounded.
    pub fn push(&self, samples: Vec<i16>) {
        if samples.is_empty() {
            return;
        }
        match self.tx.try_send(samples) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    pub fn set_volume(&self, gain: f32) {
        if let Ok(mut v) = self.volume.lock() {
            v.set(gain);
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
