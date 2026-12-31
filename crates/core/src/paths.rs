//! Cross-platform application directories, portable/custom storage bootstrap
//! resolution (independent of process working directory), and unified resource paths.
use crate::{Result, common::ensure_private_dir_sync};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::RwLock,
};

pub const BOOTSTRAP_FILE_NAME: &str = "storage-bootstrap.json";
pub const PORTABLE_FLAG_NAME: &str = "portable.flag";
pub const PORTABLE_TXT_NAME: &str = "portable.txt";
pub const STORAGE_MARKER_FILE_NAME: &str = ".mi-hc-storage.json";
pub const DEFAULT_PORTABLE_DIR_NAME: &str = "portable-data";
pub const BOOTSTRAP_SCHEMA_VERSION: u32 = 1;
pub const ENV_DATA_DIR_OVERRIDE: &str = "MI_HC_DATA_DIR";

pub fn default_portable_dir_name() -> &'static str {
    DEFAULT_PORTABLE_DIR_NAME
}

/// Persisted storage mode for app configuration, accounts, logs, caches, and modules.
/// Never affects the user's received-files directory (`receive_dir`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StorageMode {
    /// Standard OS AppData / XDG directories (default for existing users).
    #[default]
    Default,
    /// Portable data directory relative to the executable's directory.
    Portable,
    /// User-specified custom directory.
    Custom,
}

impl StorageMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "默认模式（AppData）",
            Self::Portable => "便携模式（程序目录）",
            Self::Custom => "自定义目录",
        }
    }
}

/// Small bootstrap config read BEFORE `config.json`, accounts, or logs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageBootstrapConfig {
    #[serde(default = "bootstrap_schema_v1")]
    pub schema_version: u32,
    pub mode: StorageMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_dir: Option<PathBuf>,
}

fn bootstrap_schema_v1() -> u32 {
    BOOTSTRAP_SCHEMA_VERSION
}

impl StorageBootstrapConfig {
    pub fn portable(relative_dir: impl Into<String>) -> Self {
        Self {
            schema_version: BOOTSTRAP_SCHEMA_VERSION,
            mode: StorageMode::Portable,
            relative_dir: Some(relative_dir.into()),
            custom_dir: None,
        }
    }

    pub fn custom(custom_dir: PathBuf) -> Self {
        Self {
            schema_version: BOOTSTRAP_SCHEMA_VERSION,
            mode: StorageMode::Custom,
            relative_dir: None,
            custom_dir: Some(custom_dir),
        }
    }
}

/// Origin from which the active storage location was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapSource {
    CliOrEnvOverride,
    ExeBootstrapFile,
    ExePortableFlag,
    UserBootstrapFile,
    OsDefault,
}

/// Health status of the configured storage location at startup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum StorageHealth {
    Healthy,
    TargetUnavailable {
        mode: StorageMode,
        configured_root: PathBuf,
        reason: String,
    },
}

/// Resolved storage paths and health determined before reading `config.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStorage {
    pub mode: StorageMode,
    pub active_root: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub bootstrap_source: BootstrapSource,
    pub health: StorageHealth,
    pub configured_custom_dir: Option<PathBuf>,
    pub relative_dir: Option<String>,
    pub exe_dir: Option<PathBuf>,
}

impl ResolvedStorage {
    pub fn is_unavailable(&self) -> bool {
        !matches!(self.health, StorageHealth::Healthy)
    }
}

/// Explicit inputs for pure, parallel-safe resolution tests.
#[derive(Clone, Debug)]
pub struct BootstrapEnv {
    pub exe_dir: Option<PathBuf>,
    pub default_config_dir: PathBuf,
    pub default_data_dir: PathBuf,
    pub user_bootstrap_path: PathBuf,
    pub override_dir: Option<PathBuf>,
}

/// Validates that a portable `relative_dir` cannot traverse outside `exe_dir`.
pub fn is_safe_relative_portable_dir(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return false;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for comp in p.components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
}

fn read_bootstrap_file(path: &Path) -> Option<StorageBootstrapConfig> {
    let bytes = fs::read(path).ok()?;
    let cfg: StorageBootstrapConfig = serde_json::from_slice(&bytes).ok()?;
    if cfg.schema_version != BOOTSTRAP_SCHEMA_VERSION {
        return None;
    }
    Some(cfg)
}

fn check_target_availability(mode: StorageMode, root: &Path) -> StorageHealth {
    #[cfg(target_os = "windows")]
    {
        let raw = root.to_string_lossy();
        let bytes = raw.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = format!("{}:\\", bytes[0].to_ascii_uppercase() as char);
            if !Path::new(&drive).exists() {
                return StorageHealth::TargetUnavailable {
                    mode,
                    configured_root: root.to_path_buf(),
                    reason: format!("存储位置所在磁盘不存在或已拔出：{drive}"),
                };
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(root) {
        if crate::storage::is_symlink_or_reparse(&meta) {
            return StorageHealth::TargetUnavailable {
                mode,
                configured_root: root.to_path_buf(),
                reason: "存储目录是符号链接或联接点，已拒绝加载".into(),
            };
        }
        if !meta.is_dir() {
            return StorageHealth::TargetUnavailable {
                mode,
                configured_root: root.to_path_buf(),
                reason: "配置的存储路径不是文件夹".into(),
            };
        }
        return StorageHealth::Healthy;
    }
    // For Custom mode, a configured root that disappeared (e.g. deleted folder or
    // unmounted volume) is treated as TargetUnavailable so we never silently
    // create an empty account store in Default AppData.
    if mode == StorageMode::Custom {
        return StorageHealth::TargetUnavailable {
            mode,
            configured_root: root.to_path_buf(),
            reason: format!("找不到自定义数据目录：{}", root.display()),
        };
    }
    // For Portable mode, if the parent exe_dir exists we can create `portable-data/` on first run.
    if let Some(parent) = root.parent()
        && !parent.is_dir()
    {
        return StorageHealth::TargetUnavailable {
            mode,
            configured_root: root.to_path_buf(),
            reason: format!("无法访问便携模式目录：{}", root.display()),
        };
    }
    StorageHealth::Healthy
}

/// Deterministic, CWD-independent storage path resolver.
///
/// Priority:
/// 1. Explicit CLI `--data-dir` or `MI_HC_DATA_DIR` environment override.
/// 2. `<exe_dir>/storage-bootstrap.json` (`portable` or `custom`).
/// 3. `<exe_dir>/portable.flag` or `<exe_dir>/portable.txt` → `<exe_dir>/portable-data`.
/// 4. `<user_default_root>/storage-bootstrap.json` (`custom` or `portable`).
/// 5. OS default AppData / XDG directories.
pub fn resolve_storage_with(env: &BootstrapEnv) -> ResolvedStorage {
    // 1. Explicit process override (CLI --data-dir or MI_HC_DATA_DIR).
    if let Some(ref over) = env.override_dir
        && over.is_absolute()
        && !over.to_string_lossy().contains('\0')
    {
        let health = check_target_availability(StorageMode::Custom, over);
        return ResolvedStorage {
            mode: StorageMode::Custom,
            active_root: over.clone(),
            config_dir: over.join("config"),
            data_dir: over.join("data"),
            bootstrap_source: BootstrapSource::CliOrEnvOverride,
            health,
            configured_custom_dir: Some(over.clone()),
            relative_dir: None,
            exe_dir: env.exe_dir.clone(),
        };
    }

    // 2. Exe-beside `storage-bootstrap.json` (never depends on CWD).
    if let Some(ref exe_dir) = env.exe_dir {
        let exe_boot = exe_dir.join(BOOTSTRAP_FILE_NAME);
        if let Some(cfg) = read_bootstrap_file(&exe_boot) {
            match cfg.mode {
                StorageMode::Portable => {
                    let rel = cfg
                        .relative_dir
                        .clone()
                        .unwrap_or_else(|| DEFAULT_PORTABLE_DIR_NAME.to_owned());
                    if is_safe_relative_portable_dir(&rel) {
                        let root = exe_dir.join(&rel);
                        let health = check_target_availability(StorageMode::Portable, &root);
                        return ResolvedStorage {
                            mode: StorageMode::Portable,
                            active_root: root.clone(),
                            config_dir: root.join("config"),
                            data_dir: root.join("data"),
                            bootstrap_source: BootstrapSource::ExeBootstrapFile,
                            health,
                            configured_custom_dir: None,
                            relative_dir: Some(rel),
                            exe_dir: Some(exe_dir.clone()),
                        };
                    }
                    return ResolvedStorage {
                        mode: StorageMode::Portable,
                        active_root: exe_dir.join(DEFAULT_PORTABLE_DIR_NAME),
                        config_dir: env.default_config_dir.clone(),
                        data_dir: env.default_data_dir.clone(),
                        bootstrap_source: BootstrapSource::ExeBootstrapFile,
                        health: StorageHealth::TargetUnavailable {
                            mode: StorageMode::Portable,
                            configured_root: PathBuf::from(&rel),
                            reason: format!("便携引导配置中的相对路径不合法：{rel}"),
                        },
                        configured_custom_dir: None,
                        relative_dir: Some(rel),
                        exe_dir: Some(exe_dir.clone()),
                    };
                }
                StorageMode::Custom => {
                    if let Some(custom) = cfg.custom_dir.filter(|p| p.is_absolute()) {
                        let health = check_target_availability(StorageMode::Custom, &custom);
                        return ResolvedStorage {
                            mode: StorageMode::Custom,
                            active_root: custom.clone(),
                            config_dir: custom.join("config"),
                            data_dir: custom.join("data"),
                            bootstrap_source: BootstrapSource::ExeBootstrapFile,
                            health,
                            configured_custom_dir: Some(custom),
                            relative_dir: None,
                            exe_dir: Some(exe_dir.clone()),
                        };
                    }
                }
                StorageMode::Default => {
                    return ResolvedStorage {
                        mode: StorageMode::Default,
                        active_root: env.default_data_dir.clone(),
                        config_dir: env.default_config_dir.clone(),
                        data_dir: env.default_data_dir.clone(),
                        bootstrap_source: BootstrapSource::ExeBootstrapFile,
                        health: StorageHealth::Healthy,
                        configured_custom_dir: None,
                        relative_dir: None,
                        exe_dir: Some(exe_dir.clone()),
                    };
                }
            }
        }

        // 3. Exe-beside `portable.flag` / `portable.txt`.
        if exe_dir.join(PORTABLE_FLAG_NAME).is_file() || exe_dir.join(PORTABLE_TXT_NAME).is_file() {
            let root = exe_dir.join(DEFAULT_PORTABLE_DIR_NAME);
            let health = check_target_availability(StorageMode::Portable, &root);
            return ResolvedStorage {
                mode: StorageMode::Portable,
                active_root: root.clone(),
                config_dir: root.join("config"),
                data_dir: root.join("data"),
                bootstrap_source: BootstrapSource::ExePortableFlag,
                health,
                configured_custom_dir: None,
                relative_dir: Some(DEFAULT_PORTABLE_DIR_NAME.to_owned()),
                exe_dir: Some(exe_dir.clone()),
            };
        }
    }

    // 4. User-level bootstrap file (`storage-bootstrap.json` under OS default root).
    if let Some(cfg) = read_bootstrap_file(&env.user_bootstrap_path)
        && cfg.mode == StorageMode::Custom
        && let Some(custom) = cfg.custom_dir.filter(|p| p.is_absolute())
    {
        let health = check_target_availability(StorageMode::Custom, &custom);
        return ResolvedStorage {
            mode: StorageMode::Custom,
            active_root: custom.clone(),
            config_dir: custom.join("config"),
            data_dir: custom.join("data"),
            bootstrap_source: BootstrapSource::UserBootstrapFile,
            health,
            configured_custom_dir: Some(custom),
            relative_dir: None,
            exe_dir: env.exe_dir.clone(),
        };
    }

    // 5. OS default AppData / XDG directories.
    ResolvedStorage {
        mode: StorageMode::Default,
        active_root: env.default_data_dir.clone(),
        config_dir: env.default_config_dir.clone(),
        data_dir: env.default_data_dir.clone(),
        bootstrap_source: BootstrapSource::OsDefault,
        health: StorageHealth::Healthy,
        configured_custom_dir: None,
        relative_dir: None,
        exe_dir: env.exe_dir.clone(),
    }
}

pub fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("io", "aurum807", "mi-hyperconnect-lite")
}

fn try_fallback_dir() -> Result<PathBuf> {
    #[cfg(unix)]
    {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            && !runtime.is_empty()
        {
            let rt = PathBuf::from(runtime);
            if rt.is_absolute() {
                return Ok(rt.join("mi-hyperconnect-lite"));
            }
        }
        anyhow::bail!(
            "cannot resolve private application directory: HOME/XDG data/config dirs and absolute XDG_RUNTIME_DIR are all unset"
        );
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            return Ok(PathBuf::from(local)
                .join("aurum807")
                .join("mi-hyperconnect-lite"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE")
            && !home.is_empty()
        {
            return Ok(PathBuf::from(home).join(".mi-hyperconnect-lite"));
        }
        anyhow::bail!(
            "cannot resolve private application directory: LOCALAPPDATA and USERPROFILE are unset"
        );
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        anyhow::bail!("cannot resolve private application directory on this platform");
    }
}

pub fn try_default_config_dir() -> Result<PathBuf> {
    match project_dirs() {
        Some(d) => Ok(d.config_dir().to_path_buf()),
        None => try_fallback_dir(),
    }
}

pub fn try_default_data_dir() -> Result<PathBuf> {
    match project_dirs() {
        Some(d) => Ok(d.data_local_dir().to_path_buf()),
        None => try_fallback_dir(),
    }
}

pub fn user_bootstrap_root() -> Result<PathBuf> {
    let data = try_default_data_dir()?;
    Ok(data.parent().map(Path::to_path_buf).unwrap_or(data))
}

pub fn user_bootstrap_file() -> Option<PathBuf> {
    user_bootstrap_root()
        .ok()
        .map(|root| root.join(BOOTSTRAP_FILE_NAME))
}

pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

pub fn exe_bootstrap_file() -> Option<PathBuf> {
    exe_dir().map(|d| d.join(BOOTSTRAP_FILE_NAME))
}

pub fn exe_portable_flag_paths() -> Vec<PathBuf> {
    exe_dir()
        .map(|d| vec![d.join(PORTABLE_FLAG_NAME), d.join(PORTABLE_TXT_NAME)])
        .unwrap_or_default()
}

pub fn migration_journal_file() -> Result<PathBuf> {
    Ok(user_bootstrap_root()?.join(crate::storage::MIGRATION_JOURNAL_FILE_NAME))
}

static RESOLVED_STORAGE: RwLock<Option<ResolvedStorage>> = RwLock::new(None);
static CLI_DATA_DIR_OVERRIDE: RwLock<Option<PathBuf>> = RwLock::new(None);

fn build_runtime_bootstrap_env(cli_override: Option<PathBuf>) -> Result<BootstrapEnv> {
    let override_dir = cli_override.or_else(|| {
        std::env::var_os(ENV_DATA_DIR_OVERRIDE)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });
    Ok(BootstrapEnv {
        exe_dir: exe_dir(),
        default_config_dir: try_default_config_dir()?,
        default_data_dir: try_default_data_dir()?,
        user_bootstrap_path: user_bootstrap_root()?.join(BOOTSTRAP_FILE_NAME),
        override_dir,
    })
}

/// Initializes storage resolution before reading `config.json`, accounts, or logs,
/// and automatically recovers any interrupted migration journal.
pub fn init_storage(cli_override: Option<PathBuf>) -> ResolvedStorage {
    if let Some(ref p) = cli_override {
        *crate::common::lock_or_recover_write(&CLI_DATA_DIR_OVERRIDE) = Some(p.clone());
    }
    if let Ok(journal) = migration_journal_file() {
        let _ = crate::storage::recover_interrupted_migration_in(&journal);
    }
    let resolved = build_runtime_bootstrap_env(cli_override)
        .map(|env| resolve_storage_with(&env))
        .unwrap_or_else(|_| {
            let fallback = std::env::temp_dir().join("mi-hyperconnect-lite-fallback");
            ResolvedStorage {
                mode: StorageMode::Default,
                active_root: fallback.clone(),
                config_dir: fallback.join("config"),
                data_dir: fallback.join("data"),
                bootstrap_source: BootstrapSource::OsDefault,
                health: StorageHealth::Healthy,
                configured_custom_dir: None,
                relative_dir: None,
                exe_dir: exe_dir(),
            }
        });
    *crate::common::lock_or_recover_write(&RESOLVED_STORAGE) = Some(resolved.clone());
    resolved
}

/// Re-resolves storage paths from bootstrap files after a live storage switch.
pub fn reload_storage() -> ResolvedStorage {
    let cli_ov = CLI_DATA_DIR_OVERRIDE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let resolved = build_runtime_bootstrap_env(cli_ov)
        .map(|env| resolve_storage_with(&env))
        .unwrap_or_else(|_| current_storage());
    *crate::common::lock_or_recover_write(&RESOLVED_STORAGE) = Some(resolved.clone());
    resolved
}

/// Returns the cached resolved storage snapshot, lazily resolving on first access.
pub fn current_storage() -> ResolvedStorage {
    if let Some(cached) = RESOLVED_STORAGE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return cached;
    }
    init_storage(None)
}

pub fn storage_health() -> StorageHealth {
    current_storage().health
}

pub fn is_storage_unavailable() -> bool {
    current_storage().is_unavailable()
}

pub fn active_storage_mode() -> StorageMode {
    current_storage().mode
}

pub fn try_config_dir() -> Result<PathBuf> {
    let s = current_storage();
    if s.is_unavailable()
        && let StorageHealth::TargetUnavailable {
            configured_root,
            reason,
            ..
        } = s.health
    {
        anyhow::bail!("数据目录不可用（{}）：{reason}", configured_root.display());
    }
    Ok(s.config_dir)
}

pub fn try_data_dir() -> Result<PathBuf> {
    let s = current_storage();
    if s.is_unavailable()
        && let StorageHealth::TargetUnavailable {
            configured_root,
            reason,
            ..
        } = s.health
    {
        anyhow::bail!("数据目录不可用（{}）：{reason}", configured_root.display());
    }
    Ok(s.data_dir)
}

/// Validates (and privately creates with `0700` on Unix) the application's root directories
/// before any config, logs, or account credentials are read or created.
pub fn ensure_trusted_app_dirs() -> Result<()> {
    let cfg = try_config_dir()?;
    let data = try_data_dir()?;
    ensure_private_dir_sync(&cfg)?;
    ensure_private_dir_sync(&data)?;
    ensure_private_dir_sync(&data.join("accounts"))?;
    ensure_private_dir_sync(&data.join("logs"))?;
    Ok(())
}

pub fn config_dir() -> PathBuf {
    try_config_dir().unwrap_or_else(|_| current_storage().config_dir)
}

pub fn data_dir() -> PathBuf {
    try_data_dir().unwrap_or_else(|_| current_storage().data_dir)
}

pub fn accounts_dir() -> PathBuf {
    data_dir().join("accounts")
}

pub fn icons_cache_dir() -> PathBuf {
    data_dir().join("icons")
}

pub fn try_logs_dir() -> Result<PathBuf> {
    Ok(try_data_dir()?.join("logs"))
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn clipboard_cache_dir() -> PathBuf {
    data_dir().join("clipboard-cache")
}

pub fn updates_dir() -> PathBuf {
    data_dir().join("updates")
}

pub fn p2p_restore_file() -> PathBuf {
    data_dir().join("p2p_restore.json")
}

pub fn mirror_nav_state_file() -> PathBuf {
    data_dir().join("mirror-nav.state")
}

pub fn ipc_endpoint_file() -> PathBuf {
    data_dir().join("daemon.ipc")
}

pub fn default_ipc_endpoint_file() -> Option<PathBuf> {
    try_default_data_dir().ok().map(|d| d.join("daemon.ipc"))
}

pub fn extension_state_dir() -> PathBuf {
    data_dir().join("extensions-state")
}

pub fn host_platform() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "windows-aarch64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-aarch64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else {
        std::env::consts::OS
    }
}

pub fn modules_dir() -> PathBuf {
    let base = data_dir().join("modules");
    // Isolate Windows ARM64 installed modules, rollback backups, staging temp,
    // and runtime caches from x64 installations sharing the same data root.
    if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        base.join("windows-aarch64")
    } else {
        base
    }
}

/// Architecture-isolated FFmpeg cache directory inside the active app data dir.
pub fn ffmpeg_cache_dir() -> PathBuf {
    data_dir().join("ffmpeg-cache").join(host_platform())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_temp(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "mhc-paths-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn resolves_default_mode_when_no_markers_present() {
        let root = mk_temp("default");
        let env = BootstrapEnv {
            exe_dir: Some(root.join("bin")),
            default_config_dir: root.join("def-cfg"),
            default_data_dir: root.join("def-data"),
            user_bootstrap_path: root.join("user-boot.json"),
            override_dir: None,
        };
        let res = resolve_storage_with(&env);
        assert_eq!(res.mode, StorageMode::Default);
        assert_eq!(res.bootstrap_source, BootstrapSource::OsDefault);
        assert_eq!(res.config_dir, root.join("def-cfg"));
        assert_eq!(res.data_dir, root.join("def-data"));
        assert_eq!(res.health, StorageHealth::Healthy);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn portable_flag_resolves_relative_to_exe_dir_and_survives_relocation() {
        let root = mk_temp("portable");
        let exe_a = root.join("app-location-A");
        fs::create_dir_all(&exe_a).unwrap();
        fs::write(exe_a.join(PORTABLE_FLAG_NAME), b"").unwrap();

        let env_a = BootstrapEnv {
            exe_dir: Some(exe_a.clone()),
            default_config_dir: root.join("def-cfg"),
            default_data_dir: root.join("def-data"),
            user_bootstrap_path: root.join("user-boot.json"),
            override_dir: None,
        };
        let res_a = resolve_storage_with(&env_a);
        assert_eq!(res_a.mode, StorageMode::Portable);
        assert_eq!(res_a.bootstrap_source, BootstrapSource::ExePortableFlag);
        assert_eq!(
            res_a.data_dir,
            exe_a.join(DEFAULT_PORTABLE_DIR_NAME).join("data")
        );
        assert_eq!(res_a.health, StorageHealth::Healthy);

        // Simulate relocating the portable program directory.
        let exe_b = root.join("moved 中文 位置");
        fs::rename(&exe_a, &exe_b).unwrap();
        let env_b = BootstrapEnv {
            exe_dir: Some(exe_b.clone()),
            ..env_a
        };
        let res_b = resolve_storage_with(&env_b);
        assert_eq!(res_b.mode, StorageMode::Portable);
        assert_eq!(
            res_b.data_dir,
            exe_b.join(DEFAULT_PORTABLE_DIR_NAME).join("data")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolution_priority_override_gt_exe_bootstrap_gt_flag_gt_user_custom_gt_default() {
        let root = mk_temp("priority");
        let exe = root.join("exe");
        let custom = root.join("自定义 目录");
        let cli_ov = root.join("cli-override");
        fs::create_dir_all(&exe).unwrap();
        fs::create_dir_all(&custom).unwrap();
        fs::create_dir_all(&cli_ov).unwrap();

        let user_boot = root.join("user-boot.json");
        fs::write(
            &user_boot,
            serde_json::to_vec(&StorageBootstrapConfig::custom(custom.clone())).unwrap(),
        )
        .unwrap();

        // 1. User bootstrap wins over OS default
        let env = BootstrapEnv {
            exe_dir: Some(exe.clone()),
            default_config_dir: root.join("def-cfg"),
            default_data_dir: root.join("def-data"),
            user_bootstrap_path: user_boot.clone(),
            override_dir: None,
        };
        assert_eq!(
            resolve_storage_with(&env).bootstrap_source,
            BootstrapSource::UserBootstrapFile
        );
        assert_eq!(resolve_storage_with(&env).data_dir, custom.join("data"));

        // 2. portable.flag beats user bootstrap
        fs::write(exe.join(PORTABLE_FLAG_NAME), b"").unwrap();
        assert_eq!(
            resolve_storage_with(&env).bootstrap_source,
            BootstrapSource::ExePortableFlag
        );

        // 3. exe storage-bootstrap.json beats portable.flag
        fs::write(
            exe.join(BOOTSTRAP_FILE_NAME),
            serde_json::to_vec(&StorageBootstrapConfig::portable("custom-portable")).unwrap(),
        )
        .unwrap();
        let res_exe = resolve_storage_with(&env);
        assert_eq!(res_exe.bootstrap_source, BootstrapSource::ExeBootstrapFile);
        assert_eq!(res_exe.data_dir, exe.join("custom-portable").join("data"));

        // 4. CLI / env override beats everything
        let env_ov = BootstrapEnv {
            override_dir: Some(cli_ov.clone()),
            ..env
        };
        let res_ov = resolve_storage_with(&env_ov);
        assert_eq!(res_ov.bootstrap_source, BootstrapSource::CliOrEnvOverride);
        assert_eq!(res_ov.data_dir, cli_ov.join("data"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unavailable_custom_target_preserves_bootstrap_and_reports_unhealthy() {
        let root = mk_temp("unavail");
        let missing = root.join("unplugged-drive-folder");
        let user_boot = root.join("user-boot.json");
        let boot_bytes =
            serde_json::to_vec(&StorageBootstrapConfig::custom(missing.clone())).unwrap();
        fs::write(&user_boot, &boot_bytes).unwrap();

        let env = BootstrapEnv {
            exe_dir: Some(root.join("exe")),
            default_config_dir: root.join("def-cfg"),
            default_data_dir: root.join("def-data"),
            user_bootstrap_path: user_boot.clone(),
            override_dir: None,
        };
        let res = resolve_storage_with(&env);
        assert_eq!(res.mode, StorageMode::Custom);
        assert!(res.is_unavailable());
        assert_eq!(fs::read(&user_boot).unwrap(), boot_bytes);
        assert!(!root.join("def-data").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn portable_relative_dir_rejects_traversal() {
        assert!(is_safe_relative_portable_dir("portable-data"));
        assert!(is_safe_relative_portable_dir("data/便携"));
        assert!(!is_safe_relative_portable_dir(""));
        assert!(!is_safe_relative_portable_dir("../escape"));
        assert!(!is_safe_relative_portable_dir("a/../b"));
        #[cfg(target_os = "windows")]
        assert!(!is_safe_relative_portable_dir(r"C:\abs"));
        #[cfg(unix)]
        assert!(!is_safe_relative_portable_dir("/abs"));
    }
}
