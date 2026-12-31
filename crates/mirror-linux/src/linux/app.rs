//! egui window for the Linux Mirror shell: renders decoded frames with
//! letterboxing and translates pointer, wheel and keyboard events into
//! `mirror-ipc-v1` plugin commands.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, TextureOptions, pos2, vec2};
use mi_core::mirror::input::{
    FitRect, WheelRemainder, android_key, fit_rect, to_phone_point, touchpad_scroll_lines,
    wheel_actions,
};
use mi_core::mirror::wire_support::{CommandType, MouseAction, command_input};

use crate::linux::ipc::PluginCommand;
use crate::linux::state::Shared;

const MAX_TEXT_BYTES: usize = 16_000;

fn send_nav(shared: &Shared, session_id: u64, screen_id: u32, command: CommandType) {
    for down in [true, false] {
        shared.send(PluginCommand::OfficialInput {
            session_id,
            screen_id,
            frame: command_input(screen_id, command, down),
        });
    }
}

fn send_text(shared: &Shared, session_id: u64, screen_id: u32, text: &str) {
    if text.is_empty() {
        return;
    }
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + MAX_TEXT_BYTES).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            break;
        }
        shared.send(PluginCommand::TextInput {
            session_id,
            screen_id,
            text: text[start..end].to_string(),
        });
        start = end;
    }
}

#[allow(clippy::too_many_arguments)]
fn send_mouse(
    shared: &Shared,
    session_id: u64,
    screen_id: u32,
    action: u32,
    state: u32,
    x: i32,
    y: i32,
    scroll: i32,
) {
    shared.send(PluginCommand::MouseInput {
        session_id,
        screen_id,
        action,
        state,
        x,
        y,
        scroll,
    });
}

fn mouse_command(value: u8) -> Option<CommandType> {
    match value {
        0 => Some(CommandType::Home),
        1 => Some(CommandType::Back),
        2 => Some(CommandType::Menu),
        _ => None,
    }
}

/// Installs a CJK-capable system font as the primary UI font when available.
fn install_fonts(ctx: &egui::Context) {
    const CANDIDATES: &[(&str, u32)] = &[
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
        (
            "/usr/share/fonts/truetype/lxgw-wenkai/LXGWWenKai-Regular.ttf",
            0,
        ),
        ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
        (
            "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
            0,
        ),
        (
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            0,
        ),
    ];
    let Some((path, index)) = CANDIDATES
        .iter()
        .find(|(path, _)| std::path::Path::new(path).is_file())
    else {
        return;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let mut data = egui::FontData::from_owned(bytes);
    data.index = *index;
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("cjk".to_owned(), Arc::new(data));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, "cjk".to_owned());
    }
    ctx.set_fonts(fonts);
}

pub struct App {
    shared: Arc<Shared>,
    texture: Option<egui::TextureHandle>,
    video_w: u32,
    video_h: u32,
    wheel: WheelRemainder,
    left_down: bool,
    last_phone: Option<(i32, i32)>,
    forwarded_keys: HashMap<egui::Key, (u32, u32)>,
    ime_ready: bool,
    close_sent: bool,
    last_title: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shared: Arc<Shared>) -> Self {
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
        });
        cc.egui_ctx.set_theme(egui::ThemePreference::Dark);
        shared.set_ctx(cc.egui_ctx.clone());
        Self {
            shared,
            texture: None,
            video_w: 0,
            video_h: 0,
            wheel: WheelRemainder::default(),
            left_down: false,
            last_phone: None,
            forwarded_keys: HashMap::new(),
            ime_ready: false,
            close_sent: false,
            last_title: String::new(),
        }
    }

    fn fit_rect(&self, view: Rect) -> FitRect {
        if self.video_w == 0 || self.video_h == 0 {
            return FitRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            };
        }
        let local = fit_rect(view.width(), view.height(), self.video_w, self.video_h);
        FitRect {
            x: view.min.x + local.x,
            y: view.min.y + local.y,
            w: local.w,
            h: local.h,
        }
    }

    fn map_point(&self, fit: FitRect, pos: Pos2) -> Option<(i32, i32)> {
        to_phone_point(pos.x, pos.y, fit, self.video_w, self.video_h).map(|p| (p.x, p.y))
    }

    fn refresh_frame(&mut self, ctx: &egui::Context) {
        let new_frame = self
            .shared
            .frame
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(frame) = new_frame else {
            return;
        };
        if frame.width == 0 || frame.height == 0 {
            return;
        }
        let expected = frame.width as usize * frame.height as usize * 4;
        if frame.pixels.len() < expected {
            return;
        }
        let image = ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.pixels[..expected],
        );
        let same_size = self.video_w == frame.width && self.video_h == frame.height;
        match self.texture.as_mut() {
            Some(texture) if same_size => texture.set(image, TextureOptions::LINEAR),
            _ => {
                self.texture =
                    Some(ctx.load_texture("mirror-frame", image, TextureOptions::LINEAR));
            }
        }
        self.video_w = frame.width;
        self.video_h = frame.height;

        if self.shared.first_frame_pending() {
            let session = self.shared.session_snapshot();
            if session.session_ready {
                self.shared.send(PluginCommand::FirstFrame {
                    session_id: session.session_id,
                    screen_id: session.screen_id,
                    width: frame.width,
                    height: frame.height,
                });
                self.shared.mark_first_frame_sent();
                self.shared.set_status("正在投屏");
            }
        }
    }

    fn process_events(&mut self, ctx: &egui::Context, fit: FitRect) {
        let (events, focused) = ctx.input(|i| (i.events.clone(), i.focused));
        let session = self.shared.session_snapshot();
        let sid = session.session_id;
        let scid = session.screen_id;

        // Track pointer position for wheel events from the latest pointer state.
        let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.latest_pos()));
        let fit_valid = !fit.is_empty() && self.video_w > 0 && self.video_h > 0;

        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    if !fit_valid {
                        continue;
                    }
                    match button {
                        egui::PointerButton::Primary => {
                            if pressed {
                                if let Some((x, y)) = self.map_point(fit, pos) {
                                    send_mouse(
                                        &self.shared,
                                        sid,
                                        scid,
                                        MouseAction::LeftDown as u32,
                                        1,
                                        x,
                                        y,
                                        0,
                                    );
                                    self.left_down = true;
                                    self.last_phone = Some((x, y));
                                }
                            } else if self.left_down {
                                let point = self
                                    .map_point(fit, pos)
                                    .or(self.last_phone)
                                    .unwrap_or((0, 0));
                                send_mouse(
                                    &self.shared,
                                    sid,
                                    scid,
                                    MouseAction::LeftUp as u32,
                                    0,
                                    point.0,
                                    point.1,
                                    0,
                                );
                                self.left_down = false;
                            }
                        }
                        other => {
                            if pressed {
                                let mapped = match other {
                                    egui::PointerButton::Secondary => self.shared.mouse_map[0],
                                    egui::PointerButton::Middle => self.shared.mouse_map[1],
                                    egui::PointerButton::Extra1 => self.shared.mouse_map[2],
                                    egui::PointerButton::Extra2 => self.shared.mouse_map[3],
                                    _ => 3,
                                };
                                if let Some(cmd) = mouse_command(mapped)
                                    && fit.contains(pos.x, pos.y)
                                {
                                    send_nav(&self.shared, sid, scid, cmd);
                                }
                            }
                        }
                    }
                }
                egui::Event::PointerMoved(pos) => {
                    if self.left_down
                        && fit_valid
                        && let Some((x, y)) = self.map_point(fit, pos)
                        && self.last_phone != Some((x, y))
                    {
                        send_mouse(
                            &self.shared,
                            sid,
                            scid,
                            MouseAction::Move as u32,
                            1,
                            x,
                            y,
                            0,
                        );
                        self.last_phone = Some((x, y));
                    }
                }
                egui::Event::PointerGone if self.left_down => {
                    let (x, y) = self.last_phone.unwrap_or((0, 0));
                    send_mouse(
                        &self.shared,
                        sid,
                        scid,
                        MouseAction::LeftUp as u32,
                        0,
                        x,
                        y,
                        0,
                    );
                    self.left_down = false;
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    if !fit_valid {
                        continue;
                    }
                    let Some(pos) = pointer_pos else {
                        continue;
                    };
                    if !fit.contains(pos.x, pos.y) {
                        continue;
                    }
                    let Some((x, y)) = self.map_point(fit, pos) else {
                        continue;
                    };
                    let (line_x, line_y) = match unit {
                        egui::MouseWheelUnit::Line => (delta.x, delta.y),
                        egui::MouseWheelUnit::Point => {
                            touchpad_scroll_lines(delta.x, delta.y, self.video_w, fit.w)
                        }
                        egui::MouseWheelUnit::Page => (delta.x * 10.0, delta.y * 10.0),
                    };
                    let (dx, dy) = self.wheel.take(line_x, line_y);
                    for action in wheel_actions(dx, dy) {
                        send_mouse(
                            &self.shared,
                            sid,
                            scid,
                            action.action as u32,
                            0,
                            x,
                            y,
                            action.delta.abs(),
                        );
                    }
                }
                egui::Event::Text(text) if focused && text != "\n" && text != "\r" => {
                    // Enter sends KeyInput(66); skip egui's duplicate "\n" text event.
                    send_text(&self.shared, sid, scid, &text);
                }
                egui::Event::Paste(text) if focused => {
                    send_text(&self.shared, sid, scid, &text);
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) if focused => {
                    send_text(&self.shared, sid, scid, &text);
                }
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => {
                    if !focused {
                        continue;
                    }
                    self.handle_key(key, pressed, repeat, modifiers, sid, scid);
                }
                _ => {}
            }
        }
    }

    fn handle_key(
        &mut self,
        key: egui::Key,
        pressed: bool,
        repeat: bool,
        modifiers: egui::Modifiers,
        sid: u64,
        scid: u32,
    ) {
        if !pressed {
            if let Some((code, meta)) = self.forwarded_keys.remove(&key) {
                self.shared.send(PluginCommand::KeyInput {
                    session_id: sid,
                    screen_id: scid,
                    code,
                    meta,
                    down: false,
                });
            }
            return;
        }
        if repeat {
            return;
        }
        // Ctrl+M toggles local playback mute.
        if key == egui::Key::M && modifiers.ctrl {
            let next = !self.shared.local_audio_muted.load(Ordering::SeqCst);
            self.shared.local_audio_muted.store(next, Ordering::SeqCst);
            self.shared.apply_audio_mute();
            return;
        }
        if key == egui::Key::Escape {
            send_nav(&self.shared, sid, scid, CommandType::Back);
            return;
        }
        if modifiers.alt && !modifiers.ctrl {
            let cmd = match key {
                egui::Key::ArrowLeft => Some(CommandType::Back),
                egui::Key::ArrowUp => Some(CommandType::Menu),
                egui::Key::ArrowDown => Some(CommandType::Home),
                _ => None,
            };
            if let Some(cmd) = cmd {
                send_nav(&self.shared, sid, scid, cmd);
                return;
            }
        }
        let name = key.name().to_lowercase();
        let ctrl = modifiers.ctrl || modifiers.command;
        // Enter delivers both Key(Enter) and Text("\n"); suppress the newline text duplicate.
        if name == "enter" || name == "return" {
            if let Some(ak) = android_key(&name, modifiers.shift, ctrl) {
                let code = ak.code as u32;
                let meta = ak.meta as u32;
                self.forwarded_keys.insert(key, (code, meta));
                self.shared.send(PluginCommand::KeyInput {
                    session_id: sid,
                    screen_id: scid,
                    code,
                    meta,
                    down: true,
                });
            }
            return;
        }
        // Printable characters (including Space) are delivered through `Event::Text`.
        if !ctrl && !modifiers.alt {
            let printable = name == "space"
                || (name.len() == 1
                    && name
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric()));
            if printable {
                return;
            }
        }
        if let Some(ak) = android_key(&name, modifiers.shift, ctrl) {
            let code = ak.code as u32;
            let meta = ak.meta as u32;
            self.forwarded_keys.insert(key, (code, meta));
            self.shared.send(PluginCommand::KeyInput {
                session_id: sid,
                screen_id: scid,
                code,
                meta,
                down: true,
            });
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.ime_ready {
            ctx.send_viewport_cmd(egui::ViewportCommand::IMEAllowed(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::IMEPurpose(egui::IMEPurpose::Normal));
            self.ime_ready = true;
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.close_sent {
            self.close_sent = true;
            let session = self.shared.session_snapshot();
            self.shared.send(PluginCommand::CloseScreen {
                session_id: session.session_id,
                screen_id: session.screen_id,
            });
        }
        if self.shared.close_requested.load(Ordering::SeqCst) && !self.close_sent {
            self.close_sent = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.refresh_frame(ctx);

        let session = self.shared.session_snapshot();
        let title = if session.device_name.is_empty() {
            "妙享桌面".to_owned()
        } else {
            format!("妙享桌面 - {}", session.device_name)
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        let mut nav: Option<CommandType> = None;
        let mut toggle_mute = false;
        egui::TopBottomPanel::top("mirror-bar")
            .exact_height(38.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let name = if session.device_name.is_empty() {
                        "妙享桌面"
                    } else {
                        session.device_name.as_str()
                    };
                    ui.label(egui::RichText::new(name).strong());
                    ui.separator();
                    let status = self
                        .shared
                        .status
                        .lock()
                        .map(|s| s.clone())
                        .unwrap_or_default();
                    ui.label(egui::RichText::new(status).weak());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let muted = self.shared.local_audio_muted.load(Ordering::SeqCst);
                        if ui.button(if muted { "取消静音" } else { "静音" }).clicked() {
                            toggle_mute = true;
                        }
                        if ui.button("多任务").clicked() {
                            nav = Some(CommandType::Menu);
                        }
                        if ui.button("主页").clicked() {
                            nav = Some(CommandType::Home);
                        }
                        if ui.button("返回").clicked() {
                            nav = Some(CommandType::Back);
                        }
                    });
                });
            });
        if let Some(cmd) = nav {
            send_nav(&self.shared, session.session_id, session.screen_id, cmd);
        }
        if toggle_mute {
            let next = !self.shared.local_audio_muted.load(Ordering::SeqCst);
            self.shared.local_audio_muted.store(next, Ordering::SeqCst);
            self.shared.apply_audio_mute();
        }

        let fit = {
            let mut rect = Rect::NOTHING;
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(Color32::BLACK))
                .show(ctx, |ui| {
                    rect = ui.max_rect();
                    let fit = self.fit_rect(rect);
                    let painter = ui.painter();
                    if let Some(texture) = self.texture.as_ref() {
                        let target = Rect::from_min_size(pos2(fit.x, fit.y), vec2(fit.w, fit.h));
                        painter.image(
                            texture.id(),
                            target,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let error = self.shared.error.lock().ok().and_then(|e| e.clone());
                        let message = error.unwrap_or_else(|| {
                            self.shared
                                .status
                                .lock()
                                .map(|s| s.clone())
                                .unwrap_or_default()
                        });
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            message,
                            egui::FontId::proportional(16.0),
                            Color32::from_gray(220),
                        );
                    }
                });
            self.fit_rect(rect)
        };

        self.process_events(ctx, fit);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let session = self.shared.session_snapshot();
        if !self.close_sent {
            self.shared.send(PluginCommand::CloseScreen {
                session_id: session.session_id,
                screen_id: session.screen_id,
            });
        }
    }
}
