//! Cross-platform application directories and config paths.
use directories::ProjectDirs;
use std::path::PathBuf;

pub fn project_dirs() -> ProjectDirs {
    ProjectDirs::from("io", "aurum807", "mi-hyperconnect-lite")
        .expect("unable to determine platform application directories")
}

pub fn config_dir() -> PathBuf {
    project_dirs().config_dir().to_path_buf()
}

pub fn data_dir() -> PathBuf {
    project_dirs().data_local_dir().to_path_buf()
}

pub fn accounts_dir() -> PathBuf {
    data_dir().join("accounts")
}

pub fn icons_cache_dir() -> PathBuf {
    data_dir().join("icons")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

pub fn default_receive_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| data_dir().join("Received"))
        .join("MiHyperConnect")
}

/// Returns the legacy v1.x (C# edition) data directory when present on Windows.
pub fn legacy_v1_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var_os("LOCALAPPDATA")?;
        let candidate = PathBuf::from(local).join("mi-hyperconnect-lite");
        if candidate != data_dir() && candidate.exists() {
            return Some(candidate);
        }
    }
    None
}
