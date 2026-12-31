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

    /// Win32 `RECT` layout (physical pixels) for `SPI_GETWORKAREA`.
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    /// Win32 `MONITORINFO` layout (physical pixels) for `GetMonitorInfoW`.
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const HTCAPTION: usize = 2;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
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
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut core::ffi::c_void,
            f_win_ini: u32,
        ) -> i32;
        fn GetDpiForSystem() -> u32;
        fn MonitorFromPoint(pt: Point, flags: u32) -> isize;
        fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        fn GetMonitorInfoW(hmonitor: isize, lpmi: *mut MonitorInfo) -> i32;
        fn EnumDisplayMonitors(
            hdc: isize,
            lprc_clip: *const Rect,
            lpfn_enum: unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
            dw_data: isize,
        ) -> i32;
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

    /// System DPI scale factor (1.0 at 96 DPI); matches the logical-point
    /// coordinate space used by winit `with_position([x, y])` at window creation.
    pub fn system_dpi_scale() -> f32 {
        // SAFETY: `GetDpiForSystem` takes no arguments and has no preconditions.
        let dpi = unsafe { GetDpiForSystem() };
        (dpi as f32 / 96.0).max(1.0)
    }

    /// DPI scale factor (1.0 at 96 DPI) of the monitor nearest to the
    /// physical-pixel point `pt`, via `MonitorFromPoint` +
    /// `GetDpiForMonitor(MDT_EFFECTIVE_DPI)`. Falls back to
    /// [`system_dpi_scale`] if either call fails, so mixed-scaling
    /// multi-monitor setups use the target display's scaling instead of
    /// the system DPI.
    fn dpi_scale_for_point(pt: Point) -> f32 {
        const MONITOR_DEFAULTTONEAREST: u32 = 2;
        const MDT_EFFECTIVE_DPI: u32 = 0;
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        // SAFETY: `pt` is a plain value; `dpi_x`/`dpi_y` are valid writable
        // stack locals matching `GetDpiForMonitor`'s out-parameter types,
        // and the monitor handle is checked non-zero before use.
        let ok = unsafe {
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            monitor != 0
                && GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
        };
        if ok && dpi_x > 0 {
            (dpi_x as f32 / 96.0).max(1.0)
        } else {
            system_dpi_scale()
        }
    }

    /// Primary monitor work area (excluding taskbar) in egui logical points.
    pub fn primary_work_area_logical_size() -> Option<[f32; 2]> {
        const SPI_GETWORKAREA: u32 = 0x0030;
        let mut rect = Rect::default();
        // SAFETY: `rect` is valid writable memory; `SPI_GETWORKAREA` fills it
        // with the primary work-area `RECT` in physical pixels.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                (&mut rect as *mut Rect).cast::<core::ffi::c_void>(),
                0,
            )
        };
        let w = (rect.right - rect.left) as f32;
        let h = (rect.bottom - rect.top) as f32;
        if ok == 0 || w < 200.0 || h < 200.0 {
            return None;
        }
        let scale = dpi_scale_for_point(Point {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        });
        Some([w / scale, h / scale])
    }

    /// Work area (excluding taskbar) of the monitor currently hosting `frame`,
    /// in egui logical points. Falls back to [`primary_work_area_logical_size`]
    /// if the window handle or monitor query is unavailable.
    pub fn window_work_area_logical_size(frame: &Frame) -> Option<[f32; 2]> {
        const MONITOR_DEFAULTTONEAREST: u32 = 2;
        const MDT_EFFECTIVE_DPI: u32 = 0;
        let Some(hwnd) = extract_hwnd(frame) else {
            return primary_work_area_logical_size();
        };
        let mut info = MonitorInfo {
            cb_size: core::mem::size_of::<MonitorInfo>() as u32,
            ..Default::default()
        };
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        // SAFETY: `hwnd` comes from live `eframe::Frame`; `info` has `cb_size`
        // initialized to `size_of::<MonitorInfo>()` and `dpi_x`/`dpi_y` are
        // valid writable stack locals.
        let (ok, dpi_ok) = unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if monitor == 0 {
                (false, false)
            } else {
                let got_info = GetMonitorInfoW(monitor, &mut info as *mut MonitorInfo) != 0;
                let got_dpi =
                    GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0;
                (got_info, got_dpi)
            }
        };
        if !ok {
            return primary_work_area_logical_size();
        }
        let w = (info.rc_work.right - info.rc_work.left) as f32;
        let h = (info.rc_work.bottom - info.rc_work.top) as f32;
        if w < 200.0 || h < 200.0 {
            return primary_work_area_logical_size();
        }
        let scale = if dpi_ok && dpi_x > 0 {
            (dpi_x as f32 / 96.0).max(1.0)
        } else {
            system_dpi_scale()
        };
        Some([w / scale, h / scale])
    }

    pub fn clamp_pos_to_virtual_screen(pos: [f32; 2], win_w: f32, win_h: f32) -> Option<[f32; 2]> {
        let [x, y] = pos;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        // Enumerate every monitor's physical work area and convert it using the
        // system DPI scale that winit uses when interpreting `with_position([x, y])`
        // at window creation time (P2-H2). This avoids dividing a mixed-DPI
        // `SM_*VIRTUALSCREEN` bounding box by a single monitor's scale.
        unsafe extern "system" fn enum_proc(
            hmon: isize,
            _hdc: isize,
            _rc: *mut Rect,
            lparam: isize,
        ) -> i32 {
            let mut mi = MonitorInfo {
                cb_size: core::mem::size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            // SAFETY: `mi` has its exact `cb_size` and `hmon` is a valid monitor handle from Windows.
            if unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0 {
                // SAFETY: `lparam` points to the caller's stack-allocated `Vec<Rect>` for the
                // duration of the synchronous `EnumDisplayMonitors` call.
                let out = unsafe { &mut *(lparam as *mut Vec<Rect>) };
                out.push(mi.rc_work);
            }
            1
        }
        let mut work_rects: Vec<Rect> = Vec::with_capacity(4);
        // SAFETY: `enum_proc` only pushes into `work_rects` while `EnumDisplayMonitors` runs synchronously.
        let _ = unsafe {
            EnumDisplayMonitors(
                0,
                core::ptr::null(),
                enum_proc,
                (&mut work_rects as *mut Vec<Rect>) as isize,
            )
        };
        if work_rects.is_empty() {
            return Some(pos);
        }
        let sys_scale = system_dpi_scale();
        let margin = 40.0_f32;
        // Find a monitor whose logical work area contains (or nearly contains) the saved
        // top-left corner, preferring exact containment and clamping to that monitor's work area.
        let mut best: Option<(f32, [f32; 2])> = None;
        for rc in work_rects {
            let vx = rc.left as f32 / sys_scale;
            let vy = rc.top as f32 / sys_scale;
            let vw = (rc.right - rc.left) as f32 / sys_scale;
            let vh = (rc.bottom - rc.top) as f32 / sys_scale;
            if vw < 200.0 || vh < 200.0 {
                continue;
            }
            let max_x = (vx + vw - win_w.min(vw * 0.5).max(margin)).max(vx);
            let max_y = (vy + vh - win_h.min(vh * 0.5).max(margin)).max(vy);
            if x >= vx - win_w + margin
                && x <= vx + vw - margin
                && y >= vy - 10.0
                && y <= vy + vh - margin
            {
                let cx = x.clamp(vx, max_x);
                let cy = y.clamp(vy, max_y);
                let dist = (cx - x).hypot(cy - y);
                if best.is_none_or(|(best_d, _)| dist < best_d) {
                    best = Some((dist, [cx, cy]));
                }
            }
        }
        best.map(|(_, p)| p)
    }

    /// Enable Per-Monitor V2 DPI awareness (falling back to Per-Monitor V1 on
    /// Windows 10 1607 before system-DPI fallback, B-02) so Win32 tray popups and
    /// layered bitmaps render at native physical pixels instead of being stretched.
    pub fn enable_dpi_awareness() {
        const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
        const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE: isize = -3;
        // SAFETY: Win32 DPI awareness APIs take constant sentinel values and are safe at startup.
        unsafe {
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0
                && SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) == 0
            {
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

    pub fn focus_existing_mirror_window(plugin_pid: Option<u32>) -> bool {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
            fn CloseHandle(handle: isize) -> i32;
            fn QueryFullProcessImageNameW(
                hproc: isize,
                flags: u32,
                name: *mut u16,
                size: *mut u32,
            ) -> i32;
        }
        unsafe extern "system" {
            fn EnumWindows(
                cb: unsafe extern "system" fn(isize, isize) -> i32,
                lparam: isize,
            ) -> i32;
            fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
            fn IsWindowVisible(hwnd: isize) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

        struct SearchCtx {
            plugin_pid: Option<u32>,
            found_hwnd: isize,
        }
        unsafe extern "system" fn enum_cb(hwnd: isize, lparam: isize) -> i32 {
            // SAFETY: `lparam` points to caller's stack `SearchCtx` during synchronous `EnumWindows`.
            let ctx = unsafe { &mut *(lparam as *mut SearchCtx) };
            // SAFETY: Win32 query on enumerated HWND.
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            let mut pid = 0u32;
            // SAFETY: `pid` is valid writable stack local.
            unsafe {
                let _ = GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid == 0 {
                return 1;
            }
            if let Some(target_pid) = ctx.plugin_pid
                && pid == target_pid
            {
                ctx.found_hwnd = hwnd;
                return 0;
            }
            // SAFETY: Queries executable image name read-only for matching `MiScreenShare.exe`.
            let hproc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if hproc != 0 {
                let mut buf = [0u16; 512];
                let mut len = buf.len() as u32;
                // SAFETY: `hproc` is a valid process handle and `buf`/`len` match its writable capacity.
                let ok =
                    unsafe { QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len) };
                // SAFETY: `hproc` was opened above and is closed exactly once here.
                unsafe {
                    let _ = CloseHandle(hproc);
                }
                if ok != 0 {
                    let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
                    if path.ends_with(r"\miscreenshare.exe") {
                        ctx.found_hwnd = hwnd;
                        return 0;
                    }
                }
            }
            1
        }
        let mut ctx = SearchCtx {
            plugin_pid: plugin_pid.filter(|&p| p != 0),
            found_hwnd: 0,
        };
        // SAFETY: Synchronous enumeration with valid stack pointer.
        unsafe {
            let _ = EnumWindows(enum_cb, (&mut ctx as *mut SearchCtx) as isize);
            if ctx.found_hwnd != 0 {
                if IsIconic(ctx.found_hwnd) != 0 {
                    let _ = ShowWindow(ctx.found_hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(ctx.found_hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(ctx.found_hwnd);
                return true;
            }
        }
        false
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
            let pref: u32 = DWMWCP_DONOTROUND;
            let border: u32 = DWMWA_COLOR_NONE;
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
    enable_dpi_awareness, focus_existing_mirror_window, focus_existing_window_by_title,
    primary_work_area_logical_size, system_dpi_scale, window_work_area_logical_size,
};

#[cfg(not(target_os = "windows"))]
pub fn system_dpi_scale() -> f32 {
    1.0
}

#[cfg(not(target_os = "windows"))]
pub fn primary_work_area_logical_size() -> Option<[f32; 2]> {
    None
}

#[cfg(not(target_os = "windows"))]
pub fn window_work_area_logical_size(_frame: &eframe::Frame) -> Option<[f32; 2]> {
    None
}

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
pub fn focus_existing_mirror_window(_plugin_pid: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn focus_existing_window_by_title(_title: &str) -> bool {
    false
}
