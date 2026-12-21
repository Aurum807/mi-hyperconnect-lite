//! Lightweight native Win32 rounded-corner Light-Mode floating popups
//! for MiShare transfer progress and clipboard sync notifications.
//! Uses Per-Monitor V2 native DPI + grayscale mask text compositing (zero ClearType fringes,
//! zero alpha holes, razor-sharp on 100%-250% scaling), ~0.5 MB RAM, never steals focus.

use crate::daemon::TransferSnapshot;

#[derive(Clone, Debug)]
pub struct ClipboardToastPayload {
    pub direction: String,
    pub preview: String,
    pub kind: String,
    pub meta: String,
    pub thumb_path: Option<String>,
}

#[derive(Clone, Debug)]
pub enum PopupUpdate {
    Transfer(Option<TransferSnapshot>),
    Clipboard(ClipboardToastPayload),
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{ClipboardToastPayload, PopupUpdate};
    use crate::daemon::TransferSnapshot;
    use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
    use std::{
        ffi::OsStr,
        os::windows::ffi::OsStrExt,
        sync::{
            OnceLock,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SPI_GETWORKAREA: u32 = 0x0030;
    const PM_REMOVE: u32 = 0x0001;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_TIMER: u32 = 0x0113;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_OVER: u8 = 0;
    const AC_SRC_ALPHA: u8 = 1;
    const DIB_RGB_COLORS: u32 = 0;
    const TRANSPARENT_BK: i32 = 1;
    const DT_LEFT: u32 = 0x0000;
    const DT_CENTER: u32 = 0x0001;
    const DT_RIGHT: u32 = 0x0002;
    const DT_VCENTER: u32 = 0x0004;
    const DT_WORDBREAK: u32 = 0x0010;
    const DT_SINGLELINE: u32 = 0x0020;
    const DT_CALCRECT: u32 = 0x0400;
    const DT_NOPREFIX: u32 = 0x0800;
    const DT_EDITCONTROL: u32 = 0x2000;
    const DT_END_ELLIPSIS: u32 = 0x8000;
    const FW_NORMAL: i32 = 400;
    const FW_SEMIBOLD: i32 = 600;
    const CLEARTYPE_QUALITY: u32 = 5;
    const DEFAULT_CHARSET: u32 = 1;
    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
    const MDT_EFFECTIVE_DPI: u32 = 0;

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
    #[repr(C)]
    #[derive(Default)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        lprivate: u32,
    }

    #[link(name = "shcore")]
    unsafe extern "system" {
        fn GetDpiForMonitor(
            hmonitor: isize,
            dpi_type: u32,
            dpi_x: *mut u32,
            dpi_y: *mut u32,
        ) -> i32;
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
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            pv: *mut core::ffi::c_void,
            winini: u32,
        ) -> i32;
        fn MonitorFromPoint(pt: Point, flags: u32) -> isize;
        fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn SetTimer(
            hwnd: isize,
            id: usize,
            elapse_ms: u32,
            func: *const core::ffi::c_void,
        ) -> usize;
        fn KillTimer(hwnd: isize, id: usize) -> i32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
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
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strikeout: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_and_family: u32,
            face_name: *const u16,
        ) -> isize;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
        fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut Rect, format: u32)
        -> i32;
        fn GetDpiForSystem() -> u32;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    static TR_HWND_ATOMIC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static CB_HWND_ATOMIC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static TR_DISMISS: AtomicBool = AtomicBool::new(false);
    static CB_DISMISS: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
        if msg == WM_LBUTTONDOWN {
            if hwnd == TR_HWND_ATOMIC.load(Ordering::Acquire) {
                TR_DISMISS.store(true, Ordering::Release);
            } else if hwnd == CB_HWND_ATOMIC.load(Ordering::Acquire) {
                CB_DISMISS.store(true, Ordering::Release);
            }
            return 0;
        }
        if msg == WM_TIMER {
            return 0;
        }
        // SAFETY: Forwards unhandled window messages with the original OS arguments.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    fn work_area_and_scale() -> (Rect, f32) {
        let mut r = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        // SAFETY: `r`, `dx`, and `dy` are valid writable stack locals matching Win32 out-parameter types.
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut r as *mut Rect).cast(), 0);
            let mon = MonitorFromPoint(
                Point {
                    x: (r.left + r.right) / 2,
                    y: (r.top + r.bottom) / 2,
                },
                MONITOR_DEFAULTTOPRIMARY,
            );
            let mut dx = 0u32;
            let mut dy = 0u32;
            let dpi = if mon != 0
                && GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0
                && dx > 0
            {
                dx
            } else {
                GetDpiForSystem()
            };
            let scale = if dpi == 0 {
                1.0
            } else {
                (dpi as f32 / 96.0).clamp(1.0, 3.0)
            };
            (r, scale)
        }
    }

    fn create_dib(screen_dc: isize, w: i32, h: i32) -> Option<(isize, isize, isize, *mut u8)> {
        let w = w.max(1);
        let h = h.max(1);
        // SAFETY: `screen_dc` is valid; `bmi` and `bits` are properly initialized stack storage.
        unsafe {
            let hdc = CreateCompatibleDC(screen_dc);
            if hdc == 0 {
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
            if hbmp == 0 || bits.is_null() {
                let _ = DeleteDC(hdc);
                return None;
            }
            let old_bmp = SelectObject(hdc, hbmp);
            core::ptr::write_bytes(bits, 0, (w as usize) * (h as usize) * 4);
            Some((hdc, hbmp, old_bmp, bits))
        }
    }

    struct Canvas {
        w: i32,
        h: i32,
        hdc: isize,
        hbmp: isize,
        old_bmp: isize,
        bits: *mut u8,
    }

    impl Canvas {
        fn new(screen_dc: isize, w: i32, h: i32) -> Option<Self> {
            let (hdc, hbmp, old_bmp, bits) = create_dib(screen_dc, w, h)?;
            Some(Self {
                w,
                h,
                hdc,
                hbmp,
                old_bmp,
                bits,
            })
        }

        #[inline]
        fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: f32) {
            if x < 0 || y < 0 || x >= self.w || y >= self.h || a <= 0.002 {
                return;
            }
            let a = a.clamp(0.0, 1.0);
            let idx = ((y * self.w + x) * 4) as usize;
            // SAFETY: Bounds check above guarantees `0 <= x < w` and `0 <= y < h` within the w*h*4 DIB.
            unsafe {
                let ptr = self.bits.add(idx);
                let dst_b = *ptr as f32 / 255.0;
                let dst_g = *ptr.add(1) as f32 / 255.0;
                let dst_r = *ptr.add(2) as f32 / 255.0;
                let dst_a = *ptr.add(3) as f32 / 255.0;
                let out_a = a + dst_a * (1.0 - a);
                // Premultiplied BGRA for UpdateLayeredWindow.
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
            let out_x = qx.max(0.0);
            let out_y = qy.max(0.0);
            (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
        }

        /// Soft shadow + crisp Light-Mode rounded card (`#FFFFFF` + `#CBD5E1` border).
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
                    let sd_sh = Self::sd_round_rect(px, py - 3.0, cx, cy, hw, hh, radius);
                    if sd_sh < 11.0 && sd_sh > -1.0 {
                        let sh_a = (1.0 - sd_sh.max(0.0) / 11.0).powi(2) * 0.13;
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

        fn fill_round_rect(
            &mut self,
            left: f32,
            top: f32,
            width: f32,
            height: f32,
            radius: f32,
            color: (u8, u8, u8),
        ) {
            self.fill_round_rect_bordered(left, top, width, height, radius, color, None, 0.0);
        }

        #[allow(clippy::too_many_arguments)]
        fn fill_round_rect_bordered(
            &mut self,
            left: f32,
            top: f32,
            width: f32,
            height: f32,
            radius: f32,
            fill: (u8, u8, u8),
            border: Option<(u8, u8, u8)>,
            border_w: f32,
        ) {
            let cx = left + width * 0.5;
            let cy = top + height * 0.5;
            let hw = width * 0.5;
            let hh = height * 0.5;
            let x0 = (left - 2.0).max(0.0) as i32;
            let x1 = (left + width + 2.0).min(self.w as f32) as i32;
            let y0 = (top - 2.0).max(0.0) as i32;
            let y1 = (top + height + 2.0).min(self.h as f32) as i32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let sd =
                        Self::sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, hw, hh, radius);
                    let cov = (0.75 - sd).clamp(0.0, 1.0);
                    if cov <= 0.0 {
                        continue;
                    }
                    if let Some(bc) = border {
                        if sd >= -border_w - 0.5 {
                            self.blend_px(x, y, bc.0, bc.1, bc.2, cov);
                        }
                        let inner_cov = (0.75 - (sd + border_w)).clamp(0.0, 1.0);
                        if inner_cov > 0.0 {
                            self.blend_px(x, y, fill.0, fill.1, fill.2, inner_cov);
                        }
                    } else {
                        self.blend_px(x, y, fill.0, fill.1, fill.2, cov);
                    }
                }
            }
        }

        /// Draw crisp rounded image thumbnail with subtle border.
        fn draw_rounded_image(
            &mut self,
            path: &str,
            left: f32,
            top: f32,
            size: i32,
            radius: f32,
            border_w: f32,
        ) -> bool {
            let Ok(meta) = std::fs::metadata(path) else {
                return false;
            };
            if meta.len() > 20 * 1024 * 1024 {
                return false;
            }
            let Ok(img) = image::open(path) else {
                return false;
            };
            let s = size.max(16) as u32;
            let resized = img
                .resize_to_fill(s, s, image::imageops::FilterType::CatmullRom)
                .to_rgba8();
            let raw = resized.as_raw();
            let cx = left + s as f32 * 0.5;
            let cy = top + s as f32 * 0.5;
            let hw = s as f32 * 0.5;
            let hh = s as f32 * 0.5;
            let x0 = left.round() as i32;
            let y0 = top.round() as i32;
            for py in 0..s as i32 {
                for px in 0..s as i32 {
                    let sd = Self::sd_round_rect(
                        (x0 + px) as f32 + 0.5,
                        (y0 + py) as f32 + 0.5,
                        cx,
                        cy,
                        hw,
                        hh,
                        radius,
                    );
                    let cov = (0.75 - sd).clamp(0.0, 1.0);
                    if cov <= 0.0 {
                        continue;
                    }
                    let i = ((py as u32 * s + px as u32) * 4) as usize;
                    let r = raw[i];
                    let g = raw[i + 1];
                    let b = raw[i + 2];
                    let a = (raw[i + 3] as f32 / 255.0) * cov;
                    self.blend_px(x0 + px, y0 + py, r, g, b, a);
                    if sd >= -border_w - 0.5 && sd <= 0.5 {
                        self.blend_px(x0 + px, y0 + py, 203, 213, 225, cov * 0.85);
                    }
                }
            }
            true
        }

        /// Render text with pure-Rust `ab_glyph` using MiSans (crisp, uniform stroke width,
        /// zero GDI ClearType blur/fringing). Falls back to GDI if no font file is available.
        #[allow(clippy::too_many_arguments)]
        fn draw_text(
            &mut self,
            text: &str,
            rect: Rect,
            px_size: i32,
            bold: bool,
            color: (u8, u8, u8),
            flags: u32,
        ) {
            if let Some(font) = popup_font() {
                let px = (px_size.max(9)) as f32;
                let max_w = (rect.right - rect.left).max(1) as f32;
                let single_line = (flags & DT_SINGLELINE) != 0;
                let ellipsis = (flags & DT_END_ELLIPSIS) != 0;
                let lines = layout_lines(font, text, px, max_w, single_line, 4, ellipsis);
                let sf = font.as_scaled(PxScale::from(px));
                let ascent = sf.ascent();
                let line_h = (sf.height() + sf.line_gap()).max(px * 1.24);
                let total_h = if lines.len() == 1 {
                    px
                } else {
                    (lines.len() - 1) as f32 * line_h + ascent - sf.descent()
                };
                let start_y = if (flags & DT_VCENTER) != 0 && single_line {
                    let mid = (rect.top + rect.bottom) as f32 * 0.5;
                    mid + (ascent + sf.descent()) * 0.5
                } else if (flags & DT_VCENTER) != 0 {
                    let mid = (rect.top + rect.bottom) as f32 * 0.5;
                    mid - total_h * 0.5 + ascent
                } else {
                    rect.top as f32 + ascent
                };
                let clip = Rect {
                    left: rect.left.max(0),
                    top: rect.top.max(0),
                    right: rect.right.min(self.w),
                    bottom: rect.bottom.min(self.h),
                };
                for (idx, line) in lines.iter().enumerate() {
                    let line_w = measure_text_w(font, line, px);
                    let start_x = if (flags & DT_CENTER) != 0 {
                        (rect.left as f32 + (max_w - line_w) * 0.5).max(rect.left as f32)
                    } else if (flags & DT_RIGHT) != 0 {
                        (rect.right as f32 - line_w).max(rect.left as f32)
                    } else {
                        rect.left as f32
                    };
                    render_line_ab_glyph(
                        self,
                        font,
                        line,
                        start_x,
                        start_y + idx as f32 * line_h,
                        px,
                        bold,
                        color,
                        clip,
                    );
                }
                return;
            }
            self.draw_text_gdi(text, rect, px_size, bold, color, flags);
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_text_gdi(
            &mut self,
            text: &str,
            rect: Rect,
            px_size: i32,
            bold: bool,
            color: (u8, u8, u8),
            flags: u32,
        ) {
            let x0 = (rect.left - 2).clamp(0, self.w);
            let y0 = (rect.top - 2).clamp(0, self.h);
            let x1 = (rect.right + 2).clamp(0, self.w);
            let y1 = (rect.bottom + 2).clamp(0, self.h);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            let sw = (x1 - x0) as usize;
            let sh = (y1 - y0) as usize;
            let mut saved_alpha = vec![0u8; sw * sh];
            // SAFETY: `x0..x1` and `y0..y1` are clamped to `0..self.w` and `0..self.h`.
            unsafe {
                for yy in 0..sh {
                    let sy = y0 + yy as i32;
                    for xx in 0..sw {
                        let sx = x0 + xx as i32;
                        let off = ((sy * self.w + sx) * 4 + 3) as usize;
                        saved_alpha[yy * sw + xx] = *self.bits.add(off);
                    }
                }
            }
            let face = wide("Microsoft YaHei UI");
            let wtext = wide(text);
            let colorref = (color.0 as u32) | ((color.1 as u32) << 8) | ((color.2 as u32) << 16);
            // SAFETY: `self.hdc` and `self.bits` remain live; `face` and `wtext` are NUL-terminated UTF-16.
            unsafe {
                let font = CreateFontW(
                    -px_size.max(8),
                    0,
                    0,
                    0,
                    if bold { FW_SEMIBOLD } else { FW_NORMAL },
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    0,
                    0,
                    CLEARTYPE_QUALITY,
                    0,
                    face.as_ptr(),
                );
                let old_font = SelectObject(self.hdc, font);
                SetBkMode(self.hdc, TRANSPARENT_BK);
                SetTextColor(self.hdc, colorref);
                let mut r = rect;
                DrawTextW(
                    self.hdc,
                    wtext.as_ptr(),
                    (wtext.len().saturating_sub(1)) as i32,
                    &mut r,
                    flags | DT_NOPREFIX,
                );
                SelectObject(self.hdc, old_font);
                DeleteObject(font);
                // Restore original alpha bytes (GDI zeroes alpha on pixels it draws).
                for yy in 0..sh {
                    let sy = y0 + yy as i32;
                    for xx in 0..sw {
                        let orig_a = saved_alpha[yy * sw + xx];
                        if orig_a > 0 {
                            let sx = x0 + xx as i32;
                            let off = ((sy * self.w + sx) * 4 + 3) as usize;
                            *self.bits.add(off) = orig_a;
                        }
                    }
                }
            }
        }

        fn present(&self, hwnd: isize, x: i32, y: i32) {
            // SAFETY: `self.hdc` is live; `GetDC(0)` is balanced with `ReleaseDC(0, screen)` below.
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
            // SAFETY: Restores original bitmap before deleting owned DIB and memory DC once on drop.
            unsafe {
                SelectObject(self.hdc, self.old_bmp);
                DeleteObject(self.hbmp);
                DeleteDC(self.hdc);
            }
        }
    }

    fn popup_font() -> Option<&'static FontArc> {
        static FONT: OnceLock<Option<FontArc>> = OnceLock::new();
        FONT.get_or_init(|| {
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
                if let Ok(bytes) = std::fs::read(&path) {
                    if let Ok(f) = ab_glyph::FontVec::try_from_vec_and_index(bytes, 0) {
                        return Some(FontArc::new(f));
                    }
                }
            }
            None
        })
        .as_ref()
    }

    fn glyph_advance<F: Font>(font: &impl ScaleFont<F>, ch: char, prev: Option<char>) -> f32 {
        let gid = font.glyph_id(ch);
        let mut adv = font.h_advance(gid);
        if let Some(p) = prev {
            adv += font.kern(font.glyph_id(p), gid);
        }
        adv
    }

    fn layout_lines(
        font: &FontArc,
        text: &str,
        px_size: f32,
        max_w: f32,
        single_line: bool,
        max_lines: usize,
        ellipsis: bool,
    ) -> Vec<String> {
        let sf = font.as_scaled(PxScale::from(px_size));
        let mut lines = Vec::new();
        let ellipsis_w = glyph_advance(&sf, '…', None);
        let fit_with_ellipsis = |s: &str| -> String {
            let mut out = String::new();
            let mut w = 0.0f32;
            let mut prev = None;
            for ch in s.chars() {
                let cw = glyph_advance(&sf, ch, prev);
                if w + cw + ellipsis_w > max_w && !out.is_empty() {
                    break;
                }
                w += cw;
                prev = Some(ch);
                out.push(ch);
            }
            out.push('…');
            out
        };

        if single_line {
            let cleaned: String = text
                .chars()
                .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
                .collect();
            let mut w = 0.0f32;
            let mut prev = None;
            let mut overflows = false;
            for ch in cleaned.chars() {
                w += glyph_advance(&sf, ch, prev);
                prev = Some(ch);
                if w > max_w {
                    overflows = true;
                    break;
                }
            }
            lines.push(if overflows && ellipsis {
                fit_with_ellipsis(&cleaned)
            } else {
                cleaned
            });
            return lines;
        }

        for raw_line in text.split('\n') {
            let line_str = raw_line.trim_end_matches('\r');
            if line_str.is_empty() {
                lines.push(String::new());
                if lines.len() >= max_lines {
                    break;
                }
                continue;
            }
            let mut cur = String::new();
            let mut cur_w = 0.0f32;
            let mut prev = None;
            for ch in line_str.chars() {
                let cw = glyph_advance(&sf, ch, prev);
                if !cur.is_empty() && cur_w + cw > max_w {
                    if lines.len() + 1 >= max_lines {
                        lines.push(if ellipsis {
                            fit_with_ellipsis(&cur)
                        } else {
                            cur
                        });
                        return lines;
                    }
                    lines.push(std::mem::take(&mut cur));
                    cur_w = 0.0;
                    prev = None;
                }
                cur_w += glyph_advance(&sf, ch, prev);
                prev = Some(ch);
                cur.push(ch);
            }
            if !cur.is_empty() {
                lines.push(cur);
            }
            if lines.len() >= max_lines {
                break;
            }
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }

    fn measure_text_w(font: &FontArc, text: &str, px_size: f32) -> f32 {
        let sf = font.as_scaled(PxScale::from(px_size));
        let mut w = 0.0f32;
        let mut prev = None;
        for ch in text.chars() {
            w += glyph_advance(&sf, ch, prev);
            prev = Some(ch);
        }
        w
    }

    #[allow(clippy::too_many_arguments)]
    fn render_line_ab_glyph(
        cv: &mut Canvas,
        font: &FontArc,
        line: &str,
        start_x: f32,
        baseline_y: f32,
        px_size: f32,
        bold: bool,
        color: (u8, u8, u8),
        clip: Rect,
    ) {
        let scale = PxScale::from(px_size);
        let sf = font.as_scaled(scale);
        let passes: &[f32] = if bold { &[0.0, 0.42] } else { &[0.0] };
        let pass_gain: &[f32] = if bold { &[1.0, 0.68] } else { &[1.0] };
        for (&dx_off, &gain) in passes.iter().zip(pass_gain.iter()) {
            let mut pen_x = start_x + dx_off;
            let mut prev = None;
            for ch in line.chars() {
                let gid = font.glyph_id(ch);
                if let Some(p) = prev {
                    pen_x += sf.kern(font.glyph_id(p), gid);
                }
                let glyph = gid.with_scale_and_position(scale, ab_glyph::point(pen_x, baseline_y));
                if let Some(outlined) = font.outline_glyph(glyph) {
                    let bounds = outlined.px_bounds();
                    outlined.draw(|gx, gy, cov| {
                        let px = bounds.min.x as i32 + gx as i32;
                        let py = bounds.min.y as i32 + gy as i32;
                        if px >= clip.left && px < clip.right && py >= clip.top && py < clip.bottom
                        {
                            let a = (cov * gain).clamp(0.0, 1.0).powf(0.84);
                            if a > 0.004 {
                                cv.blend_px(px, py, color.0, color.1, color.2, a);
                            }
                        }
                    });
                }
                pen_x += sf.h_advance(gid);
                prev = Some(ch);
            }
        }
    }

    fn measure_wrapped_height(screen_dc: isize, text: &str, max_w: i32, px_size: i32) -> i32 {
        if let Some(font) = popup_font() {
            let px = (px_size.max(9)) as f32;
            let lines = layout_lines(font, text, px, max_w.max(40) as f32, false, 4, true);
            let sf = font.as_scaled(PxScale::from(px));
            let line_h = (sf.height() + sf.line_gap()).max(px * 1.24);
            return ((lines.len().max(1) as f32) * line_h).ceil() as i32;
        }
        let face = wide("Microsoft YaHei UI");
        let wtext = wide(text);
        // SAFETY: `screen_dc` is live; `face` and `wtext` are NUL-terminated UTF-16 buffers.
        unsafe {
            let hdc = CreateCompatibleDC(screen_dc);
            if hdc == 0 {
                return px_size * 2;
            }
            let font = CreateFontW(
                -px_size,
                0,
                0,
                0,
                FW_NORMAL,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face.as_ptr(),
            );
            let old = SelectObject(hdc, font);
            let mut r = Rect {
                left: 0,
                top: 0,
                right: max_w.max(40),
                bottom: 0,
            };
            DrawTextW(
                hdc,
                wtext.as_ptr(),
                (wtext.len().saturating_sub(1)) as i32,
                &mut r,
                DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            DeleteObject(font);
            DeleteDC(hdc);
            (r.bottom - r.top).max(px_size + 4)
        }
    }

    fn create_popup_hwnd(class_name: &[u16]) -> isize {
        // SAFETY: `class_name` and `title` are NUL-terminated UTF-16 registered for popup windows.
        unsafe {
            let inst = GetModuleHandleW(core::ptr::null());
            let title = wide("");
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                -2000,
                -2000,
                10,
                10,
                0,
                0,
                inst,
                core::ptr::null_mut(),
            )
        }
    }

    pub(super) fn split_transfer_direction(direction: &str) -> (&str, String) {
        if let Some(peer) = direction.strip_prefix("发送 → ") {
            ("发送", format!("→ {}", peer.trim()))
        } else if let Some(peer) = direction.strip_prefix("来自 ") {
            ("接收", format!("← {}", peer.trim()))
        } else if let Some(peer) = direction.strip_prefix("接收 ← ") {
            ("接收", format!("← {}", peer.trim()))
        } else if direction.starts_with("发送") {
            let rest = direction.trim_start_matches("发送").trim();
            ("发送", rest.to_string())
        } else if direction.starts_with("接收") {
            let rest = direction.trim_start_matches("接收").trim();
            ("接收", rest.to_string())
        } else {
            ("互传", direction.trim().to_string())
        }
    }

    fn text_width_est(text: &str, px_size: f32) -> f32 {
        if let Some(font) = popup_font() {
            measure_text_w(font, text, px_size)
        } else {
            text.chars()
                .map(|c| {
                    if c.is_ascii() {
                        px_size * 0.56
                    } else {
                        px_size * 1.02
                    }
                })
                .sum()
        }
    }

    fn render_transfer(hwnd: isize, tr: &TransferSnapshot, bottom_offset: i32) {
        let (wa, s) = work_area_and_scale();
        let pad = (12.0 * s).round() as i32;
        let max_card_w = ((wa.right - wa.left) as f32 - 48.0 * s).clamp(380.0 * s, 560.0 * s);
        let (badge_label, peer_label) = split_transfer_direction(&tr.direction);
        let badge_px = 13.5 * s;
        let peer_px = 15.5 * s;
        let badge_w = (text_width_est(badge_label, badge_px) + 20.0 * s).max(50.0 * s);
        let peer_w = text_width_est(&peer_label, peer_px);
        // Reserve full room for pill + full bold device model name + close button so nothing clips.
        let card_w = (16.0 * s + badge_w + 10.0 * s + peer_w + 56.0 * s)
            .clamp(396.0 * s, max_card_w)
            .round();
        let card_h = (116.0 * s).round();
        let w = card_w as i32 + pad * 2;
        let h = card_h as i32 + pad * 2;
        let radius = 12.0 * s;

        // SAFETY: `GetDC(0)` acquires the desktop DC, balanced with `ReleaseDC(0, screen)` below.
        let screen = unsafe { GetDC(0) };
        let Some(mut cv) = Canvas::new(screen, w, h) else {
            // SAFETY: Releases the desktop DC acquired above.
            unsafe {
                let _ = ReleaseDC(0, screen);
            }
            return;
        };
        // SAFETY: Releases the desktop DC acquired above.
        unsafe {
            let _ = ReleaseDC(0, screen);
        }

        let l = pad as f32;
        let t = pad as f32;
        cv.draw_card(l, t, card_w, card_h, radius, (1.0 * s).max(1.0));

        let accent = if tr.failed {
            (220, 38, 38)
        } else if tr.done {
            (22, 163, 74)
        } else {
            (24, 119, 242)
        };
        let badge_bg = if tr.failed {
            (254, 242, 242)
        } else if tr.done {
            (230, 247, 237)
        } else {
            (239, 246, 255)
        };

        // Short direction pill ("发送" / "接收") — always sized to fit text cleanly.
        cv.fill_round_rect(
            l + 16.0 * s,
            t + 14.0 * s,
            badge_w,
            25.0 * s,
            12.5 * s,
            badge_bg,
        );
        cv.draw_text(
            badge_label,
            Rect {
                left: (l + 16.0 * s) as i32,
                top: (t + 14.0 * s) as i32,
                right: (l + 16.0 * s + badge_w) as i32,
                bottom: (t + 39.0 * s) as i32,
            },
            badge_px.round() as i32,
            true,
            accent,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        // Full peer device name right of pill across the entire header row.
        let peer_left = (l + 16.0 * s + badge_w + 10.0 * s) as i32;
        cv.draw_text(
            &peer_label,
            Rect {
                left: peer_left,
                top: (t + 14.0 * s) as i32,
                right: (l + card_w - 40.0 * s) as i32,
                bottom: (t + 39.0 * s) as i32,
            },
            peer_px.round() as i32,
            true,
            (15, 23, 42),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Close hint ×
        cv.draw_text(
            "×",
            Rect {
                left: (l + card_w - 36.0 * s) as i32,
                top: (t + 12.0 * s) as i32,
                right: (l + card_w - 12.0 * s) as i32,
                bottom: (t + 40.0 * s) as i32,
            },
            (20.0 * s).round() as i32,
            false,
            (148, 163, 184),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let ratio = (tr.transferred as f32 / tr.total.max(1) as f32).clamp(0.0, 1.0);
        let right_label = if tr.failed {
            tr.status.clone()
        } else if tr.done {
            format!("{} · 100%", tr.status)
        } else {
            format!("{} · {}%", tr.status, (ratio * 100.0).round() as i32)
        };
        let right_px = 14.0 * s;
        let right_w = text_width_est(&right_label, right_px)
            .min(card_w * 0.56)
            .max(54.0 * s);

        // Filename (left) + status/pct (right)
        cv.draw_text(
            &tr.filename,
            Rect {
                left: (l + 16.0 * s) as i32,
                top: (t + 48.0 * s) as i32,
                right: (l + card_w - 22.0 * s - right_w) as i32,
                bottom: (t + 74.0 * s) as i32,
            },
            (15.5 * s).round() as i32,
            true,
            if tr.failed {
                (185, 28, 28)
            } else {
                (30, 41, 59)
            },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        cv.draw_text(
            &right_label,
            Rect {
                left: (l + card_w - 16.0 * s - right_w) as i32,
                top: (t + 48.0 * s) as i32,
                right: (l + card_w - 16.0 * s) as i32,
                bottom: (t + 74.0 * s) as i32,
            },
            right_px.round() as i32,
            true,
            accent,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Smooth rounded progress bar
        let bar_l = l + 16.0 * s;
        let bar_t = t + 86.0 * s;
        let bar_w = card_w - 32.0 * s;
        let bar_h = 8.0 * s;
        cv.fill_round_rect(bar_l, bar_t, bar_w, bar_h, bar_h * 0.5, (226, 232, 240));
        if ratio > 0.01 {
            cv.fill_round_rect(
                bar_l,
                bar_t,
                (bar_w * ratio).max(bar_h),
                bar_h,
                bar_h * 0.5,
                accent,
            );
        }

        let margin = (14.0 * s).round() as i32;
        let x = (wa.right - w - margin + pad).max(wa.left + 8);
        let y = (wa.bottom - h - margin + pad - bottom_offset).max(wa.top + 8);
        cv.present(hwnd, x, y);
        // SAFETY: `hwnd` is a valid popup HWND created on this thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    fn render_clipboard(hwnd: isize, payload: &ClipboardToastPayload, bottom_offset: i32) {
        let (wa, s) = work_area_and_scale();
        let pad = (12.0 * s).round() as i32;
        let max_card_w = ((wa.right - wa.left) as f32 - 48.0 * s).clamp(396.0 * s, 580.0 * s);
        let radius = 12.0 * s;

        let is_image = payload.kind == "image";
        let is_outgoing = payload.direction.starts_with("电脑");
        let kind_label = match payload.kind.as_str() {
            "image" => "图片",
            "file" => "文件",
            _ => "文本",
        };
        let title_text = format!("剪贴板 · {}", payload.direction);
        let title_px = 15.5 * s;
        let pill_px = 13.0 * s;
        let pill_w = (text_width_est(kind_label, pill_px) + 18.0 * s).max(48.0 * s);
        let title_w = text_width_est(&title_text, title_px);
        // Dynamically widen card so full bold phone/tablet model names never truncate or overflow!
        let card_w = (48.0 * s + title_w + 14.0 * s + pill_w + 52.0 * s)
            .clamp(404.0 * s, max_card_w)
            .round();
        let accent = if is_outgoing {
            (24, 119, 242)
        } else {
            (22, 163, 74)
        };
        let badge_bg = if is_outgoing {
            (239, 246, 255)
        } else {
            (230, 247, 237)
        };
        let preview_text = if payload.preview.trim().is_empty() {
            "(空白内容)"
        } else {
            payload.preview.trim()
        };

        // SAFETY: `GetDC(0)` acquires the desktop DC, balanced with `ReleaseDC(0, screen)` below.
        let screen = unsafe { GetDC(0) };
        let body_font_px = (16.0 * s).round() as i32;
        let box_inner_w = (card_w - 52.0 * s).round() as i32;
        let max_text_h = (body_font_px as f32 * 4.4).round() as i32;
        let text_h = if is_image {
            (58.0 * s).round() as i32
        } else {
            measure_wrapped_height(screen, preview_text, box_inner_w, body_font_px)
                .clamp((26.0 * s).round() as i32, max_text_h)
        };

        let box_h = (text_h as f32 + 22.0 * s).round();
        let card_h = (49.0 * s + box_h + 29.0 * s).round();
        let w = card_w as i32 + pad * 2;
        let h = card_h as i32 + pad * 2;

        let Some(mut cv) = Canvas::new(screen, w, h) else {
            // SAFETY: Releases the desktop DC acquired above in `render_clipboard`.
            unsafe {
                let _ = ReleaseDC(0, screen);
            }
            return;
        };
        // SAFETY: Releases the desktop DC acquired above in `render_clipboard`.
        unsafe {
            let _ = ReleaseDC(0, screen);
        }

        let l = pad as f32;
        let t = pad as f32;
        cv.draw_card(l, t, card_w, card_h, radius, (1.0 * s).max(1.0));

        // Header icon circle
        cv.fill_round_rect(
            l + 15.0 * s,
            t + 12.0 * s,
            26.0 * s,
            26.0 * s,
            13.0 * s,
            badge_bg,
        );
        cv.draw_text(
            if is_outgoing { "↑" } else { "↓" },
            Rect {
                left: (l + 15.0 * s) as i32,
                top: (t + 12.0 * s) as i32,
                right: (l + 41.0 * s) as i32,
                bottom: (t + 38.0 * s) as i32,
            },
            (15.5 * s).round() as i32,
            true,
            accent,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        // Title
        cv.draw_text(
            &title_text,
            Rect {
                left: (l + 48.0 * s) as i32,
                top: (t + 12.0 * s) as i32,
                right: (l + card_w - pill_w - 48.0 * s) as i32,
                bottom: (t + 38.0 * s) as i32,
            },
            title_px.round() as i32,
            true,
            (15, 23, 42),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Type pill (文本/图片/文件)
        let pill_l = l + card_w - 40.0 * s - pill_w;
        cv.fill_round_rect(pill_l, t + 13.0 * s, pill_w, 24.0 * s, 12.0 * s, badge_bg);
        cv.draw_text(
            kind_label,
            Rect {
                left: pill_l as i32,
                top: (t + 13.0 * s) as i32,
                right: (pill_l + pill_w) as i32,
                bottom: (t + 37.0 * s) as i32,
            },
            pill_px.round() as i32,
            true,
            accent,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        // Close ×
        cv.draw_text(
            "×",
            Rect {
                left: (l + card_w - 36.0 * s) as i32,
                top: (t + 11.0 * s) as i32,
                right: (l + card_w - 12.0 * s) as i32,
                bottom: (t + 39.0 * s) as i32,
            },
            (19.5 * s).round() as i32,
            false,
            (148, 163, 184),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        // Inner Light-Mode content preview box
        let box_l = l + 15.0 * s;
        let box_t = t + 47.0 * s;
        let box_w = card_w - 30.0 * s;
        cv.fill_round_rect_bordered(
            box_l,
            box_t,
            box_w,
            box_h,
            8.0 * s,
            (248, 250, 252),
            Some((226, 232, 240)),
            (1.0 * s).max(1.0),
        );

        if is_image {
            let thumb_sz = (58.0 * s).round() as i32;
            let has_thumb = payload.thumb_path.as_deref().is_some_and(|p| {
                cv.draw_rounded_image(
                    p,
                    box_l + 11.0 * s,
                    box_t + 11.0 * s,
                    thumb_sz,
                    8.0 * s,
                    (1.0 * s).max(1.0),
                )
            });
            let text_left = if has_thumb {
                (box_l + 11.0 * s + thumb_sz as f32 + 12.0 * s) as i32
            } else {
                (box_l + 12.0 * s) as i32
            };
            cv.draw_text(
                preview_text,
                Rect {
                    left: text_left,
                    top: (box_t + 14.0 * s) as i32,
                    right: (box_l + box_w - 12.0 * s) as i32,
                    bottom: (box_t + 40.0 * s) as i32,
                },
                (16.0 * s).round() as i32,
                true,
                (15, 23, 42),
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let sub = if payload.meta.is_empty() {
                "已同步图片内容"
            } else {
                &payload.meta
            };
            cv.draw_text(
                sub,
                Rect {
                    left: text_left,
                    top: (box_t + 42.0 * s) as i32,
                    right: (box_l + box_w - 12.0 * s) as i32,
                    bottom: (box_t + 66.0 * s) as i32,
                },
                (13.5 * s).round() as i32,
                false,
                (100, 116, 139),
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            cv.draw_text(
                preview_text,
                Rect {
                    left: (box_l + 11.0 * s) as i32,
                    top: (box_t + 9.0 * s) as i32,
                    right: (box_l + box_w - 11.0 * s) as i32,
                    bottom: (box_t + box_h - 8.0 * s) as i32,
                },
                body_font_px,
                false,
                (30, 41, 59),
                DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
            );
        }

        // Subtle footer meta row
        let foot = if payload.meta.is_empty() || is_image {
            "点击此提示可立即关闭".to_string()
        } else {
            format!("{} · 点击可立即关闭", payload.meta)
        };
        cv.draw_text(
            &foot,
            Rect {
                left: (l + 16.0 * s) as i32,
                top: (box_t + box_h + 3.0 * s) as i32,
                right: (l + card_w - 16.0 * s) as i32,
                bottom: (t + card_h - 4.0 * s) as i32,
            },
            (13.0 * s).round() as i32,
            false,
            (148, 163, 184),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        let margin = (14.0 * s).round() as i32;
        let x = (wa.right - w - margin + pad).max(wa.left + 8);
        let y = (wa.bottom - h - margin + pad - bottom_offset).max(wa.top + 8);
        cv.present(hwnd, x, y);
        // SAFETY: `hwnd` is a valid popup HWND created on this thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub fn spawn_popup_thread() -> mpsc::Sender<PopupUpdate> {
        let (tx, rx) = mpsc::channel::<PopupUpdate>();
        let _ = std::thread::Builder::new()
            .name("mi-native-popup".into())
            .spawn(move || {
                let class_name = wide("MiHyperConnectPopupWnd");
                // SAFETY: `class_name` is NUL-terminated UTF-16 and lives for the thread lifetime.
                unsafe {
                    let inst = GetModuleHandleW(core::ptr::null());
                    let wc = WndClassW {
                        style: 0,
                        wnd_proc,
                        cls_extra: 0,
                        wnd_extra: 0,
                        instance: inst,
                        icon: 0,
                        cursor: 0,
                        background: 0,
                        menu_name: core::ptr::null(),
                        class_name: class_name.as_ptr(),
                    };
                    let _ = RegisterClassW(&wc);
                }
                let tr_hwnd = create_popup_hwnd(&class_name);
                let cb_hwnd = create_popup_hwnd(&class_name);
                TR_HWND_ATOMIC.store(tr_hwnd, Ordering::Release);
                CB_HWND_ATOMIC.store(cb_hwnd, Ordering::Release);
                // SAFETY: `tr_hwnd` is owned by this thread; null timer callback posts `WM_TIMER`.
                unsafe {
                    let _ = SetTimer(tr_hwnd, 1, 100, core::ptr::null());
                }

                let mut active_transfer: Option<TransferSnapshot> = None;
                let mut tr_hide_at: Option<Instant> = None;
                let mut cb_visible = false;
                let mut cb_hide_at: Option<Instant> = None;

                let mut msg = Msg::default();
                loop {
                    // SAFETY: `msg` is valid writable stack storage pumped on the owning window thread.
                    unsafe {
                        while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    if TR_DISMISS.swap(false, Ordering::AcqRel) {
                        active_transfer = None;
                        tr_hide_at = None;
                        // SAFETY: `tr_hwnd` is owned by this thread.
                        unsafe {
                            let _ = ShowWindow(tr_hwnd, SW_HIDE);
                        }
                    }
                    if CB_DISMISS.swap(false, Ordering::AcqRel) {
                        cb_visible = false;
                        cb_hide_at = None;
                        // SAFETY: `cb_hwnd` is owned by this thread.
                        unsafe {
                            let _ = ShowWindow(cb_hwnd, SW_HIDE);
                        }
                    }
                    let timeout = if tr_hide_at.is_some() || cb_hide_at.is_some() {
                        Duration::from_millis(60)
                    } else {
                        Duration::from_millis(120)
                    };
                    match rx.recv_timeout(timeout) {
                        Ok(PopupUpdate::Transfer(snap)) => {
                            if let Some(tr) = snap {
                                if tr.done {
                                    tr_hide_at = Some(
                                        Instant::now()
                                            + if tr.failed {
                                                Duration::from_millis(4500)
                                            } else {
                                                Duration::from_millis(2500)
                                            },
                                    );
                                } else {
                                    tr_hide_at = None;
                                }
                                render_transfer(tr_hwnd, &tr, 0);
                                active_transfer = Some(tr);
                            } else {
                                active_transfer = None;
                                tr_hide_at = None;
                                // SAFETY: `tr_hwnd` is owned by this thread.
                                unsafe {
                                    let _ = ShowWindow(tr_hwnd, SW_HIDE);
                                }
                            }
                        }
                        Ok(PopupUpdate::Clipboard(payload)) => {
                            let (_, s) = work_area_and_scale();
                            let offset = if active_transfer.is_some() {
                                (128.0 * s).round() as i32
                            } else {
                                0
                            };
                            render_clipboard(cb_hwnd, &payload, offset);
                            cb_visible = true;
                            cb_hide_at = Some(Instant::now() + Duration::from_millis(3600));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    let now = Instant::now();
                    if tr_hide_at.is_some_and(|t| now >= t) {
                        active_transfer = None;
                        tr_hide_at = None;
                        // SAFETY: `tr_hwnd` is owned by this thread.
                        unsafe {
                            let _ = ShowWindow(tr_hwnd, SW_HIDE);
                        }
                    }
                    if cb_visible && cb_hide_at.is_some_and(|t| now >= t) {
                        cb_visible = false;
                        cb_hide_at = None;
                        // SAFETY: `cb_hwnd` is owned by this thread.
                        unsafe {
                            let _ = ShowWindow(cb_hwnd, SW_HIDE);
                        }
                    }
                }
                // SAFETY: Cleans up timer and both popup windows owned by this thread before exit.
                unsafe {
                    let _ = KillTimer(tr_hwnd, 1);
                    let _ = DestroyWindow(tr_hwnd);
                    let _ = DestroyWindow(cb_hwnd);
                }
            });
        tx
    }
}

#[cfg(target_os = "windows")]
pub use imp::spawn_popup_thread;

#[cfg(not(target_os = "windows"))]
pub fn spawn_popup_thread() -> std::sync::mpsc::Sender<PopupUpdate> {
    let (tx, rx) = std::sync::mpsc::channel::<PopupUpdate>();
    let _ = std::thread::Builder::new()
        .name("mi-popup-stub".into())
        .spawn(move || {
            while let Ok(ev) = rx.recv() {
                tracing::debug!("popup event: {ev:?}");
            }
        });
    tx
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    #[test]
    fn split_transfer_direction_separates_badge_and_peer() {
        let (b, p) = super::imp::split_transfer_direction("发送 → 今川金的Xiaomi 17 Pro");
        assert_eq!(b, "发送");
        assert_eq!(p, "→ 今川金的Xiaomi 17 Pro");

        let (b, p) = super::imp::split_transfer_direction("来自 Xiaomi Pad 7");
        assert_eq!(b, "接收");
        assert_eq!(p, "← Xiaomi Pad 7");

        let (b, p) = super::imp::split_transfer_direction("发送");
        assert_eq!(b, "发送");
        assert_eq!(p, "");
    }
}
