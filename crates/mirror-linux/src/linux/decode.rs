//! FFmpeg (libavcodec/libswscale/libswresample) video + audio decoding for the
//! Linux Mirror shell. Video arrives as Annex-B H.264/HEVC access units from
//! `mi_core::mirror::run_wfd_sink`, audio as raw AAC-LC access units (an ADTS
//! header is re-added before decoding) or WFD LPCM (`AudioCodec::Lpcm`).

use anyhow::{Context, Result, anyhow};
use ffmpeg::ChannelLayout;
use ffmpeg::codec::Flags as CodecFlags;
use ffmpeg::format::sample::Type as SampleType;
use ffmpeg::format::{Pixel, Sample};
use ffmpeg::software::resampling;
use ffmpeg::software::scaling;
use ffmpeg_next as ffmpeg;

use mi_core::mirror::ts;
use mi_core::mirror::{AudioCodec, MediaSample, VideoCodec};

/// A decoded, tightly packed RGBA frame ready for `egui::ColorImage`.
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn is_again(err: ffmpeg::Error) -> bool {
    matches!(err, ffmpeg::Error::Other { errno } if errno == ffmpeg::error::EAGAIN)
}

/// Stateful video decoder converting Annex-B access units (H.264 or HEVC)
/// into RGBA8888 frames.
pub struct VideoDecoder {
    codec: VideoCodec,
    decoder: ffmpeg::decoder::Video,
    scaler: Option<scaling::Context>,
    src_width: u32,
    src_height: u32,
    src_format: Pixel,
    rgba: ffmpeg::frame::Video,
    out: Vec<u8>,
    waiting_keyframe: bool,
    frames_decoded: u64,
}

impl VideoDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self> {
        ffmpeg::init().context("ffmpeg init")?;
        let id = match codec {
            VideoCodec::H264 => ffmpeg::codec::Id::H264,
            VideoCodec::Hevc => ffmpeg::codec::Id::HEVC,
        };
        let found = ffmpeg::decoder::find(id).ok_or_else(|| anyhow!("decoder {id:?} not found"))?;
        let mut ctx = ffmpeg::codec::Context::new_with_codec(found);
        ctx.set_flags(CodecFlags::LOW_DELAY);
        let decoder = ctx.decoder().video().context("open video decoder")?;
        Ok(Self {
            codec,
            decoder,
            scaler: None,
            src_width: 0,
            src_height: 0,
            src_format: Pixel::None,
            rgba: ffmpeg::frame::Video::empty(),
            out: Vec::new(),
            waiting_keyframe: true,
            frames_decoded: 0,
        })
    }

    #[allow(dead_code)]
    pub fn frames_decoded(&self) -> u64 {
        self.frames_decoded
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Returns false while the decoder drops non-keyframe access units
    /// ahead of the first decodable frame; callers then request an IDR.
    pub fn wants_keyframe(&self) -> bool {
        self.waiting_keyframe
    }

    /// Feeds one Annex-B access unit and returns every decoded frame produced.
    pub fn push(&mut self, annex_b: &[u8]) -> Vec<RgbaFrame> {
        if annex_b.is_empty() {
            return Vec::new();
        }
        if self.waiting_keyframe {
            if !ts::contains_keyframe(self.codec, annex_b) {
                return Vec::new();
            }
            self.waiting_keyframe = false;
            tracing::debug!(
                "[mirror-linux] first keyframe received ({} bytes)",
                annex_b.len()
            );
        }
        let packet = ffmpeg::codec::packet::Packet::copy(annex_b);
        let mut frames = Vec::new();
        if let Err(err) = self.decoder.send_packet(&packet)
            && !is_again(err)
        {
            tracing::debug!("[mirror-linux] video send_packet: {err}");
            self.waiting_keyframe = true;
            self.decoder.flush();
            return frames;
        }
        self.drain_into(&mut frames);
        frames
    }

    fn drain_into(&mut self, frames: &mut Vec<RgbaFrame>) {
        loop {
            let mut frame = ffmpeg::frame::Video::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    if let Some(rgba) = self.convert(&frame) {
                        self.frames_decoded = self.frames_decoded.wrapping_add(1);
                        frames.push(rgba);
                    }
                }
                Err(ffmpeg::Error::Eof) => break,
                Err(err) if is_again(err) => break,
                Err(err) => {
                    tracing::debug!("[mirror-linux] video receive_frame: {err}");
                    break;
                }
            }
        }
    }

    fn convert(&mut self, frame: &ffmpeg::frame::Video) -> Option<RgbaFrame> {
        let width = frame.width();
        let height = frame.height();
        if width == 0 || height == 0 {
            return None;
        }
        let format = frame.format();
        let needs_scaler = self.scaler.is_none()
            || self.src_width != width
            || self.src_height != height
            || self.src_format != format;
        if needs_scaler {
            let scaler = scaling::Context::get(
                format,
                width,
                height,
                Pixel::RGBA,
                width,
                height,
                scaling::Flags::BILINEAR,
            )
            .ok()?;
            self.scaler = Some(scaler);
            self.src_width = width;
            self.src_height = height;
            self.src_format = format;
            self.rgba = ffmpeg::frame::Video::new(Pixel::RGBA, width, height);
        }
        let scaler = self.scaler.as_mut()?;
        if scaler.run(frame, &mut self.rgba).is_err() {
            return None;
        }
        let stride = self.rgba.stride(0);
        let row_bytes = width as usize * 4;
        let src = self.rgba.data(0);
        let rows = height as usize;
        let need = row_bytes.checked_mul(rows)?;
        self.out.clear();
        self.out.reserve(need);
        if stride == row_bytes {
            let len = need.min(src.len());
            self.out.extend_from_slice(&src[..len]);
            self.out.resize(need, 0);
        } else {
            for y in 0..rows {
                let start = y * stride;
                let end = (start + row_bytes).min(src.len());
                if start < end {
                    self.out.extend_from_slice(&src[start..end]);
                } else {
                    self.out.resize(self.out.len() + row_bytes, 0);
                }
            }
            self.out.resize(need, 0);
        }
        Some(RgbaFrame {
            width,
            height,
            pixels: self.out.clone(),
        })
    }
}

/// Stateful audio decoder converting AAC-LC access units and WFD LPCM into
/// interleaved S16 stereo PCM at 48 kHz (the fixed ALSA output format).
pub struct AudioDecoder {
    decoder: Option<ffmpeg::decoder::Audio>,
    resampler: Option<resampling::Context>,
    resampler_rate: u32,
    resampler_channels: u16,
}

impl AudioDecoder {
    pub fn new() -> Self {
        Self {
            decoder: None,
            resampler: None,
            resampler_rate: 0,
            resampler_channels: 0,
        }
    }

    /// Decodes one sample; returns interleaved stereo S16 at 48 kHz.
    pub fn push(&mut self, sample: MediaSample) -> Vec<i16> {
        match sample {
            MediaSample::Audio {
                codec,
                sample_rate,
                channels,
                data,
                ..
            } => match codec {
                AudioCodec::Lpcm => {
                    let mut pcm = Vec::with_capacity(data.len() / 2);
                    for chunk in data.chunks_exact(2) {
                        pcm.push(i16::from_le_bytes([chunk[0], chunk[1]]));
                    }
                    if pcm.is_empty() {
                        return Vec::new();
                    }
                    let stereo = stereo_from_s16(&pcm, channels.max(1));
                    self.resample_s16(stereo, sample_rate.max(1))
                }
                AudioCodec::AacAdts | AudioCodec::AacLatm => {
                    let Some(adts) = mi_core::mirror::wrap_aac_adts(&data, sample_rate, channels)
                    else {
                        return Vec::new();
                    };
                    if !self.ensure_decoder(sample_rate, channels) {
                        return Vec::new();
                    }
                    let Some(mut decoder) = self.decoder.take() else {
                        return Vec::new();
                    };
                    let packet = ffmpeg::codec::packet::Packet::copy(&adts);
                    if let Err(err) = decoder.send_packet(&packet)
                        && !is_again(err)
                    {
                        tracing::trace!("[mirror-linux] audio send_packet: {err}");
                        self.decoder = Some(decoder);
                        return Vec::new();
                    }
                    let mut out = Vec::new();
                    loop {
                        let mut frame = ffmpeg::frame::Audio::empty();
                        match decoder.receive_frame(&mut frame) {
                            Ok(()) => self.collect_audio_frame(&frame, &mut out),
                            Err(ffmpeg::Error::Eof) => break,
                            Err(err) if is_again(err) => break,
                            Err(_) => break,
                        }
                    }
                    self.decoder = Some(decoder);
                    out
                }
            },
            MediaSample::Video { .. } => Vec::new(),
        }
    }

    fn ensure_decoder(&mut self, _sample_rate: u32, channels: u8) -> bool {
        if self.decoder.is_some() {
            return true;
        }
        let Some(codec) = ffmpeg::decoder::find(ffmpeg::codec::Id::AAC) else {
            tracing::warn!("[mirror-linux] AAC decoder not available");
            return false;
        };
        let ctx = ffmpeg::codec::Context::new_with_codec(codec);
        let mut decoder = match ctx.decoder().audio() {
            Ok(d) => d,
            Err(err) => {
                tracing::warn!("[mirror-linux] open AAC decoder failed: {err}");
                return false;
            }
        };
        decoder.request_format(Sample::I16(SampleType::Packed));
        if let Some(layout) = channel_layout_for(channels) {
            decoder.set_channel_layout(layout);
        }
        self.decoder = Some(decoder);
        true
    }

    fn collect_audio_frame(&mut self, frame: &ffmpeg::frame::Audio, out: &mut Vec<i16>) {
        let rate = frame.rate().max(1);
        let channels = frame.channels().max(1);
        let frames = frame.samples();
        if frames == 0 {
            return;
        }
        let interleaved: Vec<i16> = match frame.format() {
            Sample::I16(_) => read_i16_frame(frame, frames, channels),
            Sample::I32(_) => read_i32_frame(frame, frames, channels),
            Sample::F32(_) => read_f32_frame(frame, frames, channels),
            Sample::F64(_) => read_f64_frame(frame, frames, channels),
            Sample::U8(_) => read_u8_frame(frame, frames, channels),
            _ => Vec::new(),
        };
        if interleaved.is_empty() {
            return;
        }
        let stereo = stereo_from_s16(&interleaved, channels as u8);
        out.extend(self.resample_s16(stereo, rate));
    }

    fn resample_s16(&mut self, stereo: Vec<i16>, rate: u32) -> Vec<i16> {
        if rate == 48_000 || stereo.is_empty() {
            return stereo;
        }
        if self.resampler_rate != rate || self.resampler_channels != 2 {
            match resampling::Context::get(
                Sample::I16(SampleType::Packed),
                ChannelLayout::STEREO,
                rate,
                Sample::I16(SampleType::Packed),
                ChannelLayout::STEREO,
                48_000,
            ) {
                Ok(ctx) => {
                    self.resampler = Some(ctx);
                    self.resampler_rate = rate;
                    self.resampler_channels = 2;
                }
                Err(err) => {
                    tracing::warn!("[mirror-linux] resampler init failed: {err}");
                    return stereo;
                }
            }
        }
        let Some(ctx) = self.resampler.as_mut() else {
            return stereo;
        };
        let frames = stereo.len() / 2;
        let mut input = ffmpeg::frame::Audio::new(
            Sample::I16(SampleType::Packed),
            frames,
            ChannelLayout::STEREO,
        );
        input.set_rate(rate);
        {
            let data = input.data_mut(0);
            let bytes = frames * 4;
            for (i, s) in stereo.iter().take(frames * 2).enumerate() {
                let off = i * 2;
                if off + 2 <= bytes.min(data.len()) {
                    data[off..off + 2].copy_from_slice(&s.to_le_bytes());
                }
            }
        }
        let mut output = ffmpeg::frame::Audio::empty();
        if let Err(err) = ctx.run(&input, &mut output) {
            tracing::trace!("[mirror-linux] resample run: {err}");
            return stereo;
        }
        let out_frames = output.samples();
        let out_data = output.data(0);
        let mut out = Vec::with_capacity(out_frames * 2);
        for chunk in out_data.chunks_exact(2).take(out_frames * 2) {
            out.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        out
    }
}

fn plane_bytes(frame: &ffmpeg::frame::Audio, plane: usize) -> &[u8] {
    if plane < frame.planes() {
        frame.data(plane)
    } else {
        &[]
    }
}

fn read_i16_frame(frame: &ffmpeg::frame::Audio, frames: usize, channels: u16) -> Vec<i16> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames * ch);
    if frame.is_planar() {
        for c in 0..ch {
            let data = plane_bytes(frame, c);
            for chunk in data.chunks_exact(2).take(frames) {
                out.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
        }
        return interleave_planar(out, frames, ch);
    }
    let data = frame.data(0);
    for chunk in data.chunks_exact(2).take(frames * ch) {
        out.push(i16::from_le_bytes([chunk[0], chunk[1]]));
    }
    out
}

fn read_i32_frame(frame: &ffmpeg::frame::Audio, frames: usize, channels: u16) -> Vec<i16> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames * ch);
    if frame.is_planar() {
        for c in 0..ch {
            let data = plane_bytes(frame, c);
            for chunk in data.chunks_exact(4).take(frames) {
                let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                out.push((v >> 16) as i16);
            }
        }
        return interleave_planar(out, frames, ch);
    }
    let data = frame.data(0);
    for chunk in data.chunks_exact(4).take(frames * ch) {
        let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        out.push((v >> 16) as i16);
    }
    out
}

fn read_f32_frame(frame: &ffmpeg::frame::Audio, frames: usize, channels: u16) -> Vec<i16> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames * ch);
    if frame.is_planar() {
        for c in 0..ch {
            let data = plane_bytes(frame, c);
            for chunk in data.chunks_exact(4).take(frames) {
                let f = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                out.push((f.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
            }
        }
        return interleave_planar(out, frames, ch);
    }
    let data = frame.data(0);
    for chunk in data.chunks_exact(4).take(frames * ch) {
        let f = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        out.push((f.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
    }
    out
}

fn read_f64_frame(frame: &ffmpeg::frame::Audio, frames: usize, channels: u16) -> Vec<i16> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames * ch);
    if frame.is_planar() {
        for c in 0..ch {
            let data = plane_bytes(frame, c);
            for chunk in data.chunks_exact(8).take(frames) {
                let f = f64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ]);
                out.push((f.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
            }
        }
        return interleave_planar(out, frames, ch);
    }
    let data = frame.data(0);
    for chunk in data.chunks_exact(8).take(frames * ch) {
        let f = f64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        out.push((f.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
    }
    out
}

fn read_u8_frame(frame: &ffmpeg::frame::Audio, frames: usize, channels: u16) -> Vec<i16> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames * ch);
    if frame.is_planar() {
        for c in 0..ch {
            let data = plane_bytes(frame, c);
            for &b in data.iter().take(frames) {
                out.push(((b as i16) - 128) << 8);
            }
        }
        return interleave_planar(out, frames, ch);
    }
    let data = frame.data(0);
    for &b in data.iter().take(frames * ch) {
        out.push(((b as i16) - 128) << 8);
    }
    out
}

/// Converts per-channel planar buffers (channel-major) into interleaved order.
fn interleave_planar(planar: Vec<i16>, frames: usize, channels: usize) -> Vec<i16> {
    if channels <= 1 {
        return planar;
    }
    let mut out = Vec::with_capacity(planar.len());
    for i in 0..frames {
        for c in 0..channels {
            let idx = c * frames + i;
            if let Some(&s) = planar.get(idx) {
                out.push(s);
            }
        }
    }
    out
}

fn stereo_from_s16(pcm: &[i16], channels: u8) -> Vec<i16> {
    match channels {
        0 | 1 => {
            let mut v = Vec::with_capacity(pcm.len() * 2);
            for &s in pcm {
                v.push(s);
                v.push(s);
            }
            v
        }
        2 => pcm.to_vec(),
        n => pcm
            .chunks_exact(n as usize)
            .flat_map(|c| [c[0], c[1]])
            .collect(),
    }
}

fn channel_layout_for(channels: u8) -> Option<ChannelLayout> {
    match channels {
        1 => Some(ChannelLayout::MONO),
        2 => Some(ChannelLayout::STEREO),
        _ => Some(ChannelLayout::default(i32::from(channels))),
    }
}
