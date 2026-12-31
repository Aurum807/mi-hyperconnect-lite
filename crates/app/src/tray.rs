//! Cross-platform system tray icon matching Mi HyperConnect Lite's `logo.svg`.
//!   - DoubleClick mode:
//!     * Left double-click opens Settings.
//!     * Right-click on Windows opens our rounded 16pt Light-Mode animated menu
//!       (`tray_menu_win32`) with 「妙享桌面」 secondary phone submenu, 「传文件」,
//!       up to 2 customizable slots, 「打开主界面」, and 「退出小米互联轻量版」.
//!     * Right-click on non-Windows (Linux AppIndicator) uses the native `Submenu`
//!       so desktop environments expose the tray icon consistently.
//!   - RightClick mode:
//!     * Single right-click (button up) directly opens Settings with no menu on Windows.
//!
//! Uses a single global `TrayIconEvent` dispatcher backed by atomics/mutexes so
//! `tray-icon`'s `OnceCell` handler never goes stale when toggling modes or visibility.
use crate::icon;
pub use crate::tray_state::{TrayAction, TrayHubPage, TrayMenuSnapshot};
use anyhow::Result;
#[cfg(not(target_os = "windows"))]
use mi_core::config::TrayCustomAction;
use mi_core::config::TrayOpenMode;
use std::sync::{
    Arc, Mutex, Once,
    atomic::{AtomicU8, Ordering},
    mpsc,
};
#[cfg(not(target_os = "windows"))]
use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

fn mode_to_u8(mode: TrayOpenMode) -> u8 {
    match mode {
        TrayOpenMode::DoubleClick => 0,
        TrayOpenMode::RightClick => 1,
    }
}

fn u8_to_mode(v: u8) -> TrayOpenMode {
    if v == 1 {
        TrayOpenMode::RightClick
    } else {
        TrayOpenMode::DoubleClick
    }
}

fn should_open_hub(mode: TrayOpenMode, event: &TrayIconEvent) -> bool {
    match mode {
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
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn should_open_context_menu(
    mode: TrayOpenMode,
    event: &TrayIconEvent,
) -> Option<Option<(i32, i32)>> {
    if mode != TrayOpenMode::DoubleClick {
        return None;
    }
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            position,
            ..
        } => {
            let pos = if position.x.is_finite()
                && position.y.is_finite()
                && (position.x != 0.0 || position.y != 0.0)
            {
                Some((position.x.round() as i32, position.y.round() as i32))
            } else {
                None
            };
            Some(pos)
        }
        _ => None,
    }
}

fn tooltip_for_mode(mode: TrayOpenMode) -> &'static str {
    match mode {
        TrayOpenMode::DoubleClick => "小米互联轻量版（左键双击打开设置）",
        TrayOpenMode::RightClick => "小米互联轻量版（右键单击打开设置）",
    }
}

enum RawTrayEvent {
    Action(TrayAction),
    #[cfg(target_os = "windows")]
    OpenMenu(Option<(i32, i32)>),
}

struct SharedTrayDispatch {
    mode: AtomicU8,
    tx: Mutex<Option<mpsc::Sender<RawTrayEvent>>>,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(not(target_os = "windows"))]
    menu_actions: Mutex<Vec<(MenuId, TrayAction)>>,
}

static INIT_HANDLER: Once = Once::new();
static DISPATCH: std::sync::LazyLock<SharedTrayDispatch> =
    std::sync::LazyLock::new(|| SharedTrayDispatch {
        mode: AtomicU8::new(0),
        tx: Mutex::new(None),
        wake: Mutex::new(None),
        #[cfg(not(target_os = "windows"))]
        menu_actions: Mutex::new(Vec::new()),
    });

fn ensure_global_handler() {
    INIT_HANDLER.call_once(|| {
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let mode = u8_to_mode(DISPATCH.mode.load(Ordering::Acquire));
            let raw = if should_open_hub(mode, &event) {
                Some(RawTrayEvent::Action(TrayAction::ShowHub))
            } else {
                #[cfg(target_os = "windows")]
                {
                    should_open_context_menu(mode, &event).map(RawTrayEvent::OpenMenu)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    None
                }
            };
            if let Some(ev) = raw {
                if let Ok(guard) = DISPATCH.tx.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(ev);
                }
                if let Ok(guard) = DISPATCH.wake.lock()
                    && let Some(wake) = guard.as_ref()
                {
                    wake();
                }
            }
        }));
        #[cfg(not(target_os = "windows"))]
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let action = {
                let guard = DISPATCH
                    .menu_actions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .find(|(id, _)| *id == event.id)
                    .map(|(_, a)| a.clone())
            };
            if let Some(action) = action {
                if let Ok(guard) = DISPATCH.tx.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(RawTrayEvent::Action(action));
                }
                if let Ok(guard) = DISPATCH.wake.lock()
                    && let Some(wake) = guard.as_ref()
                {
                    wake();
                }
            }
        })));
    });
}

#[cfg(not(target_os = "windows"))]
fn build_linux_menu(snap: &TrayMenuSnapshot) -> Result<(Menu, Vec<(MenuId, TrayAction)>)> {
    let menu = Menu::new();
    let mut actions = Vec::new();

    match &snap.mirror_capability {
        crate::tray_state::TrayMirrorCapability::Ready { .. } => {
            let sub = Submenu::new("妙享桌面", true);
            if snap.mirror_active {
                let name = snap.mirror_device_name.as_deref().unwrap_or("手机");
                let stop_item = MenuItem::new(format!("结束投屏（{name}）"), true, None);
                actions.push((stop_item.id().clone(), TrayAction::StopMirror));
                sub.append(&stop_item)?;
                sub.append(&PredefinedMenuItem::separator())?;
            }
            if snap.mirror_devices.is_empty() {
                let empty = MenuItem::new("暂无可投屏手机", false, None);
                sub.append(&empty)?;
            } else {
                for dev in &snap.mirror_devices {
                    let label = format!("{} · {}", dev.display_name, dev.state.subtitle());
                    let item = MenuItem::new(label, true, None);
                    actions.push((
                        item.id().clone(),
                        TrayAction::SelectMirrorDevice(dev.endpoint.clone()),
                    ));
                    sub.append(&item)?;
                }
            }
            sub.append(&PredefinedMenuItem::separator())?;
            let refresh = MenuItem::new("刷新设备列表", true, None);
            actions.push((refresh.id().clone(), TrayAction::RefreshDevices));
            sub.append(&refresh)?;
            menu.append(&sub)?;
        }
        crate::tray_state::TrayMirrorCapability::NeedsDependencies { .. } => {
            let setup = MenuItem::new("妙享桌面（待配置）", true, None);
            actions.push((
                setup.id().clone(),
                TrayAction::ShowHubSubPage(TrayHubPage::Mirror),
            ));
            menu.append(&setup)?;
        }
        crate::tray_state::TrayMirrorCapability::Hidden => {}
    }

    let send_item = MenuItem::new("传文件", true, None);
    actions.push((send_item.id().clone(), TrayAction::ShowSend));
    menu.append(&send_item)?;

    for item in snap.resolved_custom_items() {
        let act = match item.action {
            TrayCustomAction::RefreshDevices => TrayAction::RefreshDevices,
            TrayCustomAction::PhoneNotify => TrayAction::TriggerExtension {
                id: "mi-notify".into(),
                device: None,
            },
            TrayCustomAction::PhoneCamera => TrayAction::TriggerExtension {
                id: "mi-camera".into(),
                device: None,
            },
            TrayCustomAction::BleDiscovery => TrayAction::TriggerExtension {
                id: "mi-ble".into(),
                device: None,
            },
            other => TrayAction::ToggleQuickAction(other),
        };
        if let Some(checked) = item.checked {
            let ci = CheckMenuItem::new(&item.label, true, checked, None);
            actions.push((ci.id().clone(), act));
            menu.append(&ci)?;
        } else {
            let mi = MenuItem::new(&item.label, true, None);
            actions.push((mi.id().clone(), act));
            menu.append(&mi)?;
        }
    }

    menu.append(&PredefinedMenuItem::separator())?;
    let open_item = MenuItem::new("打开主界面", true, None);
    actions.push((open_item.id().clone(), TrayAction::ShowHub));
    menu.append(&open_item)?;

    let quit_item = MenuItem::new("退出小米互联轻量版", true, None);
    actions.push((quit_item.id().clone(), TrayAction::Quit));
    menu.append(&quit_item)?;

    Ok((menu, actions))
}

pub struct AppTray {
    tray: TrayIcon,
    rx: mpsc::Receiver<RawTrayEvent>,
    snapshot: TrayMenuSnapshot,
    #[cfg(target_os = "windows")]
    custom_menu: Option<crate::tray_menu_win32::TrayMenuHost>,
    #[cfg(target_os = "windows")]
    menu_action_rx: mpsc::Receiver<TrayAction>,
}

impl AppTray {
    #[allow(dead_code)]
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>, open_mode: TrayOpenMode) -> Result<Self> {
        let snap = TrayMenuSnapshot {
            open_mode,
            ..Default::default()
        };
        Self::new_with_snapshot(wake, snap)
    }

    pub fn new_with_snapshot(
        wake: Arc<dyn Fn() + Send + Sync>,
        snapshot: TrayMenuSnapshot,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        DISPATCH
            .mode
            .store(mode_to_u8(snapshot.open_mode), Ordering::Release);
        *DISPATCH.tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        *DISPATCH.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake.clone());
        ensure_global_handler();

        let (rgba, w, h) = icon::build_brand_rgba(32);
        let tray_icon =
            Icon::from_rgba(rgba, w, h).map_err(|e| anyhow::anyhow!("create tray icon: {e}"))?;

        #[cfg(target_os = "windows")]
        let (tray, custom_menu, menu_action_rx) = {
            // Never attach an unrounded OS HMENU on Windows; right-click opens our
            // 16pt rounded Light-Mode animated menu in DoubleClick mode.
            let tray = TrayIconBuilder::new()
                .with_tooltip(tooltip_for_mode(snapshot.open_mode))
                .with_icon(tray_icon)
                .with_menu_on_left_click(false)
                .with_menu_on_right_click(false)
                .build()?;
            let (mtx, mrx) = mpsc::channel();
            let wake_cb = wake.clone();
            let host = crate::tray_menu_win32::TrayMenuHost::new(Arc::new(move |act| {
                let _ = mtx.send(act);
                wake_cb();
            }));
            if let Some(ref h) = host {
                h.update_snapshot(snapshot.clone());
            }
            (tray, host, mrx)
        };

        #[cfg(not(target_os = "windows"))]
        let tray = {
            let (menu, actions) = build_linux_menu(&snapshot)?;
            *DISPATCH
                .menu_actions
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = actions;
            TrayIconBuilder::new()
                .with_tooltip(tooltip_for_mode(snapshot.open_mode))
                .with_icon(tray_icon)
                .with_menu_on_left_click(false)
                .with_menu_on_right_click(true)
                .with_menu(Box::new(menu))
                .build()?
        };

        Ok(Self {
            tray,
            rx,
            snapshot,
            #[cfg(target_os = "windows")]
            custom_menu,
            #[cfg(target_os = "windows")]
            menu_action_rx,
        })
    }

    pub fn set_mode(&mut self, open_mode: TrayOpenMode) {
        self.snapshot.open_mode = open_mode;
        DISPATCH
            .mode
            .store(mode_to_u8(open_mode), Ordering::Release);
        let _ = self.tray.set_tooltip(Some(tooltip_for_mode(open_mode)));
        #[cfg(target_os = "windows")]
        if open_mode == TrayOpenMode::RightClick
            && let Some(ref menu) = self.custom_menu
        {
            menu.hide();
        }
        #[cfg(not(target_os = "windows"))]
        self.tray.set_show_menu_on_right_click(true);
        tracing::info!("[tray] updated open_mode={open_mode:?}");
    }

    pub fn update_snapshot(&mut self, snapshot: TrayMenuSnapshot) {
        let mode_changed = self.snapshot.open_mode != snapshot.open_mode;
        self.snapshot = snapshot.clone();
        if mode_changed {
            self.set_mode(snapshot.open_mode);
        }
        #[cfg(target_os = "windows")]
        if let Some(ref menu) = self.custom_menu {
            menu.update_snapshot(snapshot);
        }
        #[cfg(not(target_os = "windows"))]
        if let Ok((menu, actions)) = build_linux_menu(&snapshot) {
            *DISPATCH
                .menu_actions
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = actions;
            self.tray.set_menu(Some(Box::new(menu)));
        }
    }

    pub fn set_visible(&self, visible: bool) {
        let _ = self.tray.set_visible(visible);
        #[cfg(target_os = "windows")]
        if !visible && let Some(ref menu) = self.custom_menu {
            menu.hide();
        }
        tracing::info!("[tray] updated visible={visible}");
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        #[cfg(target_os = "windows")]
        if let Ok(act) = self.menu_action_rx.try_recv() {
            return Some(act);
        }
        #[cfg(target_os = "windows")]
        while let Ok(raw) = self.rx.try_recv() {
            match raw {
                RawTrayEvent::Action(act) => return Some(act),
                RawTrayEvent::OpenMenu(pos) => {
                    if self.snapshot.open_mode == TrayOpenMode::DoubleClick
                        && let Some(ref menu) = self.custom_menu
                    {
                        menu.show_at_cursor(pos, self.snapshot.clone());
                    }
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        if let Ok(RawTrayEvent::Action(act)) = self.rx.try_recv() {
            return Some(act);
        }
        None
    }
}

/// Convenience helper for daemon mode using a Win32 message loop (0% idle CPU).
#[cfg(target_os = "windows")]
mod win_loop {
    use super::*;

    const WM_APP_TRAY: u32 = 0x8000 + 17;
    static TRAY_LOOP_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    unsafe extern "system" {
        fn PostThreadMessageW(id_thread: u32, msg: u32, wp: usize, lp: isize) -> i32;
    }

    pub fn wake_daemon_tray_loop() {
        let tid = TRAY_LOOP_TID.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: Posting a `WM_APP_*` message to a live thread ID has no pointer aliasing.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_TRAY, 0, 0);
            }
        }
    }

    pub fn run_daemon_tray_loop(
        initial_snapshot: TrayMenuSnapshot,
        state_rx: mpsc::Receiver<TrayMenuSnapshot>,
        shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
        on_action: impl Fn(TrayAction) + Send + 'static,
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
        const PM_REMOVE: u32 = 0x0001;
        const QS_ALLINPUT: u32 = 0x04FF;

        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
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

        // SAFETY: `GetCurrentThreadId` has no preconditions.
        let tid = unsafe { GetCurrentThreadId() };
        TRAY_LOOP_TID.store(tid, Ordering::Release);
        // SAFETY: Posting a `WM_APP_*` wake message to `tid` carries no pointers.
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
            let _ = PostThreadMessageW(tid, WM_APP_TRAY, 0, 0);
        });
        let mut cur_show = initial_snapshot.show_tray_icon;
        let mut cur_snap = initial_snapshot;
        let mut tray: Option<AppTray> =
            match AppTray::new_with_snapshot(wake.clone(), cur_snap.clone()) {
                Ok(t) => {
                    if !cur_show {
                        t.set_visible(false);
                    }
                    Some(t)
                }
                Err(e) => {
                    tracing::warn!("[tray] failed to create tray icon: {e:#}");
                    None
                }
            };

        let mut msg = Msg::default();
        loop {
            if shutdown_flag.load(Ordering::Acquire) {
                tracing::info!("[tray] shutdown flag set; exiting daemon tray loop");
                break;
            }
            let mut latest_snap: Option<TrayMenuSnapshot> = None;
            while let Ok(next) = state_rx.try_recv() {
                latest_snap = Some(next);
            }
            if let Some(next_snap) = latest_snap {
                let next_show = next_snap.show_tray_icon;
                cur_snap = next_snap.clone();
                if let Some(t) = &mut tray {
                    t.update_snapshot(next_snap);
                    if next_show != cur_show {
                        cur_show = next_show;
                        t.set_visible(cur_show);
                    }
                } else {
                    DISPATCH
                        .mode
                        .store(mode_to_u8(cur_snap.open_mode), Ordering::Release);
                    if next_show {
                        cur_show = true;
                        tray = AppTray::new_with_snapshot(wake.clone(), cur_snap.clone()).ok();
                    }
                }
            }
            // SAFETY: `msg` is valid writable stack storage drained on the owning message-loop thread.
            unsafe {
                while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if let Some(t) = &tray {
                while let Some(action) = t.poll_action() {
                    let is_quit = matches!(action, TrayAction::Quit);
                    tracing::info!("[tray] action={action:?}");
                    on_action(action);
                    if is_quit {
                        TRAY_LOOP_TID.store(0, Ordering::Release);
                        return;
                    }
                }
            }
            if shutdown_flag.load(Ordering::Acquire) {
                break;
            }
            // Sleep in kernel waiting for OS window/tray messages (0.0% idle CPU).
            // SAFETY: Null handle array with `count = 0` waits purely on thread input queue messages.
            unsafe {
                let _ = MsgWaitForMultipleObjectsEx(0, core::ptr::null(), 500, QS_ALLINPUT, 0);
            }
        }
        TRAY_LOOP_TID.store(0, Ordering::Release);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn wake_daemon_tray_loop() {}

#[cfg(target_os = "windows")]
pub use win_loop::{run_daemon_tray_loop, wake_daemon_tray_loop};

#[cfg(not(target_os = "windows"))]
pub fn run_daemon_tray_loop(
    initial_snapshot: TrayMenuSnapshot,
    state_rx: mpsc::Receiver<TrayMenuSnapshot>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
    on_action: impl Fn(TrayAction) + Send + 'static,
) {
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let mut cur_show = initial_snapshot.show_tray_icon;
    let mut cur_snap = initial_snapshot;
    let mut tray: Option<AppTray> = AppTray::new_with_snapshot(wake.clone(), cur_snap.clone()).ok();
    if !cur_show && let Some(t) = &tray {
        t.set_visible(false);
    }
    loop {
        if shutdown_flag.load(Ordering::Acquire) {
            break;
        }
        let mut latest_snap: Option<TrayMenuSnapshot> = None;
        while let Ok(next) = state_rx.try_recv() {
            latest_snap = Some(next);
        }
        if let Some(next_snap) = latest_snap {
            let next_show = next_snap.show_tray_icon;
            cur_snap = next_snap.clone();
            if let Some(t) = &mut tray {
                t.update_snapshot(next_snap);
                if next_show != cur_show {
                    cur_show = next_show;
                    t.set_visible(cur_show);
                }
            } else if next_show {
                cur_show = true;
                tray = AppTray::new_with_snapshot(wake.clone(), cur_snap.clone()).ok();
            }
        }
        if let Some(t) = &tray {
            while let Some(action) = t.poll_action() {
                let is_quit = matches!(action, TrayAction::Quit);
                on_action(action);
                if is_quit {
                    return;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::{Rect, TrayIconId, dpi::PhysicalPosition};

    fn dummy_click(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
        TrayIconEvent::Click {
            id: TrayIconId::new("test"),
            position: PhysicalPosition::new(100.0, 200.0),
            rect: Rect::default(),
            button,
            button_state,
        }
    }

    fn dummy_dblclick(button: MouseButton) -> TrayIconEvent {
        TrayIconEvent::DoubleClick {
            id: TrayIconId::new("test"),
            position: PhysicalPosition::new(0.0, 0.0),
            rect: Rect::default(),
            button,
        }
    }

    #[test]
    fn double_click_mode_only_triggers_on_left_double_click() {
        let m = TrayOpenMode::DoubleClick;
        assert!(should_open_hub(m, &dummy_dblclick(MouseButton::Left)));
        assert!(!should_open_hub(m, &dummy_dblclick(MouseButton::Right)));
        assert!(!should_open_hub(
            m,
            &dummy_click(MouseButton::Left, MouseButtonState::Up)
        ));
        assert!(!should_open_hub(
            m,
            &dummy_click(MouseButton::Right, MouseButtonState::Up)
        ));
        assert!(!should_open_hub(
            m,
            &dummy_click(MouseButton::Right, MouseButtonState::Down)
        ));
    }

    #[test]
    fn right_click_mode_only_triggers_on_right_up_and_suppresses_context_menu() {
        let m = TrayOpenMode::RightClick;
        assert!(should_open_hub(
            m,
            &dummy_click(MouseButton::Right, MouseButtonState::Up)
        ));
        assert!(
            should_open_context_menu(m, &dummy_click(MouseButton::Right, MouseButtonState::Up))
                .is_none()
        );
        assert!(
            should_open_context_menu(
                TrayOpenMode::DoubleClick,
                &dummy_click(MouseButton::Right, MouseButtonState::Up)
            )
            .is_some()
        );
        assert!(!should_open_hub(
            m,
            &dummy_click(MouseButton::Right, MouseButtonState::Down)
        ));
        assert!(!should_open_hub(m, &dummy_dblclick(MouseButton::Left)));
    }

    #[test]
    fn mode_u8_encoding_roundtrips() {
        assert_eq!(
            u8_to_mode(mode_to_u8(TrayOpenMode::DoubleClick)),
            TrayOpenMode::DoubleClick
        );
        assert_eq!(
            u8_to_mode(mode_to_u8(TrayOpenMode::RightClick)),
            TrayOpenMode::RightClick
        );
    }
}
