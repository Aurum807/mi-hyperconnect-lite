//! Cross-platform system tray icon matching Mi HyperConnect Lite's `logo.svg`.
//! Supports user-selectable Double-Click or Right-Click directly opening Settings Hub.
//! Uses event-driven wakeup (zero idle polling CPU).
use crate::icon;
use anyhow::Result;
use mi_core::config::TrayOpenMode;
use std::sync::{Arc, mpsc};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

pub enum TrayAction {
    ShowSend,
    ShowHub,
    Quit,
}

pub struct AppTray {
    _tray: TrayIcon,
    rx: mpsc::Receiver<TrayAction>,
}

impl AppTray {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>, open_mode: TrayOpenMode) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let tx_menu = tx.clone();
        let wake_menu = wake.clone();

        let (rgba, w, h) = icon::build_brand_rgba(32);
        let tray_icon =
            Icon::from_rgba(rgba, w, h).map_err(|e| anyhow::anyhow!("create tray icon: {e}"))?;
        let tooltip = match open_mode {
            TrayOpenMode::DoubleClick => "小米互联轻量版（双击打开设置）",
            TrayOpenMode::RightClick => "小米互联轻量版（右键打开设置）",
        };
        let mut builder = TrayIconBuilder::new()
            .with_tooltip(tooltip)
            .with_icon(tray_icon)
            .with_menu_on_left_click(false);

        if open_mode == TrayOpenMode::DoubleClick {
            let menu = Menu::new();
            let send_item = MenuItem::new("发送文件...", true, None);
            let open_item = MenuItem::new("功能与设置...", true, None);
            let quit_item = MenuItem::new("退出小米互联轻量版", true, None);
            let send_id = send_item.id().clone();
            let open_id = open_item.id().clone();
            let quit_id = quit_item.id().clone();
            menu.append(&send_item)?;
            menu.append(&open_item)?;
            menu.append(&quit_item)?;
            MenuEvent::set_event_handler(Some(move |event: tray_icon::menu::MenuEvent| {
                if event.id == send_id {
                    let _ = tx_menu.send(TrayAction::ShowSend);
                    wake_menu();
                } else if event.id == open_id {
                    let _ = tx_menu.send(TrayAction::ShowHub);
                    wake_menu();
                } else if event.id == quit_id {
                    let _ = tx_menu.send(TrayAction::Quit);
                    wake_menu();
                }
            }));
            builder = builder.with_menu(Box::new(menu));
        } else {
            MenuEvent::set_event_handler::<fn(MenuEvent)>(None);
        }

        let wake_icon = wake;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let open_hub = match open_mode {
                TrayOpenMode::DoubleClick => matches!(
                    event,
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                ),
                TrayOpenMode::RightClick => matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Right,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                ),
            };
            if open_hub {
                let _ = tx.send(TrayAction::ShowHub);
                wake_icon();
            }
        }));

        let tray = builder.build()?;
        Ok(Self { _tray: tray, rx })
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        self.rx.try_recv().ok()
    }
}

/// Convenience helper for daemon mode using a Win32 message loop (0% idle CPU).
#[cfg(target_os = "windows")]
pub fn run_daemon_tray_loop(
    initial_show: bool,
    initial_mode: TrayOpenMode,
    state_rx: mpsc::Receiver<(bool, TrayOpenMode)>,
    on_show_send: impl Fn() + Send + 'static,
    on_show_hub: impl Fn() + Send + 'static,
    on_quit: impl Fn() + Send + 'static,
) {
    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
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
    const WM_APP_TRAY: u32 = 0x8000 + 17;
    const PM_REMOVE: u32 = 0x0001;
    const QS_ALLINPUT: u32 = 0x04FF;

    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn PostThreadMessageW(id_thread: u32, msg: u32, wp: usize, lp: isize) -> i32;
        fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn MsgWaitForMultipleObjectsEx(
            count: u32,
            handles: *const isize,
            ms: u32,
            wake_mask: u32,
            flags: u32,
        ) -> u32;
    }

    let tid = unsafe { GetCurrentThreadId() };
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
        let _ = PostThreadMessageW(tid, WM_APP_TRAY, 0, 0);
    });
    let mut cur_show = initial_show;
    let mut cur_mode = initial_mode;
    let mut tray = if cur_show {
        AppTray::new(wake.clone(), cur_mode).ok()
    } else {
        None
    };

    let mut msg = Msg::default();
    loop {
        while let Ok((show, mode)) = state_rx.try_recv() {
            if show != cur_show || mode != cur_mode {
                cur_show = show;
                cur_mode = mode;
                tray = None;
                if cur_show {
                    tray = AppTray::new(wake.clone(), cur_mode).ok();
                }
            }
        }
        unsafe {
            while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(t) = &tray {
            while let Some(action) = t.poll_action() {
                match action {
                    TrayAction::ShowSend => on_show_send(),
                    TrayAction::ShowHub => on_show_hub(),
                    TrayAction::Quit => {
                        on_quit();
                        return;
                    }
                }
            }
        }
        // Sleep in kernel waiting for OS window/tray messages (0.0% idle CPU, wakes on config update too).
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(0, core::ptr::null(), 500, QS_ALLINPUT, 0);
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn run_daemon_tray_loop(
    initial_show: bool,
    initial_mode: TrayOpenMode,
    state_rx: mpsc::Receiver<(bool, TrayOpenMode)>,
    on_show_send: impl Fn() + Send + 'static,
    on_show_hub: impl Fn() + Send + 'static,
    on_quit: impl Fn() + Send + 'static,
) {
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let mut cur_show = initial_show;
    let mut cur_mode = initial_mode;
    let mut tray = if cur_show {
        AppTray::new(wake.clone(), cur_mode).ok()
    } else {
        None
    };
    loop {
        while let Ok((show, mode)) = state_rx.try_recv() {
            if show != cur_show || mode != cur_mode {
                cur_show = show;
                cur_mode = mode;
                tray = None;
                if cur_show {
                    tray = AppTray::new(wake.clone(), cur_mode).ok();
                }
            }
        }
        if let Some(t) = &tray {
            while let Some(action) = t.poll_action() {
                match action {
                    TrayAction::ShowSend => on_show_send(),
                    TrayAction::ShowHub => on_show_hub(),
                    TrayAction::Quit => {
                        on_quit();
                        return;
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}
