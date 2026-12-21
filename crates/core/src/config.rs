//! Persisted Light-Mode application preferences shared across Windows and Linux.
use crate::{Result, common::write_private_file_sync, paths};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrayOpenMode {
    #[default]
    DoubleClick,
    RightClick,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub receive_dir: PathBuf,
    pub auto_start: bool,
    pub show_tray_icon: bool,
    pub tray_open_mode: TrayOpenMode,
    pub clipboard_sync_enabled: bool,
    pub auto_accept_incoming: bool,
    pub show_transfer_popup: bool,
    pub show_clipboard_popup: bool,
    pub auto_open_folder_on_receive: bool,
    pub show_shell_menu: bool,
    pub setup_completed: bool,
    pub device_name: String,
    pub settings_window_pos: Option<[f32; 2]>,
    pub send_window_pos: Option<[f32; 2]>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| {
                if cfg!(windows) {
                    "Windows PC".into()
                } else {
                    "Linux PC".into()
                }
            });
        Self {
            receive_dir: paths::default_receive_dir(),
            auto_start: true,
            show_tray_icon: true,
            tray_open_mode: TrayOpenMode::DoubleClick,
            clipboard_sync_enabled: true,
            auto_accept_incoming: false,
            show_transfer_popup: true,
            show_clipboard_popup: true,
            auto_open_folder_on_receive: false,
            show_shell_menu: true,
            setup_completed: false,
            device_name: host,
            settings_window_pos: None,
            send_window_pos: None,
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = paths::config_file();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        write_private_file_sync(&paths::config_file(), &json)
    }

    /// Persist only one window's saved position without clobbering concurrent changes
    /// made by another GUI process (e.g. Settings vs SendFiles).
    pub fn save_window_pos(is_send: bool, pos: [f32; 2]) -> Result<()> {
        let mut latest = Self::load();
        if is_send {
            latest.send_window_pos = Some(pos);
        } else {
            latest.settings_window_pos = Some(pos);
        }
        latest.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_config_json_defaults_new_v222_fields() {
        let legacy = r#"{"auto_start":false,"show_tray_icon":true,"device_name":"TestPC"}"#;
        let cfg: AppConfig = serde_json::from_str(legacy).unwrap();
        assert!(!cfg.auto_start);
        assert!(cfg.show_tray_icon);
        assert_eq!(cfg.tray_open_mode, TrayOpenMode::DoubleClick);
        assert_eq!(cfg.settings_window_pos, None);
        assert_eq!(cfg.send_window_pos, None);
        assert_eq!(cfg.device_name, "TestPC");
    }

    #[test]
    fn tray_open_mode_roundtrips_snake_case() {
        let cfg = AppConfig {
            tray_open_mode: TrayOpenMode::RightClick,
            settings_window_pos: Some([120.5, 80.0]),
            send_window_pos: Some([300.0, 210.25]),
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"right_click\""));
        let decoded: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.tray_open_mode, TrayOpenMode::RightClick);
        assert_eq!(decoded.settings_window_pos, Some([120.5, 80.0]));
        assert_eq!(decoded.send_window_pos, Some([300.0, 210.25]));
    }
}
