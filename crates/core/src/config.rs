//! Persisted Light-Mode application preferences shared across Windows and Linux.
use crate::{Result, common::write_private_file_sync, paths};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub receive_dir: PathBuf,
    pub auto_start: bool,
    pub show_tray_icon: bool,
    pub clipboard_sync_enabled: bool,
    pub auto_accept_incoming: bool,
    pub show_transfer_popup: bool,
    pub show_clipboard_popup: bool,
    pub auto_open_folder_on_receive: bool,
    pub show_shell_menu: bool,
    pub setup_completed: bool,
    pub device_name: String,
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
            clipboard_sync_enabled: true,
            auto_accept_incoming: false,
            show_transfer_popup: true,
            show_clipboard_popup: true,
            auto_open_folder_on_receive: false,
            show_shell_menu: true,
            setup_completed: false,
            device_name: host,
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
}
