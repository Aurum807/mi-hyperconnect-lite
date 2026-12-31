//! Additional `duo.screen` wire helpers (mouse actions, touch/finger frames, navigation
//! commands) ported from CakeAL `mc-mirror::wire` on top of this crate's frozen framing.

use crate::protocol::messages::mirror as wire;
use prost::Message as _;

/// Wire message type ID for navigation commands (`duo.screen.ProtoCommand`).
pub const TYPE_COMMAND: u8 = 9;
/// Wire message type ID for multi-touch frames (`duo.screen.ProtoFinger`).
pub const TYPE_FINGER: u8 = 34;

/// Mouse action enum in `duo.screen.ProtoMouse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MouseAction {
    LeftDown = 0,
    LeftUp = 1,
    RightDown = 2,
    RightUp = 3,
    LeftDoubleClick = 4,
    Move = 5,
    WheelForward = 6,
    WheelBackward = 7,
    WheelLeft = 8,
    WheelRight = 9,
}

/// Touch action constants matching Android `MotionEvent` actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TouchAction {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
}

/// System navigation commands in `duo.screen.ProtoCommand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum CommandType {
    Home = 0,
    Back = 1,
    Menu = 2,
}

/// Single pointer coordinate in `duo.screen.ProtoFinger`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct FingerCoord {
    pub x: i32,
    pub y: i32,
    pub pointer_id: i32,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbFingerCoord {
    #[prost(int32, optional, tag = "1")]
    x: Option<i32>,
    #[prost(int32, optional, tag = "2")]
    y: Option<i32>,
    #[prost(int32, optional, tag = "3")]
    pointer_id: Option<i32>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbFinger {
    #[prost(uint64, optional, tag = "1")]
    session_id: Option<u64>,
    #[prost(uint32, optional, tag = "2")]
    screen_id: Option<u32>,
    #[prost(uint32, optional, tag = "3")]
    action: Option<u32>,
    #[prost(message, repeated, tag = "4")]
    coords: Vec<PbFingerCoord>,
    #[prost(int32, optional, tag = "5")]
    x_precision: Option<i32>,
    #[prost(int32, optional, tag = "6")]
    y_precision: Option<i32>,
    #[prost(int32, optional, tag = "7")]
    pointer_count: Option<i32>,
}

/// `duo.screen.ProtoFinger`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoFinger {
    pub session_id: u64,
    pub screen_id: u32,
    pub action: u32,
    pub coords: Vec<FingerCoord>,
    pub x_precision: i32,
    pub y_precision: i32,
    pub pointer_count: i32,
}

impl ProtoFinger {
    /// Maximum number of Android touch pointers in one event.
    pub const MAX_POINTERS: usize = 32;

    /// Convenience constructor for a single-finger touch event.
    #[must_use]
    pub fn single(session_id: u64, screen_id: u32, action: TouchAction, x: i32, y: i32) -> Self {
        Self {
            session_id,
            screen_id,
            action: action as u32,
            coords: vec![FingerCoord {
                x,
                y,
                pointer_id: 0,
            }],
            x_precision: 1,
            y_precision: 1,
            pointer_count: 1,
        }
    }

    /// Creates a touch frame from the complete, ordered pointer list.
    #[must_use]
    pub fn from_pointers(action: u32, coords: &[FingerCoord]) -> Option<Self> {
        match (action & 0xff, action >> 8) {
            (0 | 1, 0) if coords.len() == 1 => {}
            (2 | 3, 0) if (1..=Self::MAX_POINTERS).contains(&coords.len()) => {}
            (5 | 6, index)
                if (2..=Self::MAX_POINTERS).contains(&coords.len())
                    && (index as usize) < coords.len() => {}
            _ => return None,
        }
        let mut seen = 0_u32;
        for coord in coords {
            let bit = 1_u32.checked_shl(u32::try_from(coord.pointer_id).ok()?)?;
            if seen & bit != 0 {
                return None;
            }
            seen |= bit;
        }
        Some(Self {
            session_id: 0,
            screen_id: 0,
            action,
            coords: coords.to_vec(),
            x_precision: 1,
            y_precision: 1,
            pointer_count: i32::try_from(coords.len()).ok()?,
        })
    }

    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let pb = PbFinger {
            session_id: (self.session_id != 0).then_some(self.session_id),
            screen_id: (self.screen_id != 0).then_some(self.screen_id),
            action: Some(self.action),
            coords: self
                .coords
                .iter()
                .map(|c| PbFingerCoord {
                    x: Some(c.x),
                    y: Some(c.y),
                    pointer_id: Some(c.pointer_id),
                })
                .collect(),
            x_precision: Some(self.x_precision),
            y_precision: Some(self.y_precision),
            pointer_count: Some(self.pointer_count),
        };
        pb.encode_to_vec()
    }

    /// Serializes a complete `TYPE_FINGER` frame for the given session/screen.
    #[must_use]
    pub fn encode_frame(&self) -> Vec<u8> {
        wire::frame(TYPE_FINGER, &self.encode())
    }
}

/// Encodes a navigation command frame (`TYPE_COMMAND`, button `0..=2`).
#[must_use]
pub fn command_input(screen_id: u32, command: CommandType, down: bool) -> Vec<u8> {
    wire::frame(
        TYPE_COMMAND,
        &[
            8,
            (screen_id & 0x7f) as u8,
            16,
            u8::from(down),
            24,
            command as u8,
        ],
    )
}

/// Encodes a mouse input frame using the shared `MouseAction` enum.
#[must_use]
pub fn mouse_action_input(
    session_id: u64,
    screen_id: u32,
    action: MouseAction,
    state: u32,
    x: i32,
    y: i32,
    scroll: i32,
) -> Vec<u8> {
    wire::mouse_input(session_id, screen_id, action as u32, state, x, y, scroll)
}

/// Parses a `TYPE_FINGER` protobuf payload back into `ProtoFinger`.
pub fn decode_finger(payload: &[u8]) -> Option<ProtoFinger> {
    let pb = PbFinger::decode(payload).ok()?;
    Some(ProtoFinger {
        session_id: pb.session_id.unwrap_or(0),
        screen_id: pb.screen_id.unwrap_or(0),
        action: pb.action.unwrap_or(0),
        coords: pb
            .coords
            .into_iter()
            .map(|c| FingerCoord {
                x: c.x.unwrap_or(0),
                y: c.y.unwrap_or(0),
                pointer_id: c.pointer_id.unwrap_or(0),
            })
            .collect(),
        x_precision: pb.x_precision.unwrap_or(1),
        y_precision: pb.y_precision.unwrap_or(1),
        pointer_count: pb.pointer_count.unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finger_frame_roundtrips_through_frame_decoder() {
        let mut tracker = super::super::input::TouchTracker::new();
        let f1 = tracker.pointer_down(7, 100, 200).unwrap();
        let f2 = tracker.pointer_down(8, 300, 400).unwrap();
        let mut f2 = f2;
        f2.session_id = 42;
        f2.screen_id = 1;
        let raw = f2.encode_frame();
        let mut dec = wire::FrameDecoder::default();
        let frames = dec.feed(&raw).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].message_type, TYPE_FINGER);
        let decoded = decode_finger(&frames[0].payload).unwrap();
        assert_eq!(decoded.session_id, 42);
        assert_eq!(decoded.screen_id, 1);
        assert_eq!(decoded.action, 5 | (1 << 8));
        assert_eq!(decoded.coords.len(), 2);
        assert_eq!(decoded.pointer_count, 2);
        assert_eq!(f1.action, 0);
    }

    #[test]
    fn command_frame_uses_official_nav_layout() {
        let raw = command_input(0, CommandType::Back, true);
        assert_eq!(raw[0], TYPE_COMMAND);
        let mut dec = wire::FrameDecoder::default();
        let frames = dec.feed(&raw).unwrap();
        let nav = super::super::validate_input(0, &raw);
        assert!(nav.is_ok(), "command frame must pass official validation");
        assert_eq!(frames[0].payload, vec![8, 0, 16, 1, 24, 1]);
    }
}
