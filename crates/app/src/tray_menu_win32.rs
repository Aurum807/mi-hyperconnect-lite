//! Lightweight native Win32 rounded-corner Light-Mode animated tray context menu.
//!
//! Matches the Settings window corner radius (`16 pt`), Light-Mode palette, and
//! `SettingsPageAnim` horizontal slide + fade transition (`240 ms`, `ease_out_cubic`)
//! when navigating between the root menu and the 「妙享桌面」 phone submenu.
//! Pure Win32 `UpdateLayeredWindow` + `ab_glyph` DIB rendering (zero GPU, ~0.5 MB RAM).
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]
use crate::tray_state::TrayMenuSnapshot;
#[cfg(target_os = "windows")]
use crate::tray_state::{TrayAction, TrayDeviceState, TrayHubPage};
use mi_core::config::TrayCustomAction;

const MENU_WIDTH_PT: f32 = 176.0;
const WINDOW_RADIUS_PT: f32 = 16.0;
const SHADOW_PAD_PT: f32 = 10.0;
const PAD_V_PT: f32 = 4.0;
const ROW_H_PT: f32 = 26.0;
const DEVICE_ROW_H_PT: f32 = 38.0;
const HEADER_ROW_H_PT: f32 = 28.0;
const DIVIDER_H_PT: f32 = 5.0;
const PAGE_ANIM_SECS: f32 = 0.24;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuPage {
    Root,
    Mirror,
}

#[derive(Clone)]
enum HitAction {
    OpenMirrorPage,
    OpenMirrorSetup,
    OpenSend,
    CustomSlot(TrayCustomAction),
    OpenHub,
    Quit,
    BackToRoot,
    RefreshDevices,
    StopMirror,
    SelectDevice(mi_core::discovery::DeviceEndpoint),
}

#[derive(Clone)]
struct MenuRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl MenuRect {
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

#[derive(Clone)]
struct HitZone {
    rect: MenuRect,
    action: HitAction,
    keep_open: bool,
}

fn ease_out_cubic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    1.0 - (1.0 - c).powi(3)
}

fn root_content_height(snap: &TrayMenuSnapshot) -> f32 {
    let mut h = PAD_V_PT * 2.0;
    if snap.mirror_capability.is_visible() {
        h += ROW_H_PT;
    }
    // 传文件 (always visible in DoubleClick menu mode)
    h += ROW_H_PT;
    // Custom slots (0..=2)
    h += snap.resolved_custom_items().len() as f32 * ROW_H_PT;
    // Divider
    h += DIVIDER_H_PT;
    // 打开主界面 + 退出小米互联轻量版
    h += ROW_H_PT * 2.0;
    h
}

fn mirror_content_height(snap: &TrayMenuSnapshot) -> f32 {
    let mut h = PAD_V_PT * 2.0 + HEADER_ROW_H_PT + DIVIDER_H_PT;
    if snap.mirror_active {
        h += ROW_H_PT + 4.0;
    }
    let count = snap.mirror_devices.len().min(6);
    if count == 0 {
        h += 48.0;
    } else {
        h += count as f32 * DEVICE_ROW_H_PT;
    }
    h
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
    use std::{cell::RefCell, ffi::OsStr, os::windows::ffi::OsStrExt, sync::Arc, time::Instant};

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_ACTIVATE: u32 = 0x0006;
    const WM_KILLFOCUS: u32 = 0x0008;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_TIMER: u32 = 0x0113;
    const WM_POWERBROADCAST: u32 = 0x0218;
    const PBT_APMSUSPEND: usize = 0x0004;
    const PBT_APMRESUMESUSPEND: usize = 0x0007;
    const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
    const VK_ESCAPE: usize = 0x1B;
    const WA_INACTIVE: usize = 0;
    const TIMER_ANIM_ID: usize = 101;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_OVER: u8 = 0;
    const AC_SRC_ALPHA: u8 = 1;
    const DIB_RGB_COLORS: u32 = 0;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const MDT_EFFECTIVE_DPI: u32 = 0;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Size {
        cx: i32,
        cy: i32,
    }
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct BlendFunction {
        blend_op: u8,
        blend_flags: u8,
        source_constant_alpha: u8,
        alpha_format: u8,
    }
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 1],
    }
    #[repr(C)]
    struct WndClassW {
        style: u32,
        wnd_proc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
        cls_extra: i32,
        wnd_extra: i32,
        instance: isize,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[link(name = "shcore")]
    unsafe extern "system" {
        fn GetDpiForMonitor(hmonitor: isize, dpi_type: u32, dx: *mut u32, dy: *mut u32) -> i32;
    }

    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
        fn RegisterClassW(wc: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: isize,
            menu: isize,
            inst: isize,
            param: *mut core::ffi::c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn SetFocus(hwnd: isize) -> isize;
        fn SetTimer(hwnd: isize, id: usize, elapse: u32, proc: isize) -> usize;
        fn KillTimer(hwnd: isize, id: usize) -> i32;
        fn GetCursorPos(pt: *mut Point) -> i32;
        fn MonitorFromPoint(pt: Point, flags: u32) -> isize;
        fn GetMonitorInfoW(hmon: isize, info: *mut MonitorInfo) -> i32;
        fn GetDpiForSystem() -> u32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn CreateDIBSection(
            hdc: isize,
            pbmi: *const BitmapInfo,
            usage: u32,
            ppv_bits: *mut *mut u8,
            h_section: isize,
            offset: u32,
        ) -> isize;
        fn SelectObject(hdc: isize, hobj: isize) -> isize;
        fn DeleteObject(hobj: isize) -> i32;
        fn UpdateLayeredWindow(
            hwnd: isize,
            hdc_dst: isize,
            ppt_dst: *const Point,
            psize: *const Size,
            hdc_src: isize,
            ppt_src: *const Point,
            cr_key: u32,
            pblend: *const BlendFunction,
            flags: u32,
        ) -> i32;
        fn LoadCursorW(inst: isize, name: usize) -> isize;
        fn SetCursor(hcursor: isize) -> isize;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct PageAnim {
        from: MenuPage,
        to: MenuPage,
        forward: bool,
        started_at: Instant,
        from_h: f32,
        to_h: f32,
    }

    struct MenuState {
        hwnd: isize,
        visible: bool,
        anchor_x: i32,
        anchor_y: i32,
        scale: f32,
        work_area: Rect,
        page: MenuPage,
        anim: Option<PageAnim>,
        hover_idx: Option<usize>,
        pressed_idx: Option<usize>,
        hits: Vec<HitZone>,
        snapshot: TrayMenuSnapshot,
        font: Option<FontArc>,
        font_attempted: bool,
        on_action: Option<Arc<dyn Fn(TrayAction)>>,
        last_w: i32,
        last_h: i32,
        last_x: i32,
        last_y: i32,
        shown_at: Instant,
    }

    impl Default for MenuState {
        fn default() -> Self {
            Self {
                hwnd: 0,
                visible: false,
                anchor_x: 0,
                anchor_y: 0,
                scale: 1.0,
                work_area: Rect {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                },
                page: MenuPage::Root,
                anim: None,
                hover_idx: None,
                pressed_idx: None,
                hits: Vec::new(),
                snapshot: TrayMenuSnapshot::default(),
                font: None,
                font_attempted: false,
                on_action: None,
                last_w: 0,
                last_h: 0,
                last_x: 0,
                last_y: 0,
                shown_at: Instant::now(),
            }
        }
    }

    thread_local! {
        static STATE: RefCell<MenuState> = RefCell::new(MenuState::default());
    }

    fn load_menu_font() -> Option<FontArc> {
        let mut candidates = vec![
            r"C:\Windows\Fonts\MiSans-Regular.otf".to_string(),
            r"C:\Windows\Fonts\MiSans-Normal.otf".to_string(),
            r"C:\Windows\Fonts\MiSans-Regular.ttf".to_string(),
        ];
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(format!(
                r"{local}\Microsoft\Windows\Fonts\MiSans-Regular.otf"
            ));
            candidates.push(format!(
                r"{local}\Microsoft\Windows\Fonts\MiSans-Regular.ttf"
            ));
        }
        candidates.push(r"C:\Windows\Fonts\msyh.ttc".to_string());
        candidates.push(r"C:\Windows\Fonts\simhei.ttf".to_string());
        for path in candidates {
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(f) = ab_glyph::FontVec::try_from_vec_and_index(bytes, 0)
            {
                return Some(FontArc::new(f));
            }
        }
        None
    }

    struct Canvas {
        w: i32,
        h: i32,
        hdc: isize,
        hbmp: isize,
        old_bmp: isize,
        bits: *mut u8,
        clip_left: i32,
        clip_right: i32,
        clip_top: i32,
        clip_bottom: i32,
    }

    impl Canvas {
        fn new(w: i32, h: i32) -> Option<Self> {
            let w = w.max(1);
            let h = h.max(1);
            // SAFETY: Balanced `GetDC(0)` / `ReleaseDC(0, screen)` and DIB creation.
            unsafe {
                let screen = GetDC(0);
                let hdc = CreateCompatibleDC(screen);
                if hdc == 0 {
                    let _ = ReleaseDC(0, screen);
                    return None;
                }
                let bmi = BitmapInfo {
                    header: BitmapInfoHeader {
                        bi_size: core::mem::size_of::<BitmapInfoHeader>() as u32,
                        bi_width: w,
                        bi_height: -h,
                        bi_planes: 1,
                        bi_bit_count: 32,
                        bi_compression: DIB_RGB_COLORS,
                        bi_size_image: 0,
                        bi_x_pels_per_meter: 0,
                        bi_y_pels_per_meter: 0,
                        bi_clr_used: 0,
                        bi_clr_important: 0,
                    },
                    colors: [0],
                };
                let mut bits: *mut u8 = core::ptr::null_mut();
                let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
                let _ = ReleaseDC(0, screen);
                if hbmp == 0 || bits.is_null() {
                    let _ = DeleteDC(hdc);
                    return None;
                }
                let old_bmp = SelectObject(hdc, hbmp);
                core::ptr::write_bytes(bits, 0, (w as usize) * (h as usize) * 4);
                Some(Self {
                    w,
                    h,
                    hdc,
                    hbmp,
                    old_bmp,
                    bits,
                    clip_left: 0,
                    clip_right: w,
                    clip_top: 0,
                    clip_bottom: h,
                })
            }
        }

        fn set_clip(&mut self, l: i32, t: i32, r: i32, b: i32) {
            self.clip_left = l.max(0);
            self.clip_top = t.max(0);
            self.clip_right = r.min(self.w);
            self.clip_bottom = b.min(self.h);
        }

        fn reset_clip(&mut self) {
            self.set_clip(0, 0, self.w, self.h);
        }

        #[inline]
        fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: f32) {
            if x < self.clip_left
                || y < self.clip_top
                || x >= self.clip_right
                || y >= self.clip_bottom
                || a <= 0.002
            {
                return;
            }
            let a = a.clamp(0.0, 1.0);
            let idx = ((y * self.w + x) * 4) as usize;
            // SAFETY: Bounds checked strictly inside [0, w) x [0, h).
            unsafe {
                let ptr = self.bits.add(idx);
                let dst_b = *ptr as f32 / 255.0;
                let dst_g = *ptr.add(1) as f32 / 255.0;
                let dst_r = *ptr.add(2) as f32 / 255.0;
                let dst_a = *ptr.add(3) as f32 / 255.0;
                let out_a = a + dst_a * (1.0 - a);
                let out_b = (b as f32 / 255.0) * a + dst_b * (1.0 - a);
                let out_g = (g as f32 / 255.0) * a + dst_g * (1.0 - a);
                let out_r = (r as f32 / 255.0) * a + dst_r * (1.0 - a);
                *ptr = (out_b * 255.0).round().clamp(0.0, 255.0) as u8;
                *ptr.add(1) = (out_g * 255.0).round().clamp(0.0, 255.0) as u8;
                *ptr.add(2) = (out_r * 255.0).round().clamp(0.0, 255.0) as u8;
                *ptr.add(3) = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
            let r = r.min(hw).min(hh);
            let qx = (px - cx).abs() - hw + r;
            let qy = (py - cy).abs() - hh + r;
            (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
        }

        fn draw_card(
            &mut self,
            left: f32,
            top: f32,
            width: f32,
            height: f32,
            radius: f32,
            border_w: f32,
        ) {
            let cx = left + width * 0.5;
            let cy = top + height * 0.5;
            let hw = width * 0.5;
            let hh = height * 0.5;
            for y in 0..self.h {
                for x in 0..self.w {
                    let px = x as f32 + 0.5;
                    let py = y as f32 + 0.5;
                    let sd_sh = Self::sd_round_rect(px, py - 2.5, cx, cy, hw, hh, radius);
                    if sd_sh < 10.0 && sd_sh > -1.0 {
                        let sh_a = (1.0 - sd_sh.max(0.0) / 10.0).powi(2) * 0.14;
                        self.blend_px(x, y, 15, 23, 42, sh_a);
                    }
                    let sd = Self::sd_round_rect(px, py, cx, cy, hw, hh, radius);
                    let cov = (0.75 - sd).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        if sd >= -border_w - 0.5 {
                            self.blend_px(x, y, 203, 213, 225, cov);
                        }
                        let inner_cov = (0.75 - (sd + border_w)).clamp(0.0, 1.0);
                        if inner_cov > 0.0 {
                            self.blend_px(x, y, 255, 255, 255, inner_cov);
                        }
                    }
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn fill_round_rect(
            &mut self,
            l: f32,
            t: f32,
            w: f32,
            h: f32,
            r: f32,
            rgb: (u8, u8, u8),
            alpha: f32,
        ) {
            let x0 = (l.floor() as i32 - 1).max(self.clip_left);
            let x1 = ((l + w).ceil() as i32 + 1).min(self.clip_right);
            let y0 = (t.floor() as i32 - 1).max(self.clip_top);
            let y1 = ((t + h).ceil() as i32 + 1).min(self.clip_bottom);
            let cx = l + w * 0.5;
            let cy = t + h * 0.5;
            for y in y0..y1 {
                for x in x0..x1 {
                    let sd = Self::sd_round_rect(
                        x as f32 + 0.5,
                        y as f32 + 0.5,
                        cx,
                        cy,
                        w * 0.5,
                        h * 0.5,
                        r,
                    );
                    let cov = (0.7 - sd).clamp(0.0, 1.0) * alpha;
                    if cov > 0.0 {
                        self.blend_px(x, y, rgb.0, rgb.1, rgb.2, cov);
                    }
                }
            }
        }

        fn draw_circle(&mut self, cx: f32, cy: f32, r: f32, rgb: (u8, u8, u8), alpha: f32) {
            let x0 = ((cx - r - 1.5).floor() as i32).max(self.clip_left);
            let x1 = ((cx + r + 1.5).ceil() as i32).min(self.clip_right);
            let y0 = ((cy - r - 1.5).floor() as i32).max(self.clip_top);
            let y1 = ((cy + r + 1.5).ceil() as i32).min(self.clip_bottom);
            for y in y0..y1 {
                for x in x0..x1 {
                    let d =
                        ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - r;
                    let cov = (0.7 - d).clamp(0.0, 1.0) * alpha;
                    if cov > 0.0 {
                        self.blend_px(x, y, rgb.0, rgb.1, rgb.2, cov);
                    }
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_line(
            &mut self,
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
            thickness: f32,
            rgb: (u8, u8, u8),
            alpha: f32,
        ) {
            let dx = x1 - x0;
            let dy = y1 - y0;
            let len_sq = dx * dx + dy * dy;
            if len_sq < 1e-4 {
                return;
            }
            let min_x = (x0.min(x1) - thickness - 1.5).floor() as i32;
            let max_x = (x0.max(x1) + thickness + 1.5).ceil() as i32;
            let min_y = (y0.min(y1) - thickness - 1.5).floor() as i32;
            let max_y = (y0.max(y1) + thickness + 1.5).ceil() as i32;
            let half = thickness * 0.5;
            for y in min_y.max(self.clip_top)..max_y.min(self.clip_bottom) {
                for x in min_x.max(self.clip_left)..max_x.min(self.clip_right) {
                    let px = x as f32 + 0.5;
                    let py = y as f32 + 0.5;
                    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
                    let dist =
                        ((px - (x0 + t * dx)).powi(2) + (py - (y0 + t * dy)).powi(2)).sqrt() - half;
                    let cov = (0.65 - dist).clamp(0.0, 1.0) * alpha;
                    if cov > 0.0 {
                        self.blend_px(x, y, rgb.0, rgb.1, rgb.2, cov);
                    }
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_text(
            &mut self,
            font: &FontArc,
            text: &str,
            x: f32,
            center_y: f32,
            px_size: f32,
            max_w: f32,
            rgb: (u8, u8, u8),
            alpha: f32,
            align: TextAlign,
            bold: bool,
        ) {
            let sf = font.as_scaled(PxScale::from(px_size));
            let advance = |ch: char, prev: Option<char>| -> f32 {
                let gid = font.glyph_id(ch);
                let mut a = sf.h_advance(gid);
                if let Some(p) = prev {
                    a += sf.kern(font.glyph_id(p), gid);
                }
                a
            };
            let mut width = 0.0_f32;
            let mut prev = None;
            let mut fitted = String::new();
            let ellipsis_w = advance('…', None);
            let mut truncated = false;
            for ch in text.chars() {
                let cw = advance(ch, prev);
                if width + cw > max_w {
                    truncated = true;
                    break;
                }
                width += cw;
                prev = Some(ch);
                fitted.push(ch);
            }
            if truncated && !fitted.is_empty() {
                while !fitted.is_empty() && width + ellipsis_w > max_w {
                    if let Some(last) = fitted.pop() {
                        width -= advance(last, None);
                    }
                }
                fitted.push('…');
                width += ellipsis_w;
            }
            let start_x = match align {
                TextAlign::Left => x,
                TextAlign::Center => x - width * 0.5,
                TextAlign::Right => x - width,
            };
            let baseline = center_y + (sf.ascent() + sf.descent()) * 0.5;
            let passes: &[f32] = if bold { &[0.0, 0.40] } else { &[0.0] };
            let pass_gain: &[f32] = if bold { &[1.0, 0.65] } else { &[1.0] };
            for (&dx_off, &gain) in passes.iter().zip(pass_gain.iter()) {
                let mut pen_x = start_x + dx_off;
                let mut prev_ch = None;
                for ch in fitted.chars() {
                    let gid = font.glyph_id(ch);
                    if let Some(p) = prev_ch {
                        pen_x += sf.kern(font.glyph_id(p), gid);
                    }
                    let glyph = gid.with_scale_and_position(
                        PxScale::from(px_size),
                        ab_glyph::point(pen_x, baseline),
                    );
                    if let Some(outlined) = font.outline_glyph(glyph) {
                        let bounds = outlined.px_bounds();
                        let min_x = bounds.min.x as i32;
                        let min_y = bounds.min.y as i32;
                        outlined.draw(|gx, gy, cov| {
                            let lifted = (cov * gain).clamp(0.0, 1.0).powf(0.84) * alpha;
                            if lifted > 0.004 {
                                self.blend_px(
                                    min_x + gx as i32,
                                    min_y + gy as i32,
                                    rgb.0,
                                    rgb.1,
                                    rgb.2,
                                    lifted,
                                );
                            }
                        });
                    }
                    pen_x += sf.h_advance(gid);
                    prev_ch = Some(ch);
                }
            }
        }

        fn present(&self, hwnd: isize, x: i32, y: i32) {
            // SAFETY: Valid owned DIB + DC presented via `UpdateLayeredWindow`.
            unsafe {
                let screen = GetDC(0);
                let dst = Point { x, y };
                let src = Point { x: 0, y: 0 };
                let size = Size {
                    cx: self.w,
                    cy: self.h,
                };
                let blend = BlendFunction {
                    blend_op: AC_SRC_OVER,
                    blend_flags: 0,
                    source_constant_alpha: 255,
                    alpha_format: AC_SRC_ALPHA,
                };
                let _ = UpdateLayeredWindow(
                    hwnd, screen, &dst, &size, self.hdc, &src, 0, &blend, ULW_ALPHA,
                );
                let _ = ReleaseDC(0, screen);
            }
        }
    }

    impl Drop for Canvas {
        fn drop(&mut self) {
            // SAFETY: Restores original bitmap before freeing DIB and DC.
            unsafe {
                SelectObject(self.hdc, self.old_bmp);
                DeleteObject(self.hbmp);
                DeleteDC(self.hdc);
            }
        }
    }

    fn monitor_work_and_scale(x: i32, y: i32) -> (Rect, f32) {
        let mut mi = MonitorInfo {
            cb_size: core::mem::size_of::<MonitorInfo>() as u32,
            rc_work: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            ..Default::default()
        };
        let dpi: u32;
        // SAFETY: Stack locals match Win32 signatures.
        unsafe {
            let mon = MonitorFromPoint(Point { x, y }, MONITOR_DEFAULTTONEAREST);
            if mon != 0 {
                let _ = GetMonitorInfoW(mon, &mut mi);
                let mut dx = 0u32;
                let mut dy = 0u32;
                if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                    dpi = dx;
                } else {
                    dpi = GetDpiForSystem();
                }
            } else {
                dpi = GetDpiForSystem();
            }
        }
        let scale = (dpi as f32 / 96.0).clamp(1.0, 3.0);
        (mi.rc_work, scale)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_root_page(
        canvas: &mut Canvas,
        font: &FontArc,
        snap: &TrayMenuSnapshot,
        card_l: f32,
        card_t: f32,
        card_w: f32,
        s: f32,
        dx: f32,
        alpha: f32,
        hover_idx: Option<usize>,
        record_hits: &mut Option<Vec<HitZone>>,
    ) {
        let mut y = card_t + PAD_V_PT * s;
        let pad_x = 10.0 * s;
        let row_h = ROW_H_PT * s;
        let hover_pad = 5.0 * s;

        let mut push_hit = |rect: MenuRect, action: HitAction, keep_open: bool| -> usize {
            if let Some(hits) = record_hits.as_mut() {
                let idx = hits.len();
                hits.push(HitZone {
                    rect,
                    action,
                    keep_open,
                });
                idx
            } else {
                usize::MAX
            }
        };

        // 1. 妙享桌面 (ONLY shown when module is installed!)
        if snap.mirror_capability.is_visible() {
            let r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: row_h,
            };
            let is_ready = snap.mirror_capability.is_ready();
            let idx = push_hit(
                r.clone(),
                if is_ready {
                    HitAction::OpenMirrorPage
                } else {
                    HitAction::OpenMirrorSetup
                },
                is_ready,
            );
            if hover_idx == Some(idx) {
                canvas.fill_round_rect(
                    r.x,
                    r.y + 1.0 * s,
                    r.w,
                    r.h - 2.0 * s,
                    9.0 * s,
                    (241, 245, 249),
                    alpha,
                );
            }
            let title = if is_ready {
                "妙享桌面"
            } else {
                "妙享桌面（待配置）"
            };
            let text_col = if snap.mirror_active {
                (21, 128, 61)
            } else {
                (15, 23, 42)
            };
            canvas.draw_text(
                font,
                title,
                r.x + pad_x,
                r.y + r.h * 0.5,
                15.0 * s,
                r.w - 36.0 * s,
                text_col,
                alpha,
                TextAlign::Left,
                false,
            );
            if is_ready {
                let cx = r.x + r.w - 12.0 * s;
                let cy = r.y + r.h * 0.5;
                canvas.draw_line(
                    cx - 2.5 * s,
                    cy - 3.6 * s,
                    cx + 1.5 * s,
                    cy,
                    1.5 * s,
                    (100, 116, 139),
                    alpha,
                );
                canvas.draw_line(
                    cx + 1.5 * s,
                    cy,
                    cx - 2.5 * s,
                    cy + 3.6 * s,
                    1.5 * s,
                    (100, 116, 139),
                    alpha,
                );
                if snap.mirror_active {
                    canvas.draw_circle(cx - 10.0 * s, cy, 3.0 * s, (22, 163, 74), alpha);
                }
            }
            y += row_h;
        }

        // 2. 传文件 (default shown)
        {
            let r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: row_h,
            };
            let idx = push_hit(r.clone(), HitAction::OpenSend, false);
            if hover_idx == Some(idx) {
                canvas.fill_round_rect(
                    r.x,
                    r.y + 1.0 * s,
                    r.w,
                    r.h - 2.0 * s,
                    9.0 * s,
                    (241, 245, 249),
                    alpha,
                );
            }
            canvas.draw_text(
                font,
                "传文件",
                r.x + pad_x,
                r.y + r.h * 0.5,
                15.0 * s,
                r.w - 20.0 * s,
                (15, 23, 42),
                alpha,
                TextAlign::Left,
                false,
            );
            y += row_h;
        }

        // 3. Customizable slots (0..=2, hidden by default)
        for item in snap.resolved_custom_items() {
            let r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: row_h,
            };
            let keep_open =
                item.action.is_toggle() || item.action == TrayCustomAction::RefreshDevices;
            let idx = push_hit(r.clone(), HitAction::CustomSlot(item.action), keep_open);
            if hover_idx == Some(idx) {
                canvas.fill_round_rect(
                    r.x,
                    r.y + 1.0 * s,
                    r.w,
                    r.h - 2.0 * s,
                    9.0 * s,
                    (241, 245, 249),
                    alpha,
                );
            }
            canvas.draw_text(
                font,
                &item.label,
                r.x + pad_x,
                r.y + r.h * 0.5,
                15.0 * s,
                r.w - 58.0 * s,
                (15, 23, 42),
                alpha,
                TextAlign::Left,
                false,
            );
            if let Some(checked) = item.checked {
                let state_txt = item.active_hint.as_deref().unwrap_or(if checked {
                    "已开启"
                } else {
                    "已关闭"
                });
                let col = if checked {
                    (37, 99, 235)
                } else {
                    (100, 116, 139)
                };
                canvas.draw_text(
                    font,
                    state_txt,
                    r.x + r.w - pad_x,
                    r.y + r.h * 0.5,
                    12.0 * s,
                    52.0 * s,
                    col,
                    alpha,
                    TextAlign::Right,
                    false,
                );
            }
            y += row_h;
        }

        // Divider
        let div_y = y + DIVIDER_H_PT * 0.5 * s;
        canvas.draw_line(
            card_l + 11.0 * s + dx,
            div_y,
            card_l + card_w - 11.0 * s + dx,
            div_y,
            1.0 * s,
            (226, 232, 240),
            alpha,
        );
        y += DIVIDER_H_PT * s;

        // 4. 打开主界面
        {
            let r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: row_h,
            };
            let idx = push_hit(r.clone(), HitAction::OpenHub, false);
            if hover_idx == Some(idx) {
                canvas.fill_round_rect(
                    r.x,
                    r.y + 1.0 * s,
                    r.w,
                    r.h - 2.0 * s,
                    9.0 * s,
                    (241, 245, 249),
                    alpha,
                );
            }
            canvas.draw_text(
                font,
                "打开主界面",
                r.x + pad_x,
                r.y + r.h * 0.5,
                15.0 * s,
                r.w - 20.0 * s,
                (15, 23, 42),
                alpha,
                TextAlign::Left,
                false,
            );
            y += row_h;
        }

        // 5. 退出小米互联轻量版
        {
            let r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: row_h,
            };
            let idx = push_hit(r.clone(), HitAction::Quit, false);
            if hover_idx == Some(idx) {
                canvas.fill_round_rect(
                    r.x,
                    r.y + 1.0 * s,
                    r.w,
                    r.h - 2.0 * s,
                    9.0 * s,
                    (254, 242, 242),
                    alpha,
                );
            }
            let qcol = if hover_idx == Some(idx) {
                (185, 28, 28)
            } else {
                (71, 85, 105)
            };
            canvas.draw_text(
                font,
                "退出小米互联轻量版",
                r.x + pad_x,
                r.y + r.h * 0.5,
                15.0 * s,
                r.w - 20.0 * s,
                qcol,
                alpha,
                TextAlign::Left,
                false,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_mirror_page(
        canvas: &mut Canvas,
        font: &FontArc,
        snap: &TrayMenuSnapshot,
        card_l: f32,
        card_t: f32,
        card_w: f32,
        s: f32,
        dx: f32,
        alpha: f32,
        hover_idx: Option<usize>,
        record_hits: &mut Option<Vec<HitZone>>,
    ) {
        let mut y = card_t + PAD_V_PT * s;
        let hover_pad = 5.0 * s;
        let header_h = HEADER_ROW_H_PT * s;

        let mut push_hit = |rect: MenuRect, action: HitAction, keep_open: bool| -> usize {
            if let Some(hits) = record_hits.as_mut() {
                let idx = hits.len();
                hits.push(HitZone {
                    rect,
                    action,
                    keep_open,
                });
                idx
            } else {
                usize::MAX
            }
        };

        // Header: ← 妙享桌面    [刷新]
        let back_r = MenuRect {
            x: card_l + hover_pad + dx,
            y,
            w: card_w - hover_pad * 2.0 - 44.0 * s,
            h: header_h,
        };
        let back_idx = push_hit(back_r.clone(), HitAction::BackToRoot, true);
        if hover_idx == Some(back_idx) {
            canvas.fill_round_rect(
                back_r.x,
                back_r.y + 2.0 * s,
                back_r.w,
                back_r.h - 4.0 * s,
                9.0 * s,
                (241, 245, 249),
                alpha,
            );
        }
        let cx = back_r.x + 11.0 * s;
        let cy = back_r.y + back_r.h * 0.5;
        canvas.draw_line(
            cx + 2.2 * s,
            cy - 3.6 * s,
            cx - 1.8 * s,
            cy,
            1.5 * s,
            (71, 85, 105),
            alpha,
        );
        canvas.draw_line(
            cx - 1.8 * s,
            cy,
            cx + 2.2 * s,
            cy + 3.6 * s,
            1.5 * s,
            (71, 85, 105),
            alpha,
        );
        canvas.draw_text(
            font,
            "妙享桌面",
            back_r.x + 20.0 * s,
            cy,
            15.0 * s,
            back_r.w - 24.0 * s,
            (15, 23, 42),
            alpha,
            TextAlign::Left,
            true,
        );

        let ref_r = MenuRect {
            x: card_l + card_w - hover_pad - 40.0 * s + dx,
            y: y + 4.0 * s,
            w: 40.0 * s,
            h: header_h - 8.0 * s,
        };
        let ref_idx = push_hit(ref_r.clone(), HitAction::RefreshDevices, true);
        let ref_bg = if hover_idx == Some(ref_idx) {
            (226, 232, 240)
        } else {
            (237, 242, 247)
        };
        canvas.fill_round_rect(ref_r.x, ref_r.y, ref_r.w, ref_r.h, 8.0 * s, ref_bg, alpha);
        canvas.draw_text(
            font,
            "刷新",
            ref_r.x + ref_r.w * 0.5,
            ref_r.y + ref_r.h * 0.5,
            12.0 * s,
            ref_r.w - 6.0 * s,
            (37, 99, 235),
            alpha,
            TextAlign::Center,
            false,
        );
        y += header_h;

        let div_y = y + DIVIDER_H_PT * 0.5 * s;
        canvas.draw_line(
            card_l + 11.0 * s + dx,
            div_y,
            card_l + card_w - 11.0 * s + dx,
            div_y,
            1.0 * s,
            (226, 232, 240),
            alpha,
        );
        y += DIVIDER_H_PT * s;

        // Active mirror status bar + Stop button
        if snap.mirror_active {
            let bar_h = ROW_H_PT * s;
            let bar_r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: bar_h,
            };
            canvas.fill_round_rect(
                bar_r.x,
                bar_r.y,
                bar_r.w,
                bar_r.h,
                9.0 * s,
                (230, 247, 237),
                alpha,
            );
            let dev_name = snap.mirror_device_name.as_deref().unwrap_or("手机");
            canvas.draw_circle(
                bar_r.x + 10.0 * s,
                bar_r.y + bar_r.h * 0.5,
                3.0 * s,
                (22, 163, 74),
                alpha,
            );
            canvas.draw_text(
                font,
                &format!("投屏中：{dev_name}"),
                bar_r.x + 18.0 * s,
                bar_r.y + bar_r.h * 0.5,
                12.5 * s,
                bar_r.w - 64.0 * s,
                (21, 128, 61),
                alpha,
                TextAlign::Left,
                false,
            );
            let stop_r = MenuRect {
                x: bar_r.x + bar_r.w - 43.0 * s,
                y: bar_r.y + 3.0 * s,
                w: 40.0 * s,
                h: bar_r.h - 6.0 * s,
            };
            let stop_idx = push_hit(stop_r.clone(), HitAction::StopMirror, false);
            let stop_bg = if hover_idx == Some(stop_idx) {
                (254, 226, 226)
            } else {
                (255, 255, 255)
            };
            canvas.fill_round_rect(
                stop_r.x,
                stop_r.y,
                stop_r.w,
                stop_r.h,
                7.0 * s,
                stop_bg,
                alpha,
            );
            canvas.draw_text(
                font,
                "结束",
                stop_r.x + stop_r.w * 0.5,
                stop_r.y + stop_r.h * 0.5,
                12.0 * s,
                stop_r.w - 6.0 * s,
                (185, 28, 28),
                alpha,
                TextAlign::Center,
                false,
            );
            y += bar_h + 3.0 * s;
        }

        if snap.mirror_devices.is_empty() {
            canvas.draw_text(
                font,
                "暂无可投屏手机",
                card_l + 14.0 * s + dx,
                y + 17.0 * s,
                14.0 * s,
                card_w - 28.0 * s,
                (71, 85, 105),
                alpha,
                TextAlign::Left,
                false,
            );
            canvas.draw_text(
                font,
                "请确认手机与电脑在同一局域网",
                card_l + 14.0 * s + dx,
                y + 34.0 * s,
                11.8 * s,
                card_w - 28.0 * s,
                (148, 163, 184),
                alpha,
                TextAlign::Left,
                false,
            );
            return;
        }

        for dev in snap.mirror_devices.iter().take(6) {
            let dh = DEVICE_ROW_H_PT * s;
            let r = MenuRect {
                x: card_l + hover_pad + dx,
                y,
                w: card_w - hover_pad * 2.0,
                h: dh,
            };
            let idx = push_hit(
                r.clone(),
                HitAction::SelectDevice(dev.endpoint.clone()),
                false,
            );
            if hover_idx == Some(idx) {
                canvas.fill_round_rect(
                    r.x,
                    r.y + 1.0 * s,
                    r.w,
                    r.h - 2.0 * s,
                    9.0 * s,
                    (241, 245, 249),
                    alpha,
                );
            }
            let dot_col = match dev.state {
                TrayDeviceState::Mirroring | TrayDeviceState::Connected => (22, 163, 74),
                TrayDeviceState::MirrorConnecting | TrayDeviceState::Connecting => (217, 119, 6),
                TrayDeviceState::Discovered => (37, 99, 235),
                TrayDeviceState::Disconnected => (148, 163, 184),
            };
            canvas.draw_circle(r.x + 10.0 * s, r.y + dh * 0.5, 3.2 * s, dot_col, alpha);
            canvas.draw_text(
                font,
                &dev.display_name,
                r.x + 20.0 * s,
                r.y + 13.0 * s,
                14.5 * s,
                r.w - 26.0 * s,
                (15, 23, 42),
                alpha,
                TextAlign::Left,
                false,
            );
            let sub_col = match dev.state {
                TrayDeviceState::Mirroring | TrayDeviceState::Connected => (21, 128, 61),
                TrayDeviceState::MirrorConnecting | TrayDeviceState::Connecting => (180, 83, 9),
                TrayDeviceState::Discovered | TrayDeviceState::Disconnected => (100, 116, 139),
            };
            canvas.draw_text(
                font,
                dev.state.subtitle(),
                r.x + 20.0 * s,
                r.y + 27.5 * s,
                11.8 * s,
                r.w - 26.0 * s,
                sub_col,
                alpha,
                TextAlign::Left,
                false,
            );
            y += dh;
        }
    }

    struct RenderFrame {
        hwnd: isize,
        canvas: Canvas,
        win_x: i32,
        win_y: i32,
        kill_timer: bool,
    }

    /// Purely builds the next DIB frame while `STATE` is borrowed. Caller MUST
    /// drop the `STATE` borrow before calling `KillTimer` or `canvas.present`.
    fn build_frame(st: &mut MenuState) -> Option<RenderFrame> {
        if !st.visible || st.hwnd == 0 {
            return None;
        }
        if !st.font_attempted {
            st.font_attempted = true;
            st.font = load_menu_font();
        }
        let font = st.font.clone()?;
        let s = st.scale;
        let pad = (SHADOW_PAD_PT * s).round();
        let card_w = (MENU_WIDTH_PT * s).round();

        let mut kill_timer = false;
        let (card_h_pt, anim_state) = if let Some(ref anim) = st.anim {
            let raw_t = (anim.started_at.elapsed().as_secs_f32() / PAGE_ANIM_SECS).clamp(0.0, 1.0);
            if raw_t >= 1.0 {
                let target_page = anim.to;
                st.page = target_page;
                st.anim = None;
                kill_timer = true;
                let h = if target_page == MenuPage::Root {
                    root_content_height(&st.snapshot)
                } else {
                    mirror_content_height(&st.snapshot)
                };
                (h, None)
            } else {
                let t = ease_out_cubic(raw_t);
                let h = anim.from_h + (anim.to_h - anim.from_h) * t;
                (h, Some((anim.from, anim.to, anim.forward, t)))
            }
        } else {
            let h = if st.page == MenuPage::Root {
                root_content_height(&st.snapshot)
            } else {
                mirror_content_height(&st.snapshot)
            };
            (h, None)
        };

        let card_h = (card_h_pt * s).round();
        let total_w = (card_w + pad * 2.0) as i32;
        let total_h = (card_h + pad * 2.0) as i32;

        // Smart cursor anchor clamped inside monitor work area.
        let wa = st.work_area;
        let mut win_x = st.anchor_x - pad as i32;
        if win_x + total_w > wa.right {
            win_x = (wa.right - total_w).max(wa.left);
        }
        if win_x < wa.left {
            win_x = wa.left;
        }
        let mut win_y = st.anchor_y - total_h + pad as i32;
        if win_y < wa.top {
            win_y = st.anchor_y - pad as i32;
        }
        if win_y + total_h > wa.bottom {
            win_y = (wa.bottom - total_h).max(wa.top);
        }

        let mut canvas = Canvas::new(total_w, total_h)?;
        canvas.draw_card(
            pad,
            pad,
            card_w,
            card_h,
            WINDOW_RADIUS_PT * s,
            1.0_f32.max(s * 0.8),
        );

        // Clip inner pages strictly to the rounded card rectangle interior.
        let clip_l = (pad + 2.0).floor() as i32;
        let clip_t = (pad + 2.0).floor() as i32;
        let clip_r = (pad + card_w - 2.0).ceil() as i32;
        let clip_b = (pad + card_h - 2.0).ceil() as i32;
        canvas.set_clip(clip_l, clip_t, clip_r, clip_b);

        let mut new_hits = Some(Vec::new());
        if let Some((from, to, forward, t)) = anim_state {
            // Exact SettingsPageAnim transition curves matching ui.rs!
            let mut no_hits: Option<Vec<HitZone>> = None;
            if forward {
                let out_dx = -card_w * 0.30 * t;
                let out_alpha = (1.0 - t).powf(1.35);
                let in_dx = card_w * (1.0 - t);
                let in_alpha = (t * 1.25).clamp(0.0, 1.0);
                if from == MenuPage::Root {
                    render_root_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        out_dx,
                        out_alpha,
                        None,
                        &mut no_hits,
                    );
                } else {
                    render_mirror_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        out_dx,
                        out_alpha,
                        None,
                        &mut no_hits,
                    );
                }
                if to == MenuPage::Mirror {
                    render_mirror_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        in_dx,
                        in_alpha,
                        None,
                        &mut no_hits,
                    );
                } else {
                    render_root_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        in_dx,
                        in_alpha,
                        None,
                        &mut no_hits,
                    );
                }
            } else {
                let in_dx = -card_w * 0.30 * (1.0 - t);
                let in_alpha = (0.35 + 0.65 * t).clamp(0.0, 1.0);
                let out_dx = card_w * t;
                let out_alpha = (1.0 - t).powf(1.35);
                if to == MenuPage::Root {
                    render_root_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        in_dx,
                        in_alpha,
                        None,
                        &mut no_hits,
                    );
                } else {
                    render_mirror_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        in_dx,
                        in_alpha,
                        None,
                        &mut no_hits,
                    );
                }
                if from == MenuPage::Mirror {
                    render_mirror_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        out_dx,
                        out_alpha,
                        None,
                        &mut no_hits,
                    );
                } else {
                    render_root_page(
                        &mut canvas,
                        &font,
                        &st.snapshot,
                        pad,
                        pad,
                        card_w,
                        s,
                        out_dx,
                        out_alpha,
                        None,
                        &mut no_hits,
                    );
                }
            }
            st.hits.clear();
        } else {
            if st.page == MenuPage::Root {
                render_root_page(
                    &mut canvas,
                    &font,
                    &st.snapshot,
                    pad,
                    pad,
                    card_w,
                    s,
                    0.0,
                    1.0,
                    st.hover_idx,
                    &mut new_hits,
                );
            } else {
                render_mirror_page(
                    &mut canvas,
                    &font,
                    &st.snapshot,
                    pad,
                    pad,
                    card_w,
                    s,
                    0.0,
                    1.0,
                    st.hover_idx,
                    &mut new_hits,
                );
            }
            st.hits = new_hits.unwrap_or_default();
        }
        canvas.reset_clip();
        st.last_w = total_w;
        st.last_h = total_h;
        st.last_x = win_x;
        st.last_y = win_y;
        Some(RenderFrame {
            hwnd: st.hwnd,
            canvas,
            win_x,
            win_y,
            kill_timer,
        })
    }

    pub(super) fn render_current_safe() {
        let frame = STATE.with(|s| {
            let mut st = s.try_borrow_mut().ok()?;
            build_frame(&mut st)
        });
        if let Some(f) = frame {
            if f.kill_timer {
                // SAFETY: Stops animation timer outside any `STATE` borrow.
                unsafe {
                    let _ = KillTimer(f.hwnd, TIMER_ANIM_ID);
                }
            }
            f.canvas.present(f.hwnd, f.win_x, f.win_y);
        }
    }

    pub(super) fn hide_menu_safe() {
        let hwnd_to_hide = STATE.with(|s| {
            let Ok(mut st) = s.try_borrow_mut() else {
                return None;
            };
            let was_visible = st.visible || st.anim.is_some();
            st.visible = false;
            st.anim = None;
            st.hover_idx = None;
            st.pressed_idx = None;
            st.hits.clear();
            if was_visible && st.hwnd != 0 {
                Some(st.hwnd)
            } else {
                None
            }
        });
        // Execute Win32 calls strictly AFTER dropping `STATE` borrow so
        // synchronous `WM_KILLFOCUS` / `WM_ACTIVATE` re-entry cannot panic!
        if let Some(hwnd) = hwnd_to_hide {
            // SAFETY: Valid owned popup HWND; no `STATE` borrow is held.
            unsafe {
                let _ = KillTimer(hwnd, TIMER_ANIM_ID);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    fn start_page_transition_safe(next: MenuPage) {
        let timer_hwnd = STATE.with(|s| {
            let Ok(mut st) = s.try_borrow_mut() else {
                return None;
            };
            if st.page == next || st.anim.is_some() || st.hwnd == 0 {
                return None;
            }
            let from = st.page;
            let forward = next == MenuPage::Mirror;
            let from_h = if from == MenuPage::Root {
                root_content_height(&st.snapshot)
            } else {
                mirror_content_height(&st.snapshot)
            };
            let to_h = if next == MenuPage::Root {
                root_content_height(&st.snapshot)
            } else {
                mirror_content_height(&st.snapshot)
            };
            st.hover_idx = None;
            st.pressed_idx = None;
            st.anim = Some(PageAnim {
                from,
                to: next,
                forward,
                started_at: Instant::now(),
                from_h,
                to_h,
            });
            st.page = next;
            Some(st.hwnd)
        });
        if let Some(hwnd) = timer_hwnd {
            // SAFETY: 16ms timer drives smooth 60fps transition exclusively during the 240ms slide.
            unsafe {
                let _ = SetTimer(hwnd, TIMER_ANIM_ID, 16, 0);
            }
            render_current_safe();
        }
    }

    fn emit_action(action: TrayAction) {
        let cb = STATE.with(|s| s.try_borrow().ok().and_then(|st| st.on_action.clone()));
        if let Some(cb) = cb {
            cb(action);
        }
    }

    fn execute_hit(hit: HitAction, keep_open: bool) {
        match hit {
            HitAction::OpenMirrorPage => {
                start_page_transition_safe(MenuPage::Mirror);
            }
            HitAction::BackToRoot => {
                start_page_transition_safe(MenuPage::Root);
            }
            HitAction::OpenMirrorSetup => {
                hide_menu_safe();
                emit_action(TrayAction::ShowHubSubPage(TrayHubPage::Mirror));
            }
            HitAction::OpenSend => {
                hide_menu_safe();
                emit_action(TrayAction::ShowSend);
            }
            HitAction::CustomSlot(act) => {
                if !keep_open {
                    hide_menu_safe();
                }
                match act {
                    TrayCustomAction::RefreshDevices => emit_action(TrayAction::RefreshDevices),
                    TrayCustomAction::PhoneNotify => emit_action(TrayAction::TriggerExtension {
                        id: "mi-notify".into(),
                        device: None,
                    }),
                    TrayCustomAction::PhoneCamera => emit_action(TrayAction::TriggerExtension {
                        id: "mi-camera".into(),
                        device: None,
                    }),
                    TrayCustomAction::BleDiscovery => emit_action(TrayAction::TriggerExtension {
                        id: "mi-ble".into(),
                        device: None,
                    }),
                    TrayCustomAction::None => {}
                    toggle => emit_action(TrayAction::ToggleQuickAction(toggle)),
                }
            }
            HitAction::OpenHub => {
                hide_menu_safe();
                emit_action(TrayAction::ShowHub);
            }
            HitAction::Quit => {
                hide_menu_safe();
                emit_action(TrayAction::Quit);
            }
            HitAction::RefreshDevices => {
                emit_action(TrayAction::RefreshDevices);
            }
            HitAction::StopMirror => {
                hide_menu_safe();
                emit_action(TrayAction::StopMirror);
            }
            HitAction::SelectDevice(ep) => {
                hide_menu_safe();
                emit_action(TrayAction::SelectMirrorDevice(ep));
            }
        }
    }

    fn wnd_proc_inner(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
        match msg {
            WM_POWERBROADCAST => {
                if wp == PBT_APMSUSPEND {
                    emit_action(TrayAction::SystemPowerEvent { resumed: false });
                } else if wp == PBT_APMRESUMESUSPEND || wp == PBT_APMRESUMEAUTOMATIC {
                    emit_action(TrayAction::SystemPowerEvent { resumed: true });
                }
                return 1;
            }
            WM_TIMER if wp == TIMER_ANIM_ID => {
                render_current_safe();
                return 0;
            }
            WM_ACTIVATE if (wp & 0xFFFF) == WA_INACTIVE => {
                let should_hide = STATE.with(|s| {
                    s.try_borrow().ok().is_some_and(|st| {
                        st.visible && st.shown_at.elapsed() >= std::time::Duration::from_millis(120)
                    })
                });
                if should_hide {
                    hide_menu_safe();
                }
                return 0;
            }
            WM_KILLFOCUS => {
                let should_hide = STATE.with(|s| {
                    s.try_borrow().ok().is_some_and(|st| {
                        st.visible && st.shown_at.elapsed() >= std::time::Duration::from_millis(120)
                    })
                });
                if should_hide {
                    hide_menu_safe();
                }
                return 0;
            }
            WM_KEYDOWN if wp == VK_ESCAPE => {
                let is_mirror = STATE.with(|s| {
                    s.try_borrow()
                        .ok()
                        .is_some_and(|st| st.page == MenuPage::Mirror)
                });
                if is_mirror {
                    start_page_transition_safe(MenuPage::Root);
                } else {
                    hide_menu_safe();
                }
                return 0;
            }
            WM_MOUSEMOVE => {
                let x = (lp as usize & 0xFFFF) as u16 as i16 as f32;
                let y = ((lp as usize >> 16) & 0xFFFF) as u16 as i16 as f32;
                let (over_hit, next_frame) = STATE.with(|s| {
                    let Ok(mut st) = s.try_borrow_mut() else {
                        return (false, None);
                    };
                    let next = st.hits.iter().position(|h| h.rect.contains(x, y));
                    let frame = if next != st.hover_idx {
                        st.hover_idx = next;
                        build_frame(&mut st)
                    } else {
                        None
                    };
                    (next.is_some(), frame)
                });
                if let Some(f) = next_frame {
                    if f.kill_timer {
                        // SAFETY: Stops animation timer outside any `STATE` borrow.
                        unsafe {
                            let _ = KillTimer(f.hwnd, TIMER_ANIM_ID);
                        }
                    }
                    f.canvas.present(f.hwnd, f.win_x, f.win_y);
                }
                const IDC_HAND: usize = 32649;
                const IDC_ARROW: usize = 32512;
                // SAFETY: Standard Win32 system cursor handles.
                unsafe {
                    let cur = LoadCursorW(0, if over_hit { IDC_HAND } else { IDC_ARROW });
                    if cur != 0 {
                        let _ = SetCursor(cur);
                    }
                }
                return 0;
            }
            WM_LBUTTONDOWN => {
                let x = (lp as usize & 0xFFFF) as u16 as i16 as f32;
                let y = ((lp as usize >> 16) & 0xFFFF) as u16 as i16 as f32;
                STATE.with(|s| {
                    if let Ok(mut st) = s.try_borrow_mut() {
                        st.pressed_idx = st.hits.iter().position(|h| h.rect.contains(x, y));
                    }
                });
                return 0;
            }
            WM_LBUTTONUP => {
                let x = (lp as usize & 0xFFFF) as u16 as i16 as f32;
                let y = ((lp as usize >> 16) & 0xFFFF) as u16 as i16 as f32;
                let fired = STATE.with(|s| {
                    let Ok(mut st) = s.try_borrow_mut() else {
                        return None;
                    };
                    let pressed = st.pressed_idx.take();
                    let released = st.hits.iter().position(|h| h.rect.contains(x, y));
                    if let (Some(p), Some(r)) = (pressed, released)
                        && p == r
                        && let Some(hit) = st.hits.get(r)
                    {
                        Some((hit.action.clone(), hit.keep_open))
                    } else {
                        None
                    }
                });
                if let Some((action, keep_open)) = fired {
                    execute_hit(action, keep_open);
                }
                return 0;
            }
            _ => {}
        }
        // SAFETY: Default window procedure for unhandled messages.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wnd_proc_inner(hwnd, msg, wp, lp)
        }))
        .unwrap_or_else(|_| {
            // SAFETY: Prevents any panic from unwinding across the Win32 FFI boundary.
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        })
    }

    pub struct TrayMenuHost {
        hwnd: isize,
    }

    impl TrayMenuHost {
        pub fn new(on_action: Arc<dyn Fn(TrayAction)>) -> Option<Self> {
            let cls_name = wide("MiHyperConnectLite_TrayMenu");
            // SAFETY: Registers window class once per process and creates hidden layered popup.
            let hwnd = unsafe {
                let hinst = GetModuleHandleW(core::ptr::null());
                let wc = WndClassW {
                    style: 0,
                    wnd_proc,
                    cls_extra: 0,
                    wnd_extra: 0,
                    instance: hinst,
                    icon: 0,
                    cursor: 0,
                    background: 0,
                    menu_name: core::ptr::null(),
                    class_name: cls_name.as_ptr(),
                };
                let _ = RegisterClassW(&wc);
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                    cls_name.as_ptr(),
                    wide("").as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    0,
                    0,
                    hinst,
                    core::ptr::null_mut(),
                )
            };
            if hwnd == 0 {
                return None;
            }
            STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.hwnd = hwnd;
                st.on_action = Some(on_action);
            });
            Some(Self { hwnd })
        }

        pub fn update_snapshot(&self, snapshot: TrayMenuSnapshot) {
            let frame = STATE.with(|s| {
                let Ok(mut st) = s.try_borrow_mut() else {
                    return None;
                };
                st.snapshot = snapshot;
                // If mirror module was uninstalled while viewing Level 2, return safely to root.
                if st.page == MenuPage::Mirror && !st.snapshot.mirror_capability.is_ready() {
                    st.page = MenuPage::Root;
                    st.anim = None;
                }
                if st.visible {
                    build_frame(&mut st)
                } else {
                    None
                }
            });
            if let Some(f) = frame {
                if f.kill_timer {
                    // SAFETY: Stops animation timer outside any `STATE` borrow.
                    unsafe {
                        let _ = KillTimer(f.hwnd, TIMER_ANIM_ID);
                    }
                }
                f.canvas.present(f.hwnd, f.win_x, f.win_y);
            }
        }

        pub fn show_at_cursor(&self, hint_pos: Option<(i32, i32)>, snapshot: TrayMenuSnapshot) {
            let mut pt = Point::default();
            // Prefer physical cursor coordinates from GetCursorPos; fall back to
            // tray-icon hint only if the query fails.
            // SAFETY: `pt` is valid writable stack storage matching Win32 `POINT`.
            let (ax, ay) = if unsafe { GetCursorPos(&mut pt) } != 0 {
                (pt.x, pt.y)
            } else {
                hint_pos.unwrap_or((0, 0))
            };
            let (work_area, scale) = monitor_work_and_scale(ax, ay);
            let frame = STATE.with(|s| {
                let Ok(mut st) = s.try_borrow_mut() else {
                    return None;
                };
                st.snapshot = snapshot;
                st.page = MenuPage::Root;
                st.anim = None;
                st.hover_idx = None;
                st.pressed_idx = None;
                st.anchor_x = ax;
                st.anchor_y = ay;
                st.work_area = work_area;
                st.scale = scale;
                st.visible = true;
                st.shown_at = Instant::now();
                build_frame(&mut st)
            });
            let Some(f) = frame else {
                return;
            };
            // Present DIB & show window strictly AFTER dropping `STATE` borrow.
            f.canvas.present(f.hwnd, f.win_x, f.win_y);
            tracing::info!(
                "[tray-menu] shown at ({},{}) size={}x{} scale={scale:.2}",
                f.win_x,
                f.win_y,
                f.canvas.w,
                f.canvas.h
            );
            const HWND_TOPMOST: isize = -1;
            const SWP_NOMOVE: u32 = 0x0002;
            const SWP_NOSIZE: u32 = 0x0001;
            const SWP_SHOWWINDOW: u32 = 0x0040;
            // SAFETY: Shows the layered topmost popup and focuses it cleanly.
            unsafe {
                let _ = SetForegroundWindow(self.hwnd);
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = SetFocus(self.hwnd);
            }
        }

        pub fn hide(&self) {
            hide_menu_safe();
        }
    }

    impl Drop for TrayMenuHost {
        fn drop(&mut self) {
            hide_menu_safe();
            STATE.with(|s| {
                if let Ok(mut st) = s.try_borrow_mut()
                    && st.hwnd == self.hwnd
                {
                    st.hwnd = 0;
                    st.on_action = None;
                }
            });
            if self.hwnd != 0 {
                // SAFETY: Owned HWND destroyed once on drop outside any `STATE` borrow.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn smoke_test_reentrancy_safe_helpers() {
        hide_menu_safe();
        render_current_safe();
    }
}

#[cfg(target_os = "windows")]
pub use imp::TrayMenuHost;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray_state::TrayMirrorCapability;

    #[test]
    fn menu_heights_adapt_dynamically_to_module_and_custom_slots() {
        let mut snap = TrayMenuSnapshot::default();
        let h_minimal = root_content_height(&snap);
        snap.mirror_capability = TrayMirrorCapability::Ready {
            version: "1.0.2".into(),
        };
        let h_with_mirror = root_content_height(&snap);
        assert!(h_with_mirror > h_minimal);

        snap.custom_slots = [
            TrayCustomAction::HighSpeedTransfer,
            TrayCustomAction::AutoStart,
        ];
        let h_with_custom = root_content_height(&snap);
        assert_eq!(h_with_custom, h_with_mirror + ROW_H_PT * 2.0);
        assert!(mirror_content_height(&snap) > 80.0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn reentrancy_safe_helpers_do_not_panic_on_default_state() {
        imp::smoke_test_reentrancy_safe_helpers();
    }
}
