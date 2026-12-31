//! RTP packet unwrapper, low-latency reorder/NACK tracker, and MPEG-TS demultiplexer for
//! Xiaomi WFD / Miracast streams (protocol details ported from CakeAL `mc-mirror`).

use std::time::{Duration, Instant};

use super::audio::{AdtsStream, AudioAccessUnit, AudioStreamFormat, decode_wfd_pcm};

const TS_PACKET_LEN: usize = 188;
const TS_SYNC_BYTE: u8 = 0x47;
const MAX_PES_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const MAX_TS_RESYNC_BUFFER_BYTES: usize = 512 * 1024;

/// Holds a full IDR burst (~120 RTP packets) so out-of-order packets inside a
/// keyframe burst are not prematurely evicted.
const RTP_REORDER_CAPACITY: usize = 128;
/// Short hold window for UDP Wi-Fi packet swaps and fast LAN NACK replies.
const RTP_REORDER_MAX_HOLD: Duration = Duration::from_millis(18);
/// Send the first RTCP Generic NACK immediately on detecting a sequence gap.
const RTP_NACK_INITIAL_DELAY: Duration = Duration::ZERO;
/// Retry NACK once if the first request or its retransmission was lost.
const RTP_NACK_RETRY_DELAY: Duration = Duration::from_millis(10);
const RTP_REORDER_RESET_JUMP: i16 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCodec {
    AacAdts,
    AacLatm,
    Lpcm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaSample {
    Video {
        codec: VideoCodec,
        pts_90k: Option<u64>,
        data: Vec<u8>,
    },
    Audio {
        codec: AudioCodec,
        sample_rate: u32,
        channels: u8,
        pts_90k: Option<u64>,
        data: Vec<u8>,
    },
}

/// Parsed RTP header fields and payload slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtpPacket<'a> {
    pub payload_type: u8,
    pub marker: bool,
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: &'a [u8],
}

/// Parses an RTP v2 packet (CSRC, extension and padding stripped).
#[must_use]
pub fn parse_rtp_packet(packet: &[u8]) -> Option<RtpPacket<'_>> {
    if packet.len() < 12 || (packet[0] >> 6) != 2 {
        return None;
    }
    let has_padding = (packet[0] & 0x20) != 0;
    let has_ext = (packet[0] & 0x10) != 0;
    let cc = usize::from(packet[0] & 0x0f);
    let mut offset = 12 + cc * 4;
    if offset > packet.len() {
        return None;
    }
    if has_ext {
        if offset + 4 > packet.len() {
            return None;
        }
        let ext_words = usize::from(u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]));
        offset += 4 + ext_words * 4;
        if offset > packet.len() {
            return None;
        }
    }
    let mut end = packet.len();
    if has_padding {
        let pad = usize::from(packet[end - 1]);
        if pad == 0 || end - offset < pad {
            return None;
        }
        end -= pad;
    }
    Some(RtpPacket {
        payload_type: packet[1] & 0x7f,
        marker: (packet[1] & 0x80) != 0,
        sequence: u16::from_be_bytes([packet[2], packet[3]]),
        timestamp: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
        ssrc: u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]),
        payload: &packet[offset..end],
    })
}

/// Unwraps a standard RFC 3550 RTP packet and returns its payload slice (usually 1..N 188-byte TS packets).
pub fn unwrap_rtp_payload(packet: &[u8]) -> Option<&[u8]> {
    parse_rtp_packet(packet).map(|rtp| rtp.payload)
}

/// Counters recorded by [`RtpReorderBuffer`] over a diagnostic window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RtpReorderStats {
    pub packets: u64,
    pub reordered: u64,
    pub duplicates: u64,
    pub expired: u64,
    pub lost_packets: u64,
    pub max_jump: u16,
}

/// Low-latency RTP sequence reorder buffer and NACK/RR tracker for UDP WFD streams.
#[derive(Debug, Default)]
pub struct RtpReorderBuffer {
    next_seq: Option<u16>,
    pending: Vec<(u16, Instant, Vec<u8>)>,
    nack_sent: Vec<(u16, Instant, u8)>,
    lost_since_check: u16,
    last_ssrc: Option<u32>,
    base_seq: u32,
    max_seq: u16,
    cycles: u32,
    received: u32,
    expected_prior: u32,
    received_prior: u32,
    stats: RtpReorderStats,
}

impl RtpReorderBuffer {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_seq: None,
            pending: Vec::new(),
            nack_sent: Vec::new(),
            lost_since_check: 0,
            last_ssrc: None,
            base_seq: 0,
            max_seq: 0,
            cycles: 0,
            received: 0,
            expected_prior: 0,
            received_prior: 0,
            stats: RtpReorderStats {
                packets: 0,
                reordered: 0,
                duplicates: 0,
                expired: 0,
                lost_packets: 0,
                max_jump: 0,
            },
        }
    }

    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    #[must_use]
    pub const fn last_ssrc(&self) -> Option<u32> {
        self.last_ssrc
    }

    pub fn take_lost_count(&mut self) -> u16 {
        std::mem::take(&mut self.lost_since_check)
    }

    pub fn take_stats(&mut self) -> RtpReorderStats {
        std::mem::take(&mut self.stats)
    }

    #[allow(clippy::cast_possible_wrap)]
    fn seq_delta(seq: u16, expected: u16) -> i16 {
        seq.wrapping_sub(expected) as i16
    }

    fn record_rr_seq(&mut self, seq: u16) {
        if self.received == 0 {
            self.base_seq = u32::from(seq);
            self.max_seq = seq;
            self.cycles = 0;
            self.expected_prior = 0;
            self.received_prior = 0;
            self.received = 1;
            return;
        }
        self.received = self.received.wrapping_add(1);
        let delta = Self::seq_delta(seq, self.max_seq);
        if delta > 0 {
            if seq < self.max_seq {
                self.cycles = self.cycles.wrapping_add(0x0001_0000);
            }
            self.max_seq = seq;
        }
    }

    /// Builds a 24-byte RFC 3550 Receiver Report block for the active RTP SSRC.
    pub fn build_rr_report_block(&mut self, lsr: u32, dlsr: u32) -> Option<[u8; 24]> {
        let ssrc = self.last_ssrc?;
        if self.received == 0 {
            return None;
        }
        let extended_max = self.cycles | u32::from(self.max_seq);
        let expected = extended_max.wrapping_sub(self.base_seq).wrapping_add(1);
        let expected_interval = expected.wrapping_sub(self.expected_prior);
        self.expected_prior = expected;
        let received_interval = self.received.wrapping_sub(self.received_prior);
        self.received_prior = self.received;
        let lost_interval = expected_interval.saturating_sub(received_interval);
        let fraction_lost = if expected_interval == 0 || lost_interval == 0 {
            0_u8
        } else {
            u8::try_from(((u64::from(lost_interval) << 8) / u64::from(expected_interval)).min(255))
                .unwrap_or(255)
        };
        let cumulative_lost = i64::from(expected) - i64::from(self.received);
        let clamped_lost = cumulative_lost.clamp(-0x0080_0000, 0x007f_ffff);
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let lost_24 = (clamped_lost as i32 as u32) & 0x00ff_ffff;

        let mut block = [0_u8; 24];
        block[0..4].copy_from_slice(&ssrc.to_be_bytes());
        block[4] = fraction_lost;
        block[5] = ((lost_24 >> 16) & 0xff) as u8;
        block[6] = ((lost_24 >> 8) & 0xff) as u8;
        block[7] = (lost_24 & 0xff) as u8;
        block[8..12].copy_from_slice(&extended_max.to_be_bytes());
        block[16..20].copy_from_slice(&lsr.to_be_bytes());
        block[20..24].copy_from_slice(&dlsr.to_be_bytes());
        Some(block)
    }

    fn earliest_index(&self, expected: u16) -> Option<usize> {
        self.pending
            .iter()
            .enumerate()
            .min_by_key(|(_, (seq, _, _))| Self::seq_delta(*seq, expected))
            .map(|(idx, _)| idx)
    }

    fn prune_nack_state(&mut self) {
        let Some(expected) = self.next_seq else {
            self.nack_sent.clear();
            return;
        };
        self.nack_sent
            .retain(|(seq, _, _)| Self::seq_delta(*seq, expected) >= 0);
    }

    fn drain_contiguous(&mut self, out: &mut Vec<Vec<u8>>) {
        while let Some(expected) = self.next_seq {
            let Some(pos) = self.pending.iter().position(|(seq, _, _)| *seq == expected) else {
                break;
            };
            let (_, _, data) = self.pending.swap_remove(pos);
            self.next_seq = Some(expected.wrapping_add(1));
            self.stats.reordered += 1;
            out.push(data);
        }
        self.prune_nack_state();
    }

    /// Returns `(pid, blp)` RFC 4585 Generic NACK entries for missing sequence numbers.
    pub fn collect_nacks(&mut self, now: Instant) -> Vec<(u16, u16)> {
        let Some(expected) = self.next_seq else {
            self.nack_sent.clear();
            return Vec::new();
        };
        if self.pending.is_empty() {
            self.nack_sent.clear();
            return Vec::new();
        }
        let Some(earliest_idx) = self.earliest_index(expected) else {
            return Vec::new();
        };
        let earliest_arrival = self.pending[earliest_idx].1;
        let max_delta = self
            .pending
            .iter()
            .map(|(seq, _, _)| Self::seq_delta(*seq, expected))
            .filter(|&d| d > 0)
            .max()
            .unwrap_or(0)
            .min(64);
        if max_delta <= 0 {
            return Vec::new();
        }

        let mut missing_due = Vec::new();
        #[allow(clippy::cast_sign_loss)]
        let span = max_delta as u16;
        for offset in 0..span {
            let seq = expected.wrapping_add(offset);
            if self.pending.iter().any(|(s, _, _)| *s == seq) {
                continue;
            }
            let due = if let Some((_, first_seen, count)) =
                self.nack_sent.iter_mut().find(|(s, _, _)| *s == seq)
            {
                let waited = now.saturating_duration_since(*first_seen);
                if *count == 0 && waited >= RTP_NACK_INITIAL_DELAY {
                    *count = 1;
                    true
                } else if *count == 1 && waited >= RTP_NACK_INITIAL_DELAY + RTP_NACK_RETRY_DELAY {
                    *count = 2;
                    true
                } else {
                    false
                }
            } else {
                let first_seen = earliest_arrival.min(now);
                let waited = now.saturating_duration_since(first_seen);
                let initial_due = waited >= RTP_NACK_INITIAL_DELAY;
                self.nack_sent
                    .push((seq, first_seen, u8::from(initial_due)));
                initial_due
            };
            if due {
                missing_due.push(seq);
            }
        }
        if missing_due.is_empty() {
            return Vec::new();
        }
        let mut nacks = Vec::new();
        let mut idx = 0_usize;
        while idx < missing_due.len() {
            let pid = missing_due[idx];
            let mut blp = 0_u16;
            idx += 1;
            while idx < missing_due.len() {
                let diff = missing_due[idx].wrapping_sub(pid);
                if (1..=16).contains(&diff) {
                    blp |= 1_u16 << (diff - 1);
                    idx += 1;
                } else {
                    break;
                }
            }
            nacks.push((pid, blp));
        }
        nacks
    }

    /// Inserts a received UDP packet and returns packets ready in sequence order.
    pub fn push(&mut self, packet: &[u8], now: Instant) -> Vec<Vec<u8>> {
        let Some(rtp) = parse_rtp_packet(packet) else {
            return vec![packet.to_vec()];
        };
        self.stats.packets += 1;
        self.last_ssrc = Some(rtp.ssrc);
        self.record_rr_seq(rtp.sequence);
        let seq = rtp.sequence;
        let Some(expected) = self.next_seq else {
            self.next_seq = Some(seq.wrapping_add(1));
            return vec![packet.to_vec()];
        };
        let delta = Self::seq_delta(seq, expected);
        let mut out = Vec::new();
        if delta == 0 {
            self.next_seq = Some(seq.wrapping_add(1));
            out.push(packet.to_vec());
            self.drain_contiguous(&mut out);
            return out;
        }
        if delta < 0 {
            if delta < -RTP_REORDER_RESET_JUMP {
                self.pending.clear();
                self.nack_sent.clear();
                self.next_seq = Some(seq.wrapping_add(1));
                self.lost_since_check = self.lost_since_check.saturating_add(1);
                out.push(packet.to_vec());
            } else {
                self.stats.duplicates += 1;
            }
            return out;
        }
        if delta > RTP_REORDER_RESET_JUMP {
            self.pending
                .sort_by_key(|(s, _, _)| Self::seq_delta(*s, expected));
            for (_, _, data) in self.pending.drain(..) {
                out.push(data);
            }
            self.nack_sent.clear();
            self.next_seq = Some(seq.wrapping_add(1));
            self.lost_since_check = self
                .lost_since_check
                .saturating_add(seq.wrapping_sub(expected));
            out.push(packet.to_vec());
            return out;
        }
        if self.pending.iter().any(|(s, _, _)| *s == seq) {
            self.stats.duplicates += 1;
            return out;
        }
        self.pending.push((seq, now, packet.to_vec()));
        while self.pending.len() > RTP_REORDER_CAPACITY {
            let Some(cur_expected) = self.next_seq else {
                break;
            };
            let Some(idx) = self.earliest_index(cur_expected) else {
                break;
            };
            let (s, _, data) = self.pending.swap_remove(idx);
            let gap = s.wrapping_sub(cur_expected);
            if gap > 0 {
                self.stats.expired += 1;
                self.stats.lost_packets += u64::from(gap);
                self.stats.max_jump = self.stats.max_jump.max(gap);
                self.lost_since_check = self.lost_since_check.saturating_add(gap);
            }
            self.next_seq = Some(s.wrapping_add(1));
            out.push(data);
            self.drain_contiguous(&mut out);
        }
        out
    }

    /// Releases buffered packets whose missing predecessor has exceeded the hold deadline.
    pub fn drain_expired(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(expected) = self.next_seq {
            let Some(idx) = self.earliest_index(expected) else {
                break;
            };
            if now.saturating_duration_since(self.pending[idx].1) < RTP_REORDER_MAX_HOLD {
                break;
            }
            let (seq, _, data) = self.pending.swap_remove(idx);
            let gap = seq.wrapping_sub(expected);
            if gap > 0 {
                self.stats.expired += 1;
                self.stats.lost_packets += u64::from(gap);
                self.stats.max_jump = self.stats.max_jump.max(gap);
                self.lost_since_check = self.lost_since_check.saturating_add(gap);
            }
            self.next_seq = Some(seq.wrapping_add(1));
            out.push(data);
            self.drain_contiguous(&mut out);
        }
        out
    }
}

/// One decoded elementary video access unit in Annex-B byte-stream format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoAccessUnit {
    pub codec: VideoCodec,
    pub pts_90khz: Option<u64>,
    pub is_keyframe: bool,
    pub annex_b: Vec<u8>,
}

/// Continuity counters recorded by [`TsDemuxer`] over a diagnostic window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TsDemuxStats {
    pub video_cc_gaps: u64,
    pub video_discontinuities: u64,
}

struct AudioTrack {
    pid: u16,
    format: AudioStreamFormat,
    continuity: Option<u8>,
    pes: Vec<u8>,
    adts: AdtsStream,
}

impl AudioTrack {
    fn new(pid: u16, format: AudioStreamFormat) -> Self {
        Self {
            pid,
            format,
            continuity: None,
            pes: Vec::new(),
            adts: AdtsStream::default(),
        }
    }

    fn receive(
        &mut self,
        payload: &[u8],
        starts_pes: bool,
        continuity: u8,
        out: &mut Vec<AudioAccessUnit>,
    ) {
        if let Some(previous) = self.continuity {
            if continuity == previous {
                return;
            }
            if continuity != (previous + 1) & 0x0f {
                self.pes.clear();
                self.adts.reset();
            }
        }
        self.continuity = Some(continuity);
        if starts_pes {
            // WFD audio PES frequently omits the length field (0 = unbounded), so the
            // buffered PES is only complete once the next start or EOF arrives.
            if !self.pes.is_empty() {
                self.drain_pes(out);
            }
            self.pes.clear();
        } else if self.pes.is_empty() {
            return;
        }
        self.pes.extend_from_slice(payload);
        if let Some(length) = pes_total_length(&self.pes)
            && self.pes.len() >= length
        {
            self.drain_pes(out);
            self.pes.clear();
        }
    }

    fn flush(&mut self, out: &mut Vec<AudioAccessUnit>) {
        if !self.pes.is_empty() {
            self.drain_pes(out);
            self.pes.clear();
        }
    }

    fn drain_pes(&mut self, out: &mut Vec<AudioAccessUnit>) {
        let pes = std::mem::take(&mut self.pes);
        let slice = match pes_total_length(&pes) {
            Some(length) if pes.len() >= length => &pes[..length],
            Some(_) => {
                self.pes = pes;
                return;
            }
            None => &pes[..],
        };
        let format = self.format;
        if let Some((data, pts)) =
            pes_payload(slice, |id| (0xc0..=0xdf).contains(&id) || id == 0xbd)
        {
            match format {
                AudioStreamFormat::AacAdts => self.adts.push(data, pts, |unit| out.push(unit)),
                AudioStreamFormat::WfdPcm { sample_rate } => {
                    if let Some(unit) = decode_wfd_pcm(data, sample_rate, pts) {
                        out.push(unit);
                    }
                }
            }
        } else {
            self.adts.reset();
        }
    }
}

fn parse_pes_pts(b: &[u8]) -> Option<u64> {
    if b.len() < 5 {
        return None;
    }
    let p32_30 = u64::from((b[0] >> 1) & 0x07) << 30;
    let p29_22 = u64::from(b[1]) << 22;
    let p21_15 = u64::from((b[2] >> 1) & 0x7F) << 15;
    let p14_7 = u64::from(b[3]) << 7;
    let p6_0 = u64::from((b[4] >> 1) & 0x7F);
    Some(p32_30 | p29_22 | p21_15 | p14_7 | p6_0)
}

fn pes_payload(pes: &[u8], valid_id: impl FnOnce(u8) -> bool) -> Option<(&[u8], Option<u64>)> {
    if pes.len() < 9 || pes[..3] != [0, 0, 1] || !valid_id(pes[3]) {
        return None;
    }
    let header_data_len = usize::from(pes[8]);
    let payload = pes
        .get(9 + header_data_len..)
        .filter(|data| !data.is_empty())?;
    let pts = if matches!(pes[7] >> 6, 2 | 3) && header_data_len >= 5 {
        parse_pes_pts(&pes[9..14])
    } else {
        None
    };
    Some((payload, pts))
}

fn pes_total_length(pes: &[u8]) -> Option<usize> {
    let size = u16::from_be_bytes(pes.get(4..6)?.try_into().ok()?);
    (size != 0).then(|| 6 + usize::from(size))
}

/// Splits an Annex-B byte stream into individual NAL units (without start codes).
#[must_use]
pub fn split_annex_b_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut offsets = Vec::new();
    let mut i = 0_usize;
    while i + 3 <= data.len() {
        if i + 4 <= data.len() && data[i..i + 4] == [0x00, 0x00, 0x00, 0x01] {
            offsets.push((i, i + 4));
            i += 4;
        } else if data[i..i + 3] == [0x00, 0x00, 0x01] {
            offsets.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nalus = Vec::with_capacity(offsets.len());
    for (idx, (_, start)) in offsets.iter().enumerate() {
        let end = offsets.get(idx + 1).map_or(data.len(), |(next, _)| *next);
        if *start < end {
            nalus.push(&data[*start..end]);
        }
    }
    nalus
}

/// Infers the video codec from parameter sets in an Annex-B access unit.
#[must_use]
pub fn infer_codec_from_annex_b(data: &[u8]) -> VideoCodec {
    for nalu in split_annex_b_nalus(data) {
        if let Some(&b0) = nalu.first() {
            if matches!(b0 & 0x1f, 7 | 8) {
                return VideoCodec::H264;
            }
            let hevc_type = (b0 >> 1) & 0x3f;
            if hevc_type == 33 && (b0 & 0x80) == 0 {
                return VideoCodec::Hevc;
            }
        }
    }
    VideoCodec::H264
}

/// Whether an Annex-B access unit contains an independently decodable picture.
#[must_use]
pub fn contains_keyframe(codec: VideoCodec, data: &[u8]) -> bool {
    split_annex_b_nalus(data).into_iter().any(|nalu| {
        let Some(&b0) = nalu.first() else {
            return false;
        };
        match codec {
            VideoCodec::H264 => b0 & 0x1f == 5,
            VideoCodec::Hevc => matches!((b0 >> 1) & 0x3f, 16..=21),
        }
    })
}

/// Stateful MPEG-TS demultiplexer supporting dynamic PAT/PMT discovery and PES reassembly.
#[derive(Default)]
pub struct TsDemuxer {
    sync_buf: Vec<u8>,
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    video_codec: Option<VideoCodec>,
    video_continuity: Option<u8>,
    video_gap: bool,
    video_pes: Vec<u8>,
    audio: Option<AudioTrack>,
    stats: TsDemuxStats,
}

impl TsDemuxer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw MPEG-TS bytes (e.g. unwrapped RTP payload) and appends any completed
    /// elementary stream samples into `out`.
    pub fn push_ts_bytes(&mut self, data: &[u8], out: &mut Vec<MediaSample>) {
        if data.is_empty() {
            return;
        }
        if self.sync_buf.len().saturating_add(data.len()) > MAX_TS_RESYNC_BUFFER_BYTES {
            self.sync_buf.clear();
        }
        self.sync_buf.extend_from_slice(data);

        let mut consumed = 0usize;
        while self.sync_buf.len().saturating_sub(consumed) >= TS_PACKET_LEN {
            if self.sync_buf[consumed] != TS_SYNC_BYTE {
                if let Some(rel) = self.sync_buf[consumed..]
                    .iter()
                    .position(|&b| b == TS_SYNC_BYTE)
                {
                    consumed += rel;
                    if self.sync_buf.len().saturating_sub(consumed) < TS_PACKET_LEN {
                        break;
                    }
                } else {
                    consumed = self.sync_buf.len();
                    break;
                }
            }
            if self.sync_buf.len().saturating_sub(consumed) > TS_PACKET_LEN
                && self.sync_buf[consumed + TS_PACKET_LEN] != TS_SYNC_BYTE
            {
                consumed += 1;
                continue;
            }
            let pkt: [u8; TS_PACKET_LEN] =
                match self.sync_buf[consumed..consumed + TS_PACKET_LEN].try_into() {
                    Ok(p) => p,
                    Err(_) => break,
                };
            consumed += TS_PACKET_LEN;
            self.process_packet(&pkt, out);
        }
        if consumed > 0 {
            self.sync_buf.drain(..consumed);
        }
    }

    /// Feeds a raw RTP packet (unwraps RTP header then demultiplexes MPEG-TS).
    pub fn push_rtp_packet(&mut self, rtp_packet: &[u8], out: &mut Vec<MediaSample>) {
        if let Some(ts_payload) = unwrap_rtp_payload(rtp_packet) {
            self.push_ts_bytes(ts_payload, out);
        }
    }

    /// Feeds an RTP packet or raw TS bytes and returns media samples.
    pub fn push_media_packet(&mut self, packet: &[u8]) -> Vec<MediaSample> {
        let mut out = Vec::new();
        if let Some(rtp) = parse_rtp_packet(packet) {
            self.push_ts_bytes(rtp.payload, &mut out);
        } else {
            self.push_ts_bytes(packet, &mut out);
        }
        out
    }

    /// Handles an upstream RTP packet loss notification.
    pub fn notify_rtp_loss(&mut self, lost_packets: u16) {
        if lost_packets == 0 {
            return;
        }
        if !self.video_pes.is_empty() || lost_packets >= 3 {
            self.video_pes.clear();
            self.video_continuity = None;
            self.video_gap = true;
        }
    }

    /// Returns and resets whether the video stream has unrecovered packet loss.
    pub fn take_video_gap(&mut self) -> bool {
        std::mem::take(&mut self.video_gap)
    }

    /// Returns and resets accumulated MPEG-TS demuxer statistics.
    pub fn take_stats(&mut self) -> TsDemuxStats {
        std::mem::take(&mut self.stats)
    }

    /// Flushes any buffered final access units (e.g. on stream EOF).
    pub fn flush(&mut self, out: &mut Vec<MediaSample>) {
        if let Some(au) = self.flush_video_pes() {
            if au.is_keyframe {
                self.video_gap = false;
            }
            out.push(MediaSample::Video {
                codec: au.codec,
                pts_90k: au.pts_90khz,
                data: au.annex_b,
            });
        }
        if let Some(audio) = &mut self.audio {
            let mut units = Vec::new();
            audio.flush(&mut units);
            for unit in units {
                out.push(MediaSample::Audio {
                    codec: if unit.codec == super::audio::DecodedAudioCodec::AacLc {
                        AudioCodec::AacAdts
                    } else {
                        AudioCodec::Lpcm
                    },
                    sample_rate: unit.sample_rate,
                    channels: unit.channels,
                    pts_90k: unit.pts_90khz,
                    data: unit.data,
                });
            }
        }
    }

    fn flush_video_pes(&mut self) -> Option<VideoAccessUnit> {
        let mut pes = std::mem::take(&mut self.video_pes);
        let Some((payload, pts_90khz)) = pes_payload(&pes, |id| (0xe0..=0xef).contains(&id)) else {
            pes.clear();
            return None;
        };
        let header_total = pes.len() - payload.len();
        let annex_b = pes[header_total..].to_vec();
        let codec = self
            .video_codec
            .unwrap_or_else(|| infer_codec_from_annex_b(&annex_b));
        let is_keyframe = contains_keyframe(codec, &annex_b);
        Some(VideoAccessUnit {
            codec,
            pts_90khz,
            is_keyframe,
            annex_b,
        })
    }

    fn process_packet(&mut self, pkt: &[u8; TS_PACKET_LEN], out: &mut Vec<MediaSample>) {
        if (pkt[1] & 0x80) != 0 {
            return;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = u16::from_be_bytes([pkt[1] & 0x1F, pkt[2]]);
        let afc = (pkt[3] >> 4) & 0x03;
        let mut discontinuity = false;
        let mut offset = 4usize;
        if afc == 2 || afc == 3 {
            let af_len = pkt[4] as usize;
            if af_len >= 1 {
                discontinuity = (pkt[5] & 0x80) != 0;
            }
            offset = 5usize.saturating_add(af_len);
        }
        if afc == 0 || afc == 2 || offset >= TS_PACKET_LEN {
            return;
        }
        let payload = &pkt[offset..];
        if pid == 0x0000 {
            if pusi {
                self.parse_pat(payload);
            }
            return;
        }
        if self.pmt_pid == Some(pid) {
            if pusi {
                self.parse_pmt(payload);
            }
            return;
        }
        if let Some(audio) = &mut self.audio
            && audio.pid == pid
        {
            let mut units = Vec::new();
            audio.receive(payload, pusi, pkt[3] & 0x0f, &mut units);
            for unit in units {
                out.push(MediaSample::Audio {
                    codec: if unit.codec == super::audio::DecodedAudioCodec::AacLc {
                        AudioCodec::AacAdts
                    } else {
                        AudioCodec::Lpcm
                    },
                    sample_rate: unit.sample_rate,
                    channels: unit.channels,
                    pts_90k: unit.pts_90khz,
                    data: unit.data,
                });
            }
            return;
        }
        if self.video_pid.is_none()
            && pusi
            && payload.len() >= 4
            && payload[0..3] == [0x00, 0x00, 0x01]
            && (0xE0..=0xEF).contains(&payload[3])
        {
            self.video_pid = Some(pid);
        }
        if Some(pid) != self.video_pid {
            return;
        }
        let counter = pkt[3] & 0x0f;
        if discontinuity {
            self.video_continuity = Some(counter);
            self.stats.video_discontinuities += 1;
        } else if let Some(previous) = self.video_continuity.replace(counter) {
            if counter == previous {
                return;
            }
            if counter != (previous + 1) & 0x0f {
                self.video_pes.clear();
                self.video_gap = true;
                self.stats.video_cc_gaps += 1;
            }
        }
        if pusi
            && !self.video_pes.is_empty()
            && let Some(au) = self.flush_video_pes()
        {
            if au.is_keyframe {
                self.video_gap = false;
            }
            out.push(MediaSample::Video {
                codec: au.codec,
                pts_90k: au.pts_90khz,
                data: au.annex_b,
            });
        }
        if pusi {
            self.video_pes.clear();
        }
        if pusi
            || (!self.video_pes.is_empty()
                && self.video_pes.len().saturating_add(payload.len()) <= MAX_PES_BUFFER_BYTES)
        {
            self.video_pes.extend_from_slice(payload);
        } else if !self.video_pes.is_empty() {
            self.video_pes.clear();
            self.video_gap = true;
        }
    }

    fn parse_pat(&mut self, payload: &[u8]) {
        if payload.is_empty() {
            return;
        }
        let pointer = payload[0] as usize;
        let start = 1usize.saturating_add(pointer);
        if start + 8 > payload.len() {
            return;
        }
        let sec = &payload[start..];
        if sec[0] != 0x00 {
            return;
        }
        let sec_len = usize::from(u16::from_be_bytes([sec[1] & 0x0F, sec[2]]));
        let sec_end = 3usize.saturating_add(sec_len).min(sec.len());
        if sec_end < 12 {
            return;
        }
        let mut pos = 8usize;
        while pos + 4 <= sec_end.saturating_sub(4) {
            let prog_num = u16::from_be_bytes([sec[pos], sec[pos + 1]]);
            let prog_pid = u16::from_be_bytes([sec[pos + 2] & 0x1F, sec[pos + 3]]);
            if prog_num != 0 && prog_pid != 0 {
                self.pmt_pid = Some(prog_pid);
                break;
            }
            pos += 4;
        }
    }

    fn parse_pmt(&mut self, payload: &[u8]) {
        if payload.is_empty() {
            return;
        }
        let pointer = payload[0] as usize;
        let start = 1usize.saturating_add(pointer);
        if start + 12 > payload.len() {
            return;
        }
        let sec = &payload[start..];
        if sec[0] != 0x02 {
            return;
        }
        let sec_len = usize::from(u16::from_be_bytes([sec[1] & 0x0F, sec[2]]));
        let sec_end = 3usize.saturating_add(sec_len).min(sec.len());
        if sec_end < 16 {
            return;
        }
        let prog_info_len = usize::from(u16::from_be_bytes([sec[10] & 0x0F, sec[11]]));
        let mut pos = 12usize.saturating_add(prog_info_len);
        let limit = sec_end.saturating_sub(4);
        while pos + 5 <= limit {
            let stream_type = sec[pos];
            let es_pid = u16::from_be_bytes([sec[pos + 1] & 0x1F, sec[pos + 2]]);
            let es_info_len = usize::from(u16::from_be_bytes([sec[pos + 3] & 0x0F, sec[pos + 4]]));
            match stream_type {
                0x1B => {
                    self.video_pid = Some(es_pid);
                    self.video_codec = Some(VideoCodec::H264);
                }
                0x24 => {
                    self.video_pid = Some(es_pid);
                    self.video_codec = Some(VideoCodec::Hevc);
                }
                _ => {
                    if let Some(format) =
                        sec.get(pos + 5..pos + 5 + es_info_len)
                            .and_then(|descriptors| {
                                AudioStreamFormat::from_pmt(stream_type, descriptors)
                            })
                        && self
                            .audio
                            .as_ref()
                            .is_none_or(|track| (track.pid, track.format) != (es_pid, format))
                    {
                        self.audio = Some(AudioTrack::new(es_pid, format));
                    }
                }
            }
            pos = pos.saturating_add(5 + es_info_len);
        }
    }
}

/// Parses an audio/DVB descriptor and resolves its stream format if it is a WFD LPCM stream.
#[allow(dead_code)]
pub(crate) fn from_descriptors(stream_type: u8, descriptors: &[u8]) -> Option<AudioStreamFormat> {
    AudioStreamFormat::from_pmt(stream_type, descriptors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ts_packet(pid: u16, pusi: bool, payload: &[u8]) -> [u8; TS_PACKET_LEN] {
        let mut pkt = [0xFFu8; TS_PACKET_LEN];
        pkt[0] = TS_SYNC_BYTE;
        pkt[1] = (if pusi { 0x40 } else { 0x00 }) | ((pid >> 8) as u8 & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = 0x10;
        let copy_len = payload.len().min(TS_PACKET_LEN - 4);
        pkt[4..4 + copy_len].copy_from_slice(&payload[..copy_len]);
        pkt
    }

    fn encode_pts(pts: u64) -> [u8; 5] {
        [
            0x21 | (((pts >> 30) as u8 & 0x07) << 1),
            ((pts >> 22) & 0xFF) as u8,
            0x01 | (((pts >> 15) as u8 & 0x7F) << 1),
            ((pts >> 7) & 0xFF) as u8,
            0x01 | ((pts as u8 & 0x7F) << 1),
        ]
    }

    fn make_rtp(seq: u16, tag: u8) -> Vec<u8> {
        let mut pkt = vec![0x80, 33, 0, 0, 0, 0, 0, 90, 0xde, 0xad, 0xbe, 0xef, tag];
        pkt[2..4].copy_from_slice(&seq.to_be_bytes());
        pkt
    }

    #[test]
    fn rtp_unwrap_handles_basic_and_padding() {
        let mut rtp = vec![0x80, 0x21, 0x00, 0x01, 0, 0, 0, 1, 0, 0, 0, 2];
        rtp.extend_from_slice(b"PAYLOAD");
        assert_eq!(unwrap_rtp_payload(&rtp), Some(&b"PAYLOAD"[..]));

        let mut padded = vec![0xA0, 0x21, 0x00, 0x02, 0, 0, 0, 1, 0, 0, 0, 2];
        padded.extend_from_slice(b"DATA\x00\x00\x03");
        assert_eq!(unwrap_rtp_payload(&padded), Some(&b"DATA"[..]));
    }

    #[test]
    fn rtp_header_strips_csrc_extension_and_padding() {
        let mut pkt = vec![
            0xB1, 33, 0x00, 0x07, 0x00, 0x00, 0x03, 0xe8, 0x12, 0x34, 0x56, 0x78, 0, 0, 0, 1, 0xbe,
            0xde, 0x00, 0x01, 0xaa, 0xbb, 0xcc, 0xdd,
        ];
        pkt.extend_from_slice(b"PAYLOAD");
        pkt.extend_from_slice(&[0x00, 0x02]);
        let parsed = parse_rtp_packet(&pkt).expect("rtp");
        assert_eq!(parsed.payload_type, 33);
        assert_eq!(parsed.sequence, 7);
        assert_eq!(parsed.timestamp, 1000);
        assert_eq!(parsed.ssrc, 0x1234_5678);
        assert_eq!(parsed.payload, b"PAYLOAD");
    }

    #[test]
    fn rtp_reorder_buffer_absorbs_swaps_duplicates_nacks_and_wraps() {
        let mut buf = RtpReorderBuffer::new();
        let t0 = Instant::now();
        let r0 = buf.push(&make_rtp(65534, 1), t0);
        assert_eq!(r0.len(), 1);
        assert_eq!(r0[0][12], 1);
        assert_eq!(buf.last_ssrc(), Some(0xDEAD_BEEF));

        assert_eq!(buf.push(&make_rtp(0, 3), t0), Vec::<Vec<u8>>::new());
        assert_eq!(buf.push(&make_rtp(0, 3), t0), Vec::<Vec<u8>>::new());
        assert_eq!(buf.collect_nacks(t0), vec![(65535, 0)]);
        let r1 = buf.push(&make_rtp(65535, 2), t0 + Duration::from_millis(6));
        let tags: Vec<u8> = r1.iter().map(|p| p[12]).collect();
        assert_eq!(tags, vec![2, 3]);
        assert_eq!(buf.take_lost_count(), 0);

        assert_eq!(buf.push(&make_rtp(4, 5), t0), Vec::<Vec<u8>>::new());
        assert_eq!(buf.collect_nacks(t0), vec![(1, 0b11)]);
        assert_eq!(
            buf.collect_nacks(t0 + Duration::from_millis(5)),
            Vec::<(u16, u16)>::new()
        );
        assert_eq!(
            buf.collect_nacks(t0 + Duration::from_millis(12)),
            vec![(1, 0b11)]
        );
        assert_eq!(
            buf.drain_expired(t0 + Duration::from_millis(15)),
            Vec::<Vec<u8>>::new()
        );
        let expired = buf.drain_expired(t0 + Duration::from_millis(22));
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0][12], 5);
        assert_eq!(buf.take_lost_count(), 3);
        assert_eq!(buf.take_lost_count(), 0);

        let stats = buf.take_stats();
        assert!(stats.reordered >= 1);
        assert!(stats.duplicates >= 1);
        assert_eq!(stats.expired, 1);
        assert_eq!(stats.lost_packets, 3);
        assert_eq!(stats.max_jump, 3);

        let rr = buf.build_rr_report_block(0x1122_3344, 0x0001_0000).unwrap();
        assert_eq!(&rr[0..4], &0xDEAD_BEEF_u32.to_be_bytes());
        assert_eq!(&rr[16..20], &0x1122_3344_u32.to_be_bytes());
        assert_eq!(&rr[20..24], &0x0001_0000_u32.to_be_bytes());
    }

    #[test]
    fn ts_demuxer_discovers_pat_pmt_and_reassembles_h264_and_aac() {
        let pat_sec = [
            0x00, 0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xE1, 0x00, 0x00,
            0x00, 0x00, 0x00,
        ];
        let pmt_sec = [
            0x00, 0x02, 0xB0, 0x17, 0x00, 0x01, 0xC1, 0x00, 0x00, 0xE1, 0x00, 0xF0, 0x00, 0x1B,
            0xF0, 0x11, 0xF0, 0x00, 0x0F, 0xF1, 0x00, 0xF0, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut pes_v = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05];
        pes_v.extend_from_slice(&encode_pts(90_000));
        pes_v.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xE0, 0x1E]);

        let mut pes_a = vec![0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x80, 0x05];
        pes_a.extend_from_slice(&encode_pts(45_000));
        pes_a.extend_from_slice(&[0xFF, 0xF1, 0x4C, 0x80, 0x01, 0x3F, 0xFC, 0x12, 0x34]);

        let mut stream = Vec::new();
        stream.extend_from_slice(&[0x12, 0x34, 0x56]);
        stream.extend_from_slice(&make_ts_packet(0x0000, true, &pat_sec));
        stream.extend_from_slice(&make_ts_packet(0x0100, true, &pmt_sec));
        stream.extend_from_slice(&make_ts_packet(0x1011, true, &pes_v));
        stream.extend_from_slice(&make_ts_packet(0x1100, true, &pes_a));

        let mut demux = TsDemuxer::new();
        let mut out = Vec::new();
        demux.push_ts_bytes(&stream, &mut out);
        demux.flush(&mut out);

        assert_eq!(out.len(), 2);
        let has_video = out.iter().any(|s| {
            matches!(
                s,
                MediaSample::Video {
                    codec: VideoCodec::H264,
                    pts_90k: Some(90_000),
                    data
                } if data.starts_with(&[0x00, 0x00, 0x00, 0x01, 0x67])
            )
        });
        let has_audio = out.iter().any(|s| {
            matches!(
                s,
                MediaSample::Audio {
                    codec: AudioCodec::AacAdts,
                    sample_rate: 48_000,
                    channels: 2,
                    pts_90k: Some(45_000),
                    data
                } if data == &[0x12, 0x34]
            )
        });
        assert!(has_video);
        assert!(has_audio);
    }

    #[test]
    fn discontinuity_indicator_is_ignored_and_keyframe_clears_gap() {
        let mut demux = TsDemuxer::new();
        let mut p1 = make_ts_packet(
            0x101,
            true,
            &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0, 0, 1, 0x41, 0x9a],
        );
        p1[3] |= 1;
        assert!(demux.push_media_packet(&p1).is_empty());

        let mut discont = [0xff_u8; TS_PACKET_LEN];
        discont[0] = TS_SYNC_BYTE;
        discont[1] = 0x40 | 0x01;
        discont[2] = 0x01;
        discont[3] = 0x30 | 7;
        discont[4] = 1;
        discont[5] = 0x80;
        let pes_idr = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0, 0, 1, 0x65, 0x88];
        discont[6..6 + pes_idr.len()].copy_from_slice(&pes_idr);
        let units = demux.push_media_packet(&discont);
        assert_eq!(units.len(), 1);
        assert!(!demux.take_video_gap());
        assert_eq!(demux.take_stats().video_discontinuities, 1);

        let mut gap_pkt = make_ts_packet(
            0x101,
            true,
            &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0, 0, 1, 0x65, 0x99],
        );
        gap_pkt[3] |= 0x0c;
        assert!(demux.push_media_packet(&gap_pkt).is_empty());
        let mut next_start = make_ts_packet(
            0x101,
            true,
            &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0, 0, 1, 0x41, 0xaa],
        );
        next_start[3] |= 0x0d;
        let units = demux.push_media_packet(&next_start);
        assert_eq!(units.len(), 1);
        assert!(matches!(&units[0], MediaSample::Video { .. }));
        assert!(!demux.take_video_gap());
    }

    #[test]
    fn notify_rtp_loss_flags_active_or_large_burst() {
        let mut demux = TsDemuxer::new();
        demux.notify_rtp_loss(1);
        assert!(!demux.take_video_gap());
        demux.notify_rtp_loss(2);
        assert!(!demux.take_video_gap());
        demux.notify_rtp_loss(3);
        assert!(demux.take_video_gap());

        let start = make_ts_packet(
            0x101,
            true,
            &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0, 0, 1, 0x65],
        );
        assert!(demux.push_media_packet(&start).is_empty());
        demux.notify_rtp_loss(1);
        assert!(demux.video_pes.is_empty());
        assert!(demux.take_video_gap());
    }

    #[test]
    fn h264_p_slice_is_not_inferred_as_hevc() {
        assert_eq!(
            infer_codec_from_annex_b(&[0, 0, 0, 1, 0x41, 0x9a]),
            VideoCodec::H264
        );
        assert_eq!(
            infer_codec_from_annex_b(&[0, 0, 0, 1, 0x67, 0x42, 0, 0x1e]),
            VideoCodec::H264
        );
        assert_eq!(
            infer_codec_from_annex_b(&[0, 0, 0, 1, 0x42, 0x01, 0x01]),
            VideoCodec::Hevc
        );
    }
}
