//! Cross-platform application directories and config paths.
use directories::ProjectDirs;
use std::path::PathBuf;

pub fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("io", "aurum807", "mi-hyperconnect-lite")
}

fn fallback_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            && !runtime.is_empty()
        {
            return PathBuf::from(runtime).join("mi-hyperconnect-lite");
        }
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: `geteuid` takes no arguments and always succeeds.
        let uid = unsafe { geteuid() };
        std::env::temp_dir().join(format!("mi-hyperconnect-lite-{uid}"))
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            return PathBuf::from(local)
                .join("aurum807")
                .join("mi-hyperconnect-lite");
        }
        if let Some(home) = std::env::var_os("USERPROFILE")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".mi-hyperconnect-lite");
        }
        std::env::temp_dir().join(format!("mi-hyperconnect-lite-{}", std::process::id()))
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        std::env::temp_dir().join(format!("mi-hyperconnect-lite-{}", std::process::id()))
    }
}

pub fn config_dir() -> PathBuf {
    project_dirs()
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(fallback_dir)
}

pub fn data_dir() -> PathBuf {
    project_dirs()
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(fallback_dir)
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
