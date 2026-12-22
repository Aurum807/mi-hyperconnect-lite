//! Native Win32 window drag & Windows 11 DWM rounded corners (zero new crates).
//! Bypasses winit 0.30's async PostMessageW(&stack_points) dragging issue.

#[cfg(target_os = "windows")]
mod imp {
    use eframe::Frame;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct Point {
        x: i32,
        y: i32,
    }

    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const HTCAPTION: usize = 2;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;

    unsafe extern "system" {
        fn ReleaseCapture() -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const core::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> isize;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn AttachConsole(pid: u32) -> i32;
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
        fn SetProcessDPIAware() -> i32;
        fn GetSystemMetrics(n_index: i32) -> i32;
    }

    pub fn clamp_pos_to_virtual_screen(pos: [f32; 2], win_w: f32, win_h: f32) -> Option<[f32; 2]> {
        const SM_XVIRTUALSCREEN: i32 = 76;
        const SM_YVIRTUALSCREEN: i32 = 77;
        const SM_CXVIRTUALSCREEN: i32 = 78;
        const SM_CYVIRTUALSCREEN: i32 = 79;
        // SAFETY: `GetSystemMetrics` takes plain integer metric indices and has no preconditions.
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN) as f32,
                GetSystemMetrics(SM_YVIRTUALSCREEN) as f32,
                GetSystemMetrics(SM_CXVIRTUALSCREEN) as f32,
                GetSystemMetrics(SM_CYVIRTUALSCREEN) as f32,
            )
        };
        if vw < 200.0 || vh < 200.0 {
            return Some(pos);
        }
        let [x, y] = pos;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let margin = 40.0;
        let max_x = (vx + vw - win_w.min(vw * 0.5).max(margin)).max(vx);
        let max_y = (vy + vh - win_h.min(vh * 0.5).max(margin)).max(vy);
        if x < vx - win_w + margin || x > vx + vw - margin || y < vy - 10.0 || y > vy + vh - margin
        {
            return None;
        }
        Some([x.clamp(vx, max_x), y.clamp(vy, max_y)])
    }

    /// Enable Per-Monitor V2 DPI awareness so Win32 tray popups and layered bitmaps
    /// render at native physical pixels instead of being DWM-stretched and blurry.
    pub fn enable_dpi_awareness() {
        const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
        // SAFETY: Win32 DPI awareness APIs take constant sentinel values and are safe at startup.
        unsafe {
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
                let _ = SetProcessDPIAware();
            }
        }
    }

    pub fn attach_parent_console() {
        // SAFETY: `ATTACH_PARENT_PROCESS` (`u32::MAX`) is a documented Win32 constant.
        unsafe {
            let _ = AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
        }
    }

    pub fn focus_existing_window_by_title(title: &str) -> bool {
        let wide: Vec<u16> = OsStr::new(title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated UTF-16; returned HWND is checked non-zero before use.
        unsafe {
            let hwnd = FindWindowW(core::ptr::null(), wide.as_ptr());
            if hwnd == 0 {
                return false;
            }
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
            true
        }
    }

    fn extract_hwnd(frame: &Frame) -> Option<isize> {
        let handle = frame.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }

    pub fn apply_rounded_corners(frame: &Frame) {
        if let Some(hwnd) = extract_hwnd(frame) {
            let pref: u32 = DWMWCP_ROUND;
            // COLORREF is 0x00BBGGRR for #CBD5E1 (203, 213, 225)
            let border: u32 = 0x00E1D5CB;
            // SAFETY: `hwnd` comes from live `eframe::Frame`; attribute pointers match `size_of::<u32>()`.
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&pref as *const u32).cast(),
                    core::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    (&border as *const u32).cast(),
                    core::mem::size_of::<u32>() as u32,
                );
            }
        }
    }

    pub fn begin_drag(frame: &Frame) {
        if let Some(hwnd) = extract_hwnd(frame) {
            let mut pt = Point { x: 0, y: 0 };
            // SAFETY: `pt` is valid writable memory and `hwnd` belongs to the active `eframe::Frame`.
            unsafe {
                let _ = GetCursorPos(&mut pt);
                let _ = ReleaseCapture();
                let lparam = ((pt.y as isize) << 16) | ((pt.x as isize) & 0xFFFF);
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, lparam);
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{
    apply_rounded_corners, attach_parent_console, begin_drag, clamp_pos_to_virtual_screen,
    enable_dpi_awareness, focus_existing_window_by_title,
};

#[cfg(not(target_os = "windows"))]
pub fn clamp_pos_to_virtual_screen(pos: [f32; 2], _win_w: f32, _win_h: f32) -> Option<[f32; 2]> {
    (pos[0].is_finite() && pos[1].is_finite()).then_some(pos)
}

#[cfg(not(target_os = "windows"))]
pub fn enable_dpi_awareness() {}

#[cfg(not(target_os = "windows"))]
pub fn apply_rounded_corners(_frame: &eframe::Frame) {}

#[cfg(not(target_os = "windows"))]
pub fn attach_parent_console() {}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub fn begin_drag(_frame: &eframe::Frame) {}

#[cfg(not(target_os = "windows"))]
pub fn focus_existing_window_by_title(_title: &str) -> bool {
    false
}
