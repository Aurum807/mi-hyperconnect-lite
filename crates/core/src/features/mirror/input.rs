//! Platform-independent pointer and keyboard mapping for mirror clients
//! (ported from CakeAL `mc-mirror::input`).

use super::wire_support::{CommandType, FingerCoord, MouseAction, ProtoFinger, TouchAction};

/// An axis-aligned rectangle in view pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl FitRect {
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

#[allow(clippy::cast_precision_loss)]
fn size_f(value: u32) -> f32 {
    value as f32
}

/// Largest rectangle with the video's aspect ratio that fits in a `(view_w × view_h)` viewport, centred.
#[must_use]
pub fn fit_rect(view_w: f32, view_h: f32, video_w: u32, video_h: u32) -> FitRect {
    if view_w <= 0.0 || view_h <= 0.0 || video_w == 0 || video_h == 0 {
        return FitRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    }
    let aspect = size_f(video_w) / size_f(video_h);
    let view_aspect = view_w / view_h;
    if view_aspect > aspect {
        let h = view_h;
        let w = h * aspect;
        FitRect {
            x: (view_w - w) / 2.0,
            y: 0.0,
            w,
            h,
        }
    } else {
        let w = view_w;
        let h = w / aspect;
        FitRect {
            x: 0.0,
            y: (view_h - h) / 2.0,
            w,
            h,
        }
    }
}

/// A point in phone pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhonePoint {
    pub x: i32,
    pub y: i32,
}

/// Maps a view point inside `fit` to phone pixels, clamped to the phone.
#[must_use]
pub fn to_phone_point(
    px: f32,
    py: f32,
    fit: FitRect,
    video_w: u32,
    video_h: u32,
) -> Option<PhonePoint> {
    if fit.is_empty() || video_w == 0 || video_h == 0 || !fit.contains(px, py) {
        return None;
    }
    let norm_x = ((px - fit.x) / fit.w).clamp(0.0, 1.0);
    let norm_y = ((py - fit.y) / fit.h).clamp(0.0, 1.0);
    Some(PhonePoint {
        x: pixel_index(norm_x * size_f(video_w), video_w),
        y: pixel_index(norm_y * size_f(video_h), video_h),
    })
}

#[allow(clippy::cast_possible_truncation)]
fn pixel_index(value: f32, size: u32) -> i32 {
    value.round().min(size_f(size) - 1.0).max(0.0) as i32
}

/// Phone pixels travelled by a synthetic finger per macOS-style scroll line.
pub const WHEEL_SWIPE_PIXELS_PER_LINE: f32 = 96.0;
/// Default adjustable wheel travel per host scroll line.
pub const DEFAULT_WHEEL_SWIPE_PIXELS_PER_LINE: u32 = 96;
/// Inclusive user-facing wheel sensitivity bounds, in phone pixels per line.
pub const MIN_WHEEL_SWIPE_PIXELS_PER_LINE: u32 = 1;
/// Inclusive maximum user-facing wheel sensitivity.
pub const MAX_WHEEL_SWIPE_PIXELS_PER_LINE: u32 = 1024;

/// Builds a touch-drag path that scrolls the same direction as a mouse wheel.
#[must_use]
pub fn wheel_swipe_path(
    pointer_x: i32,
    pointer_y: i32,
    delta_x: f32,
    delta_y: f32,
    video_w: u32,
    video_h: u32,
) -> Vec<PhonePoint> {
    wheel_swipe_path_with_density(
        pointer_x,
        pointer_y,
        delta_x,
        delta_y,
        video_w,
        video_h,
        WHEEL_SWIPE_PIXELS_PER_LINE,
    )
}

/// Same as [`wheel_swipe_path`] with a live user-selected phone-pixel density per host scroll line.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub fn wheel_swipe_path_with_density(
    pointer_x: i32,
    pointer_y: i32,
    delta_x: f32,
    delta_y: f32,
    video_w: u32,
    video_h: u32,
    pixels_per_line: f32,
) -> Vec<PhonePoint> {
    if !delta_x.is_finite() || !delta_y.is_finite() || video_w == 0 || video_h == 0 {
        return Vec::new();
    }
    let max_x = video_w.saturating_sub(1).min(i32::MAX as u32) as i32;
    let max_y = video_h.saturating_sub(1).min(i32::MAX as u32) as i32;
    let density = f64::from(pixels_per_line.clamp(
        MIN_WHEEL_SWIPE_PIXELS_PER_LINE as f32,
        MAX_WHEEL_SWIPE_PIXELS_PER_LINE as f32,
    ));
    let pixels = |delta: f32, max: i32| {
        (f64::from(delta) * density)
            .round()
            .clamp(-f64::from(max), f64::from(max)) as i32
    };
    let px = pixels(delta_x, max_x);
    let py = pixels(delta_y, max_y);
    if px == 0 && py == 0 {
        return Vec::new();
    }

    let axis = |pointer: i32, delta: i32, max: i32| -> (i32, i32) {
        let half = delta / 2;
        let (lo, hi) = if delta >= 0 {
            (0, max - delta)
        } else {
            (-delta, max)
        };
        let start = (pointer.saturating_sub(half)).clamp(lo, hi);
        (start, start + delta)
    };
    let (start_x, end_x) = axis(pointer_x.clamp(0, max_x), px, max_x);
    let (start_y, end_y) = axis(pointer_y.clamp(0, max_y), py, max_y);
    let distance = px.abs().max(py.abs());
    let steps = (distance / 8).clamp(6, 10);
    let mut points = Vec::with_capacity(steps as usize + 1);
    for step in 0..=steps {
        let ix =
            i64::from(start_x) + i64::from(end_x - start_x) * i64::from(step) / i64::from(steps);
        let iy =
            i64::from(start_y) + i64::from(end_y - start_y) * i64::from(step) / i64::from(steps);
        let point = PhonePoint {
            x: ix as i32,
            y: iy as i32,
        };
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    points
}

/// Maps a precision-touchpad pixel delta to a touch drag that moves the phone
/// content by the same visual distance as on the host.
#[must_use]
pub fn touchpad_swipe_path(
    pointer_x: i32,
    pointer_y: i32,
    delta_x: f32,
    delta_y: f32,
    video_w: u32,
    video_h: u32,
    view_w: f32,
) -> Vec<PhonePoint> {
    let (lines_x, lines_y) = touchpad_scroll_lines(delta_x, delta_y, video_w, view_w);
    wheel_swipe_path(pointer_x, pointer_y, lines_x, lines_y, video_w, video_h)
}

/// Carries fractional raw wheel-line remainders between host events.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct WheelRemainder {
    x: f32,
    y: f32,
}

impl WheelRemainder {
    #[allow(clippy::cast_precision_loss)]
    pub fn take(&mut self, dx: f32, dy: f32) -> (i32, i32) {
        self.x += dx;
        self.y += dy;
        let whole_x = trunc_toward_zero(self.x);
        let whole_y = trunc_toward_zero(self.y);
        self.x -= whole_x as f32;
        self.y -= whole_y as f32;
        (whole_x, whole_y)
    }
}

/// One native Android wheel event with its signed tick count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelAction {
    pub action: MouseAction,
    pub delta: i32,
}

/// Turns whole raw wheel ticks into Android mouse-wheel actions.
#[must_use]
pub fn wheel_actions(dx: i32, dy: i32) -> Vec<WheelAction> {
    let mut out = Vec::new();
    if dx != 0 {
        out.push(WheelAction {
            action: if dx > 0 {
                MouseAction::WheelLeft
            } else {
                MouseAction::WheelRight
            },
            delta: dx,
        });
    }
    if dy != 0 {
        out.push(WheelAction {
            action: if dy > 0 {
                MouseAction::WheelForward
            } else {
                MouseAction::WheelBackward
            },
            delta: dy,
        });
    }
    out
}

#[allow(clippy::cast_possible_truncation)]
fn trunc_toward_zero(value: f32) -> i32 {
    let truncated = if value >= 0.0 {
        value.floor()
    } else {
        value.ceil()
    };
    truncated.clamp(-1e9, 1e9) as i32
}

/// Converts a precision-touchpad pixel delta into line-equivalent units.
#[must_use]
pub fn touchpad_scroll_lines(delta_x: f32, delta_y: f32, video_w: u32, view_w: f32) -> (f32, f32) {
    let (pixels_x, pixels_y) = touchpad_scroll_pixels(delta_x, delta_y, video_w, view_w);
    (
        pixels_x / WHEEL_SWIPE_PIXELS_PER_LINE,
        pixels_y / WHEEL_SWIPE_PIXELS_PER_LINE,
    )
}

/// Converts a precision-touchpad pixel delta directly into phone pixels.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn touchpad_scroll_pixels(delta_x: f32, delta_y: f32, video_w: u32, view_w: f32) -> (f32, f32) {
    if !delta_x.is_finite() || !delta_y.is_finite() || view_w <= 0.0 || video_w == 0 {
        return (0.0, 0.0);
    }
    let phone_pixels_per_view_pixel = video_w as f32 / view_w;
    (
        delta_x * phone_pixels_per_view_pixel,
        delta_y * phone_pixels_per_view_pixel,
    )
}

/// Chooses the synthetic finger's starting phone pixel for a trackpad scroll.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub fn trackpad_scroll_anchor(
    anchor: PhonePoint,
    phone_delta_x: f32,
    phone_delta_y: f32,
    video_w: u32,
    video_h: u32,
) -> PhonePoint {
    let max_x = video_w.saturating_sub(1).min(i32::MAX as u32);
    let max_y = video_h.saturating_sub(1).min(i32::MAX as u32);
    if video_w == 0 || video_h == 0 {
        return anchor;
    }
    let mut x = anchor.x.clamp(0, max_x as i32);
    let y = anchor.y.clamp(0, max_y as i32);
    if phone_delta_x.abs() > phone_delta_y.abs() && phone_delta_x != 0.0 {
        let inset = (video_w as f32 * 0.03).round() as i32;
        let left = (video_w as f32 * 0.22).round() as i32;
        let right = (video_w as f32 * 0.78).round() as i32;
        x = if phone_delta_x > 0.0 {
            x.max(inset).min(left)
        } else {
            x.min((max_x as i32) - inset).max(right)
        };
    }
    PhonePoint { x, y }
}

/// Geometry of a two-finger pinch anchored at a fixed phone-pixel center.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinchTransform {
    center_x: f32,
    center_y: f32,
    initial_radius: f32,
    initial_angle: f32,
    max_x: f32,
    max_y: f32,
}

impl PinchTransform {
    /// Creates a pinch anchor from the phone-pixel location under the gesture.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn new(anchor_x: i32, anchor_y: i32, phone_w: u32, phone_h: u32) -> Self {
        let max_x = phone_w.saturating_sub(1) as f32;
        let max_y = phone_h.saturating_sub(1) as f32;
        let short = max_x.min(max_y).max(0.0);
        let initial_radius = short * 0.22;
        let initial_angle = if phone_w < phone_h {
            std::f32::consts::PI / 3.0
        } else {
            std::f32::consts::PI / 6.0
        };
        let spread = initial_radius * 1.8;
        let inset_x = spread * initial_angle.cos();
        let inset_y = spread * initial_angle.sin();
        let center_x =
            (anchor_x as f32).clamp(inset_x.min(max_x / 2.0), (max_x - inset_x).max(max_x / 2.0));
        let center_y =
            (anchor_y as f32).clamp(inset_y.min(max_y / 2.0), (max_y - inset_y).max(max_y / 2.0));
        Self {
            center_x,
            center_y,
            initial_radius,
            initial_angle,
            max_x,
            max_y,
        }
    }

    /// Returns the two finger positions for a cumulative scale factor.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn points(&self, scale: f32) -> [PhonePoint; 2] {
        let scale = scale.clamp(0.1, 8.0);
        let horizontal = self.initial_angle.cos();
        let vertical = -self.initial_angle.sin();
        let width = self.center_x.min(self.max_x - self.center_x).max(0.0);
        let height = self.center_y.min(self.max_y - self.center_y).max(0.0);
        let radius = (self.initial_radius * scale.max(0.18))
            .min(width / horizontal.abs().max(f32::EPSILON))
            .min(height / vertical.abs().max(f32::EPSILON));
        let dx = radius * horizontal;
        let dy = radius * vertical;
        [
            PhonePoint {
                x: (self.center_x - dx).round().clamp(0.0, self.max_x) as i32,
                y: (self.center_y - dy).round().clamp(0.0, self.max_y) as i32,
            },
            PhonePoint {
                x: (self.center_x + dx).round().clamp(0.0, self.max_x) as i32,
                y: (self.center_y + dy).round().clamp(0.0, self.max_y) as i32,
            },
        ]
    }
}

/// Boosts one incremental pinch ratio toward the macOS feel.
#[must_use]
pub fn trackpad_pinch_scale(scale: f32, delta: f32) -> f32 {
    if scale.is_nan() {
        return 1.0;
    }
    if !scale.is_finite() || !delta.is_finite() {
        return scale.clamp(0.1, 8.0);
    }
    (scale * (1.0 + delta).max(0.1).powf(1.65)).clamp(0.1, 8.0)
}

/// A key event to send to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AndroidKey {
    pub code: i32,
    pub meta: i32,
}

/// Android `META_SHIFT_ON`.
pub const META_SHIFT: i32 = 0x1;
/// Android `META_CTRL_ON | META_CTRL_LEFT_ON`.
pub const META_CTRL: i32 = 0x3000;

/// Maps a host key name (lower-case spelling) to an Android key.
#[must_use]
pub fn android_key(key: &str, shift: bool, ctrl: bool) -> Option<AndroidKey> {
    let meta = i32::from(shift);
    let simple = match key {
        "enter" | "return" => Some(66),
        "backspace" => Some(67),
        "delete" => Some(112),
        "tab" => Some(61),
        "left" => Some(21),
        "right" => Some(22),
        "up" => Some(19),
        "down" => Some(20),
        "home" => Some(122),
        "end" => Some(123),
        "pageup" => Some(92),
        "pagedown" => Some(93),
        "space" => Some(62),
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c @ 'a'..='z'), None) => Some(29 + i32::from(c as u8 - b'a')),
                (Some(c @ '0'..='9'), None) => Some(7 + i32::from(c as u8 - b'0')),
                _ => None,
            }
        }
    };
    let code = simple?;
    if ctrl {
        let shortcut = match key {
            "a" => Some(29),
            "c" => Some(31),
            "x" => Some(52),
            "z" => Some(54),
            _ => None,
        };
        return shortcut.map(|code| AndroidKey {
            code,
            meta: META_CTRL,
        });
    }
    Some(AndroidKey { code, meta })
}

/// The navigation command a host "escape" key stands for.
#[must_use]
pub const fn escape_command() -> CommandType {
    CommandType::Back
}

/// Touch sequence for a simple primary click at one point: down, then up.
#[must_use]
pub fn click_actions() -> [(TouchAction, bool); 2] {
    [(TouchAction::Down, true), (TouchAction::Up, false)]
}

const ACTION_POINTER_DOWN: u32 = 5;
const ACTION_POINTER_UP: u32 = 6;

/// Platform-independent multi-touch state machine producing Android `ProtoFinger` frames.
#[derive(Debug, Default, Clone)]
pub struct TouchTracker {
    active: Vec<(u64, FingerCoord)>,
}

impl TouchTracker {
    pub const fn new() -> Self {
        Self { active: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub fn len(&self) -> usize {
        self.active.len()
    }

    pub fn contains(&self, host_id: u64) -> bool {
        self.active.iter().any(|(id, _)| *id == host_id)
    }

    fn alloc_pointer_id(&self) -> Option<i32> {
        let max = i32::try_from(ProtoFinger::MAX_POINTERS).ok()?;
        (0..max).find(|candidate| {
            !self
                .active
                .iter()
                .any(|(_, coord)| coord.pointer_id == *candidate)
        })
    }

    fn frame(&self, action: u32) -> Option<ProtoFinger> {
        let coords: Vec<FingerCoord> = self.active.iter().map(|(_, coord)| *coord).collect();
        ProtoFinger::from_pointers(action, &coords)
    }

    pub fn pointer_down(&mut self, host_id: u64, x: i32, y: i32) -> Option<ProtoFinger> {
        if self.contains(host_id) {
            return self.pointer_move(host_id, x, y);
        }
        let pointer_id = self.alloc_pointer_id()?;
        let index = u32::try_from(self.active.len()).ok()?;
        self.active
            .push((host_id, FingerCoord { x, y, pointer_id }));
        let action = if index == 0 {
            TouchAction::Down as u32
        } else {
            ACTION_POINTER_DOWN | (index << 8)
        };
        self.frame(action)
    }

    pub fn pointer_move(&mut self, host_id: u64, x: i32, y: i32) -> Option<ProtoFinger> {
        let entry = self.active.iter_mut().find(|(id, _)| *id == host_id)?;
        if entry.1.x == x && entry.1.y == y {
            return None;
        }
        entry.1.x = x;
        entry.1.y = y;
        self.frame(TouchAction::Move as u32)
    }

    pub fn pointer_up(
        &mut self,
        host_id: u64,
        x: Option<i32>,
        y: Option<i32>,
    ) -> Option<ProtoFinger> {
        let index = self.active.iter().position(|(id, _)| *id == host_id)?;
        if let (Some(nx), Some(ny)) = (x, y) {
            self.active[index].1.x = nx;
            self.active[index].1.y = ny;
        }
        let action = if self.active.len() == 1 {
            TouchAction::Up as u32
        } else {
            ACTION_POINTER_UP | (u32::try_from(index).ok()? << 8)
        };
        let frame = self.frame(action);
        self.active.remove(index);
        frame
    }

    pub fn reconcile(&mut self, live_host_ids: &[u64]) -> Vec<ProtoFinger> {
        let stale: Vec<u64> = self
            .active
            .iter()
            .filter_map(|(id, _)| (!live_host_ids.contains(id)).then_some(*id))
            .collect();
        stale
            .into_iter()
            .filter_map(|id| self.pointer_up(id, None, None))
            .collect()
    }

    pub fn cancel_all(&mut self) -> Option<ProtoFinger> {
        if self.active.is_empty() {
            return None;
        }
        let frame = self.frame(TouchAction::Cancel as u32);
        self.active.clear();
        frame
    }
}

/// Outcome of a touch-drag update for scrollable desktop panels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchScrollUpdate {
    Ignored,
    Pending,
    Scroll { dx_lines: f32, dy_lines: f32 },
}

/// Outcome when a touch-scroll candidate lifts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchScrollEnd {
    Ignored,
    Tap,
    Scrolled {
        vx_lines_per_sec: f32,
        vy_lines_per_sec: f32,
    },
}

/// Converts a single-finger touchscreen drag into scroll lines (and lift velocity for inertia).
#[derive(Debug, Clone)]
pub struct TouchScrollTracker {
    threshold_px: f32,
    px_per_line: f32,
    active: Option<TouchScrollContact>,
}

const VELOCITY_WINDOW_MS: u64 = 90;
const VELOCITY_MAX_SAMPLES: usize = 8;
const FLING_MIN_START_LINES_PER_SEC: f32 = 1.5;
const FLING_STOP_LINES_PER_SEC: f32 = 0.35;
const FLING_MAX_LINES_PER_SEC: f32 = 80.0;
const FLING_DECAY_PER_SEC: f32 = 4.6;

#[derive(Debug, Clone, Copy)]
struct VelocitySample {
    time_ms: u64,
    dx_lines: f32,
    dy_lines: f32,
}

#[derive(Debug, Clone)]
struct TouchScrollContact {
    pointer_id: u32,
    start_x: f32,
    start_y: f32,
    last_x: f32,
    last_y: f32,
    mode: TouchScrollMode,
    samples: Vec<VelocitySample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TouchScrollMode {
    Pending,
    Vertical,
    Horizontal,
}

impl TouchScrollTracker {
    #[must_use]
    pub fn new(threshold_px: f32, px_per_line: f32) -> Self {
        Self {
            threshold_px: threshold_px.max(1.0),
            px_per_line: px_per_line.max(1.0),
            active: None,
        }
    }

    pub fn down(&mut self, pointer_id: u32, x: f32, y: f32) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.active = Some(TouchScrollContact {
            pointer_id,
            start_x: x,
            start_y: y,
            last_x: x,
            last_y: y,
            mode: TouchScrollMode::Pending,
            samples: Vec::with_capacity(VELOCITY_MAX_SAMPLES),
        });
        true
    }

    pub fn update(&mut self, pointer_id: u32, x: f32, y: f32) -> TouchScrollUpdate {
        self.update_at(pointer_id, x, y, 0)
    }

    pub fn update_at(&mut self, pointer_id: u32, x: f32, y: f32, now_ms: u64) -> TouchScrollUpdate {
        let Some(contact) = self.active.as_mut().filter(|c| c.pointer_id == pointer_id) else {
            return TouchScrollUpdate::Ignored;
        };
        let (horiz_lines, vert_lines) = match contact.mode {
            TouchScrollMode::Pending => {
                let travel_x = (x - contact.start_x).abs();
                let travel_y = (y - contact.start_y).abs();
                if travel_x.max(travel_y) < self.threshold_px {
                    return TouchScrollUpdate::Pending;
                }
                if travel_y >= travel_x {
                    contact.mode = TouchScrollMode::Vertical;
                    let vert = (y - contact.last_y) / self.px_per_line;
                    contact.last_x = x;
                    contact.last_y = y;
                    (0.0, vert)
                } else {
                    contact.mode = TouchScrollMode::Horizontal;
                    let horiz = (x - contact.last_x) / self.px_per_line;
                    contact.last_x = x;
                    contact.last_y = y;
                    (horiz, 0.0)
                }
            }
            TouchScrollMode::Vertical => {
                let vert = (y - contact.last_y) / self.px_per_line;
                contact.last_x = x;
                contact.last_y = y;
                (0.0, vert)
            }
            TouchScrollMode::Horizontal => {
                let horiz = (x - contact.last_x) / self.px_per_line;
                contact.last_x = x;
                contact.last_y = y;
                (horiz, 0.0)
            }
        };
        if now_ms > 0 {
            record_velocity_sample(&mut contact.samples, now_ms, horiz_lines, vert_lines);
        }
        TouchScrollUpdate::Scroll {
            dx_lines: horiz_lines,
            dy_lines: vert_lines,
        }
    }

    pub fn up(&mut self, pointer_id: u32) -> TouchScrollEnd {
        self.up_at(pointer_id, 0)
    }

    pub fn up_at(&mut self, pointer_id: u32, now_ms: u64) -> TouchScrollEnd {
        let Some(contact) = self.active.as_ref() else {
            return TouchScrollEnd::Ignored;
        };
        if contact.pointer_id != pointer_id {
            return TouchScrollEnd::Ignored;
        }
        let contact = self.active.take().expect("checked active");
        match contact.mode {
            TouchScrollMode::Pending => TouchScrollEnd::Tap,
            TouchScrollMode::Vertical | TouchScrollMode::Horizontal => {
                let (vx, vy) = estimate_velocity(&contact.samples, now_ms);
                TouchScrollEnd::Scrolled {
                    vx_lines_per_sec: vx,
                    vy_lines_per_sec: vy,
                }
            }
        }
    }

    pub fn cancel(&mut self, pointer_id: Option<u32>) {
        match (self.active.as_ref(), pointer_id) {
            (Some(c), Some(id)) if c.pointer_id == id => self.active = None,
            (_, None) => self.active = None,
            _ => {}
        }
    }
}

fn record_velocity_sample(
    samples: &mut Vec<VelocitySample>,
    now_ms: u64,
    horiz_lines: f32,
    vert_lines: f32,
) {
    let cutoff = now_ms.saturating_sub(VELOCITY_WINDOW_MS);
    samples.retain(|s| s.time_ms >= cutoff);
    if samples.len() >= VELOCITY_MAX_SAMPLES {
        samples.remove(0);
    }
    samples.push(VelocitySample {
        time_ms: now_ms,
        dx_lines: horiz_lines,
        dy_lines: vert_lines,
    });
}

fn estimate_velocity(samples: &[VelocitySample], now_ms: u64) -> (f32, f32) {
    if now_ms == 0 || samples.is_empty() {
        return (0.0, 0.0);
    }
    let cutoff = now_ms.saturating_sub(VELOCITY_WINDOW_MS);
    let recent: Vec<&VelocitySample> = samples.iter().filter(|s| s.time_ms >= cutoff).collect();
    let Some(first) = recent.first() else {
        return (0.0, 0.0);
    };
    let span_ms = now_ms.saturating_sub(first.time_ms).max(16);
    #[allow(clippy::cast_precision_loss)]
    let span_secs = span_ms as f32 / 1000.0;
    let sum_x: f32 = recent.iter().map(|s| s.dx_lines).sum();
    let sum_y: f32 = recent.iter().map(|s| s.dy_lines).sum();
    (
        (sum_x / span_secs).clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC),
        (sum_y / span_secs).clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC),
    )
}

/// Exponential-friction post-release scroll inertia stepper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollFling {
    vx_lines_per_sec: f32,
    vy_lines_per_sec: f32,
}

impl ScrollFling {
    #[must_use]
    pub fn start(horiz_vel: f32, vert_vel: f32) -> Option<Self> {
        if !horiz_vel.is_finite() || !vert_vel.is_finite() {
            return None;
        }
        let vx = horiz_vel.clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC);
        let vy = vert_vel.clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC);
        if vx.hypot(vy) < FLING_MIN_START_LINES_PER_SEC {
            return None;
        }
        Some(Self {
            vx_lines_per_sec: vx,
            vy_lines_per_sec: vy,
        })
    }

    pub fn step(&mut self, dt_secs: f32) -> Option<(f32, f32)> {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return None;
        }
        if self.vx_lines_per_sec.hypot(self.vy_lines_per_sec) < FLING_STOP_LINES_PER_SEC {
            return None;
        }
        let dx = self.vx_lines_per_sec * dt_secs;
        let dy = self.vy_lines_per_sec * dt_secs;
        let decay = (-FLING_DECAY_PER_SEC * dt_secs).exp();
        self.vx_lines_per_sec *= decay;
        self.vy_lines_per_sec *= decay;
        Some((dx, dy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_letterboxes_and_maps_phone_points() {
        let fit = fit_rect(1000.0, 1000.0, 1080, 2400);
        assert!(fit.w < fit.h);
        assert!((fit.x - (1000.0 - 450.0) / 2.0).abs() < 0.01);
        let p = to_phone_point(fit.x + fit.w / 2.0, fit.y + fit.h / 2.0, fit, 1080, 2400).unwrap();
        assert_eq!(p, PhonePoint { x: 540, y: 1200 });
        assert!(to_phone_point(1.0, 500.0, fit, 1080, 2400).is_none());
    }

    #[test]
    fn android_key_maps_navigation_and_ctrl_shortcuts() {
        assert_eq!(
            android_key("enter", false, false),
            Some(AndroidKey { code: 66, meta: 0 })
        );
        assert_eq!(
            android_key("a", true, false),
            Some(AndroidKey {
                code: 29,
                meta: META_SHIFT
            })
        );
        assert_eq!(
            android_key("c", false, true),
            Some(AndroidKey {
                code: 31,
                meta: META_CTRL
            })
        );
        assert_eq!(android_key("f1", false, false), None);
        assert_eq!(escape_command(), CommandType::Back);
    }

    #[test]
    fn touch_tracker_emits_pointer_down_and_up_indices() {
        let mut tracker = TouchTracker::new();
        let down = tracker.pointer_down(1, 10, 10).unwrap();
        assert_eq!(down.action, 0);
        let second = tracker.pointer_down(2, 20, 20).unwrap();
        assert_eq!(second.action, 5 | (1 << 8));
        assert_eq!(second.coords.len(), 2);
        let up = tracker.pointer_up(2, None, None).unwrap();
        assert_eq!(up.action, 6 | (1 << 8));
        let last = tracker.pointer_up(1, Some(11), Some(12)).unwrap();
        assert_eq!(last.action, 1);
        assert_eq!(last.coords[0].x, 11);
        assert!(tracker.is_empty());
    }

    #[test]
    fn wheel_actions_and_swipe_path_are_bounded() {
        let actions = wheel_actions(2, -3);
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].action, MouseAction::WheelLeft);
        assert_eq!(actions[1].action, MouseAction::WheelBackward);
        let path = wheel_swipe_path(100, 200, 0.0, -1.0, 1080, 2400);
        assert!(path.len() >= 2);
        assert!(
            path.iter()
                .all(|p| (0..1080).contains(&p.x) && (0..2400).contains(&p.y))
        );
        let mut rem = WheelRemainder::default();
        assert_eq!(rem.take(0.4, -0.6), (0, 0));
        assert_eq!(rem.take(0.7, -0.5), (1, -1));
    }

    #[test]
    fn pinch_transform_keeps_two_fingers_inside_screen() {
        let t = PinchTransform::new(540, 1200, 1080, 2400);
        let points = t.points(1.0);
        assert_eq!(points.len(), 2);
        for p in points {
            assert!((0..1080).contains(&p.x));
            assert!((0..2400).contains(&p.y));
        }
    }
}
