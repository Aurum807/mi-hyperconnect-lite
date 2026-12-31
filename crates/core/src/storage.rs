//! Safe storage-mode switching, path/security validation, atomic cross-volume
//! data migration, SHA-256 verification, rollback, and crash recovery.
use crate::{
    Result,
    common::{epoch_secs, write_private_file_sync},
    paths::{
        BOOTSTRAP_FILE_NAME, PORTABLE_FLAG_NAME, PORTABLE_TXT_NAME, STORAGE_MARKER_FILE_NAME,
        StorageBootstrapConfig, StorageMode, default_portable_dir_name,
        is_safe_relative_portable_dir,
    },
};
use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

pub const MIGRATION_JOURNAL_FILE_NAME: &str = "storage-migration.journal.json";
pub const STORAGE_MARKER_APP: &str = "mi-hyperconnect-lite";
pub const STORAGE_MARKER_SCHEMA_VERSION: u32 = 1;
const MIN_SAFETY_MARGIN_BYTES: u64 = 8 * 1024 * 1024;
const CROSS_VOLUME_MARGIN_FLOOR_BYTES: u64 = 16 * 1024 * 1024;

/// Behavior when a non-empty migration target already contains app data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Refuse to proceed if the target directory contains any files (default).
    #[default]
    Fail,
    /// Switch to an existing valid Mi HyperConnect directory without overwriting it.
    UseExisting,
    /// Back up an existing Mi HyperConnect directory inside the target before replacing it.
    ReplaceWithBackup,
}

/// Ownership marker written at `<target_root>/.mi-hc-storage.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageOwnershipMarker {
    pub app: String,
    pub version: String,
    pub schema_version: u32,
    pub created_at_secs: u64,
}

impl StorageOwnershipMarker {
    pub fn current() -> Self {
        Self {
            app: STORAGE_MARKER_APP.to_owned(),
            version: crate::APP_VERSION.to_owned(),
            schema_version: STORAGE_MARKER_SCHEMA_VERSION,
            created_at_secs: epoch_secs(),
        }
    }

    pub fn is_valid_app_marker(&self) -> bool {
        self.app == STORAGE_MARKER_APP && self.schema_version >= 1
    }
}

/// Security / filesystem characteristics reported for a storage target path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSecurityReport {
    pub is_network_share: bool,
    pub is_removable_drive: bool,
    pub is_public_shared_dir: bool,
    pub warnings: Vec<String>,
}

/// Manifest entry recorded for each copied persistent file during migration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedFileEntry {
    /// Relative path using `/` separators under the staging/target root (e.g. `data/accounts/index.json`).
    pub rel_path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStage {
    Copying,
    Verified,
    Committed,
    CleaningSource,
    RolledBack,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BootstrapBackup {
    pub path: PathBuf,
    pub previous_bytes: Option<Vec<u8>>,
}

/// Persistent transaction journal written before mutating target or bootstrap files.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MigrationJournal {
    pub tx_id: String,
    pub stage: MigrationStage,
    pub target_mode: StorageMode,
    pub source_config_dir: PathBuf,
    pub source_data_dir: PathBuf,
    pub target_root: PathBuf,
    #[serde(default)]
    pub target_config_dir: PathBuf,
    #[serde(default)]
    pub target_data_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub target_had_marker: bool,
    pub protected_receive_dir: Option<PathBuf>,
    pub delete_source_after_verify: bool,
    pub bootstrap_backups: Vec<BootstrapBackup>,
    pub portable_flag_backups: Vec<BootstrapBackup>,
    pub promoted_config_paths: Vec<PathBuf>,
    pub promoted_data_paths: Vec<PathBuf>,
    pub files: Vec<MigratedFileEntry>,
    pub created_at_secs: u64,
    #[serde(default)]
    pub owner_pid: Option<u32>,
}

impl MigrationJournal {
    fn effective_target_config_dir(&self) -> PathBuf {
        if self.target_config_dir.as_os_str().is_empty() {
            self.target_root.join("config")
        } else {
            self.target_config_dir.clone()
        }
    }

    fn effective_target_data_dir(&self) -> PathBuf {
        if self.target_data_dir.as_os_str().is_empty() {
            self.target_root.join("data")
        } else {
            self.target_data_dir.clone()
        }
    }
}

/// Parameters controlling a storage mode switch / migration.
#[derive(Clone, Debug)]
pub struct MigrationOptions {
    pub target_mode: StorageMode,
    pub source_config_dir: PathBuf,
    pub source_data_dir: PathBuf,
    pub target_root: PathBuf,
    /// Optional explicit destination for `config/` (defaults to `target_root/config`).
    /// Used for `StorageMode::Default` on Windows where config lives under `%APPDATA%`.
    pub target_config_dir: Option<PathBuf>,
    /// Optional explicit destination for `data/` (defaults to `target_root/data`).
    /// Used for `StorageMode::Default` on Windows where data lives under `%LOCALAPPDATA%`.
    pub target_data_dir: Option<PathBuf>,
    /// Absolute path of the user's received-files directory; strictly protected
    /// from being copied, moved, or deleted during migration.
    pub protected_receive_dir: Option<PathBuf>,
    /// Bootstrap file to write for the new mode (`storage-bootstrap.json`).
    pub bootstrap_write_path: PathBuf,
    /// Optional exe-beside `storage-bootstrap.json` to back up / clear when leaving Portable.
    pub exe_bootstrap_path: Option<PathBuf>,
    /// Optional exe-beside `portable.flag` / `portable.txt` paths to remove when leaving Portable.
    pub exe_portable_flags: Vec<PathBuf>,
    /// Optional user-level `storage-bootstrap.json` path to back up / clear when switching modes.
    pub user_bootstrap_path: Option<PathBuf>,
    /// Relative directory name when `target_mode == StorageMode::Portable`.
    pub portable_relative_dir: Option<String>,
    /// Path where `storage-migration.journal.json` is persisted (must survive restarts).
    pub journal_path: PathBuf,
    pub migrate_data: bool,
    pub delete_source_after_verify: bool,
    pub conflict_policy: ConflictPolicy,
}

impl MigrationOptions {
    pub fn resolved_target_config_dir(&self) -> PathBuf {
        self.target_config_dir
            .clone()
            .unwrap_or_else(|| self.target_root.join("config"))
    }

    pub fn resolved_target_data_dir(&self) -> PathBuf {
        self.target_data_dir
            .clone()
            .unwrap_or_else(|| self.target_root.join("data"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationOutcome {
    pub tx_id: String,
    pub target_root: PathBuf,
    pub target_mode: StorageMode,
    pub copied_files: usize,
    pub copied_bytes: u64,
    pub skipped_ephemeral: usize,
    pub used_existing: bool,
    pub warnings: Vec<String>,
}

/// Optional deterministic hook used by unit tests to inject faults (e.g., bit-flip
/// corruption or simulated crash) between transaction stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationFaultPoint {
    AfterCopyBeforeVerify,
    AfterPromoteBeforeCommit,
    AfterCommitBeforeReloadVerify,
}

/// Returns `true` when `meta` represents a symlink or Windows NTFS reparse point (junction).
pub fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(target_os = "windows"))]
    {
        meta.file_type().is_symlink()
    }
}

/// Checks whether a filename or relative path belongs to runtime/ephemeral state
/// that MUST NOT be migrated across locations or machines.
pub fn is_ephemeral_runtime_entry(rel_path: &Path) -> bool {
    for comp in rel_path.components() {
        let Component::Normal(os_name) = comp else {
            continue;
        };
        let name = os_name.to_string_lossy().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "daemon.ipc"
                | "clipboard-cache"
                | "mirror-nav.state"
                | "p2p_restore.json"
                | "received"
                | ".staging"
                | ".tmp"
                | BOOTSTRAP_FILE_NAME
                | MIGRATION_JOURNAL_FILE_NAME
                | STORAGE_MARKER_FILE_NAME
                | PORTABLE_FLAG_NAME
                | PORTABLE_TXT_NAME
        ) {
            return true;
        }
        if name.ends_with(".lock")
            || name.ends_with(".tmp")
            || name.ends_with(".part")
            || name.starts_with("update-info-")
            || name.starts_with(".mi-hc-migrate-")
        {
            return true;
        }
    }
    false
}

/// Checks whether a directory contains a valid Mi HyperConnect ownership marker
/// or recognizable app layout (`config/config.json` and/or `data/accounts`).
pub fn is_existing_app_storage_dir(dir: &Path) -> bool {
    let marker = dir.join(STORAGE_MARKER_FILE_NAME);
    if marker.is_file()
        && fs::read(&marker)
            .ok()
            .and_then(|b| serde_json::from_slice::<StorageOwnershipMarker>(&b).ok())
            .is_some_and(|m| m.is_valid_app_marker())
    {
        return true;
    }
    let has_cfg = dir.join("config").join("config.json").is_file();
    let has_accounts = dir.join("data").join("accounts").is_dir();
    has_cfg && has_accounts
}

/// Checks if a path is syntactically a UNC / network path.
pub fn is_unc_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with(r"\\") || s.starts_with("//")
}

/// Checks if a path lies inside a common public/shared directory.
pub fn is_public_shared_path(path: &Path) -> bool {
    let normalized = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    normalized.starts_with(r"c:\users\public")
        || normalized.contains(r"\users\public\")
        || normalized.starts_with(r"/tmp/")
        || normalized.starts_with(r"/var/tmp/")
        || normalized.starts_with(r"/users/shared")
}

/// Inspects security and storage-media risks for a candidate directory.
pub fn inspect_storage_security(path: &Path) -> StorageSecurityReport {
    let mut report = StorageSecurityReport::default();
    if is_unc_network_path(path) {
        report.is_network_share = true;
        report
            .warnings
            .push("检测到网络共享/UNC 路径，已拒绝用于存放加密账号凭证与私钥。".into());
    }
    #[cfg(target_os = "windows")]
    if !report.is_network_share
        && let Some(root) = windows_drive_root(path)
    {
        match windows_drive_type(&root) {
            Some(DRIVE_REMOTE) => {
                report.is_network_share = true;
                report.warnings.push(
                    "检测到映射网络驱动器，出于凭据与锁安全性考虑已拒绝作为数据目录。".into(),
                );
            }
            Some(DRIVE_REMOVABLE) => {
                report.is_removable_drive = true;
                report.warnings.push(
                    "检测到移动存储设备：DPAPI 凭证绑定当前电脑与 Windows 用户，拔出磁盘后将无法读取账号状态；FAT32/exFAT 文件系统不支持 NTFS 权限保护，请勿存放于不受信任的共享环境。"
                        .into(),
                );
            }
            _ => {}
        }
    }
    if is_public_shared_path(path) {
        report.is_public_shared_dir = true;
        report.warnings.push(
            "检测到公共/共享目录：其他本机用户可能看到目录结构与日志，建议使用当前用户的私有目录。"
                .into(),
        );
    }
    report
}

#[cfg(target_os = "windows")]
const DRIVE_REMOVABLE: u32 = 2;
#[cfg(target_os = "windows")]
const DRIVE_REMOTE: u32 = 4;

#[cfg(target_os = "windows")]
fn windows_drive_root(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{}:\\", bytes[0].to_ascii_uppercase() as char));
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_drive_type(root: &str) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    let wide: Vec<u16> = std::ffi::OsStr::new(root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated UTF-16.
    let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
    (kind != 0 && kind != 1).then_some(kind)
}

/// Returns the root prefix of `path` (e.g. `C:\` on Windows) for cross-volume detection.
fn volume_key(path: &Path) -> String {
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = windows_drive_root(path) {
            return root.to_ascii_lowercase();
        }
        String::new()
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Queries free bytes available to the caller on `path` (or its nearest existing ancestor).
pub fn available_disk_space(path: &Path) -> Option<u64> {
    let probe = nearest_existing_ancestor(path)?;
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                directory_name: *const u16,
                free_bytes_available: *mut u64,
                total_number_of_bytes: *mut u64,
                total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = probe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_bytes: u64 = 0;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `free_bytes` is writable stack storage.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_bytes,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free_bytes)
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        #[repr(C)]
        struct StatVfs {
            f_bsize: libc_ulong,
            f_frsize: libc_ulong,
            f_blocks: u64,
            f_bfree: u64,
            f_bavail: u64,
            f_files: u64,
            f_ffree: u64,
            f_favail: u64,
            f_fsid: libc_ulong,
            f_flag: libc_ulong,
            f_namemax: libc_ulong,
            __f_spare: [i32; 6],
        }
        #[allow(non_camel_case_types)]
        type libc_ulong = usize;
        unsafe extern "C" {
            fn statvfs(path: *const core::ffi::c_char, buf: *mut StatVfs) -> core::ffi::c_int;
        }
        let c_path = CString::new(probe.as_os_str().as_bytes()).ok()?;
        let mut buf = core::mem::MaybeUninit::<StatVfs>::zeroed();
        // SAFETY: `c_path` is NUL-terminated and `buf` is valid writable memory.
        if unsafe { statvfs(c_path.as_ptr(), buf.as_mut_ptr()) } == 0 {
            // SAFETY: `statvfs` returned 0 and initialized `buf`.
            let st = unsafe { buf.assume_init() };
            Some(st.f_bavail.saturating_mul(st.f_frsize as u64))
        } else {
            None
        }
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = probe;
        None
    }
}

fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut cur = path.to_path_buf();
    loop {
        if cur.exists() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// Lexically normalizes a path (resolving `.` and `..`) without requiring it to exist.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    // Keep root/prefix unchanged
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

/// Canonicalizes `path` if it exists; otherwise canonicalizes its nearest
/// existing ancestor and appends the remaining lexical components so Windows
/// 8.3 short paths (e.g. `RUNNER~1`) match long paths for non-existent children.
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let normalized = normalize_lexical(path);
    if let Ok(canon) = fs::canonicalize(&normalized) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = normalized.as_path();
    while let Some(name) = cur.file_name() {
        tail.push(name);
        let Some(parent) = cur.parent() else {
            break;
        };
        if let Ok(mut canon) = fs::canonicalize(parent) {
            for seg in tail.into_iter().rev() {
                canon.push(seg);
            }
            return canon;
        }
        cur = parent;
    }
    normalized
}

fn path_eq_platform(a: &Path, b: &Path) -> bool {
    let ca = canonicalize_best_effort(a);
    let cb = canonicalize_best_effort(b);
    if cfg!(windows) {
        strip_win_verbatim(&ca).eq_ignore_ascii_case(&strip_win_verbatim(&cb))
    } else {
        ca == cb
    }
}

fn strip_win_verbatim(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let stripped = s
        .strip_prefix(r"\\?\UNC\")
        .map(|r| format!(r"\\{r}"))
        .or_else(|| s.strip_prefix(r"\\?\").map(ToOwned::to_owned))
        .unwrap_or(s);
    stripped.trim_end_matches('\\').to_owned()
}

/// Returns `true` if `candidate` equals `base` or lies strictly inside `base`.
pub fn is_same_or_descendant(candidate: &Path, base: &Path) -> bool {
    let nc = canonicalize_best_effort(candidate);
    let nb = canonicalize_best_effort(base);
    if cfg!(windows) {
        let sc = strip_win_verbatim(&nc).to_ascii_lowercase();
        let sb = strip_win_verbatim(&nb).to_ascii_lowercase();
        if sb.is_empty() {
            return false;
        }
        sc == sb || sc.starts_with(&format!("{sb}\\"))
    } else {
        nc == nb || nc.starts_with(&nb)
    }
}

/// Returns `true` if `target` overlaps with `source` (equal, ancestor, or descendant).
pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    is_same_or_descendant(a, b) || is_same_or_descendant(b, a)
}

/// Checks that no existing component in `path` (from `path` upward to its first existing ancestor)
/// is a symlink or NTFS junction/reparse point.
fn ensure_no_reparse_in_chain(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                ensure!(
                    !is_symlink_or_reparse(&meta),
                    "目标路径或其父目录包含符号链接/联接点，已拒绝：{}",
                    ancestor.display()
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("无法检查目标路径属性：{}", ancestor.display()));
            }
        }
    }
    Ok(())
}

/// Computes the total byte size of persistent (non-ephemeral, non-symlink, non-protected)
/// files inside `source_root`.
pub fn measure_persistent_dir(
    source_root: &Path,
    protected_receive_dir: Option<&Path>,
) -> Result<(usize, u64, usize)> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut skipped = 0usize;
    if !source_root.is_dir() {
        return Ok((0, 0, 0));
    }
    walk_persistent_files(
        source_root,
        source_root,
        protected_receive_dir,
        &mut |_, meta| {
            files += 1;
            bytes = bytes.saturating_add(meta.len());
            Ok(())
        },
        &mut skipped,
    )?;
    Ok((files, bytes, skipped))
}

fn walk_persistent_files<F>(
    root: &Path,
    current: &Path,
    protected_receive_dir: Option<&Path>,
    on_file: &mut F,
    skipped: &mut usize,
) -> Result<()>
where
    F: FnMut(&Path, &fs::Metadata) -> Result<()>,
{
    let root_meta = fs::symlink_metadata(current)?;
    if is_symlink_or_reparse(&root_meta) {
        *skipped += 1;
        return Ok(());
    }
    let entries =
        fs::read_dir(current).with_context(|| format!("读取源目录失败：{}", current.display()))?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if let Some(protected) = protected_receive_dir
            && is_same_or_descendant(&path, protected)
        {
            *skipped += 1;
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if is_ephemeral_runtime_entry(rel) {
            *skipped += 1;
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            *skipped += 1;
            continue;
        }
        if meta.is_dir() {
            walk_persistent_files(root, &path, protected_receive_dir, on_file, skipped)?;
        } else if meta.is_file() {
            on_file(rel, &meta)?;
        } else {
            *skipped += 1;
        }
    }
    Ok(())
}

/// Validates a target storage root before creating staging files or modifying bootstrap pointers.
pub fn validate_migration_target(opts: &MigrationOptions) -> Result<StorageSecurityReport> {
    let raw = opts.target_root.to_string_lossy();
    ensure!(
        !raw.trim().is_empty() && !raw.contains('\0'),
        "目标数据目录不能为空或包含非法字符"
    );
    ensure!(
        opts.target_root.is_absolute(),
        "目标数据目录必须为绝对路径：{}",
        opts.target_root.display()
    );
    if opts.target_mode == StorageMode::Portable
        && let Some(ref rel) = opts.portable_relative_dir
    {
        ensure!(
            is_safe_relative_portable_dir(rel),
            "便携数据目录相对路径不安全：{rel}"
        );
    }

    // Verify drive / root exists (catches unplugged USB drives or missing drive letters).
    #[cfg(target_os = "windows")]
    if let Some(root) = windows_drive_root(&opts.target_root) {
        ensure!(
            Path::new(&root).exists(),
            "目标磁盘或卷不存在（可能已拔出）：{root}"
        );
    }

    let security = inspect_storage_security(&opts.target_root);
    ensure!(
        !security.is_network_share,
        "{}",
        security
            .warnings
            .first()
            .cloned()
            .unwrap_or_else(|| "不支持网络共享目录作为数据目录".into())
    );

    ensure_no_reparse_in_chain(&opts.target_root)?;

    // Reject target overlapping source config/data directories (anti-recursion).
    let target_cfg = opts.resolved_target_config_dir();
    let target_data = opts.resolved_target_data_dir();
    ensure!(
        !path_eq_platform(&target_data, &opts.source_data_dir)
            && !path_eq_platform(&target_cfg, &opts.source_config_dir)
            && !paths_overlap(&target_data, &opts.source_data_dir)
            && !paths_overlap(&target_cfg, &opts.source_config_dir)
            && (opts.target_mode == StorageMode::Default
                || (!paths_overlap(&opts.target_root, &opts.source_data_dir)
                    && !paths_overlap(&opts.target_root, &opts.source_config_dir))),
        "目标目录不能与当前配置或数据目录相同，也不能互为父子目录"
    );
    if opts.target_mode == StorageMode::Default {
        ensure_no_reparse_in_chain(&target_cfg)?;
        ensure_no_reparse_in_chain(&target_data)?;
    }

    // Protect user's received files directory.
    if let Some(ref recv) = opts.protected_receive_dir {
        ensure!(
            !path_eq_platform(&opts.target_root, recv)
                && !path_eq_platform(&target_data, recv)
                && !path_eq_platform(&target_cfg, recv),
            "目标应用数据目录不能与接收文件目录相同，请分开存放"
        );
    }

    // Existing target conflict inspection.
    // Returning to StorageMode::Default allows reusing/replacing existing OS default dirs.
    let target_exists = opts.target_root.exists();
    if opts.target_mode != StorageMode::Default && target_exists {
        let meta = fs::symlink_metadata(&opts.target_root)?;
        ensure!(
            meta.is_dir() && !is_symlink_or_reparse(&meta),
            "目标路径不是常规目录：{}",
            opts.target_root.display()
        );
        let non_empty = fs::read_dir(&opts.target_root)?.next().is_some();
        if non_empty {
            let is_ours = is_existing_app_storage_dir(&opts.target_root);
            if !is_ours {
                bail!(
                    "目标目录非空且包含其他用户文件，为防止覆盖已拒绝：{}",
                    opts.target_root.display()
                );
            }
            if opts.conflict_policy == ConflictPolicy::Fail {
                bail!(
                    "目标目录已存在小米互联轻量版数据，请选择「使用已有数据」或「备份并替换」：{}",
                    opts.target_root.display()
                );
            }
        }
    }

    // Ensure writability by probing inside the nearest existing directory (or target itself).
    let probe_parent = if target_exists {
        opts.target_root.clone()
    } else {
        nearest_existing_ancestor(&opts.target_root)
            .with_context(|| format!("无法访问目标目录所在路径：{}", opts.target_root.display()))?
    };
    probe_dir_writable(&probe_parent)?;

    // Check available disk space when migrating data.
    if opts.migrate_data {
        let (_, cfg_bytes, _) = measure_persistent_dir(
            &opts.source_config_dir,
            opts.protected_receive_dir.as_deref(),
        )?;
        let (_, data_bytes, _) =
            measure_persistent_dir(&opts.source_data_dir, opts.protected_receive_dir.as_deref())?;
        let required = cfg_bytes.saturating_add(data_bytes);
        let cross_volume = volume_key(&opts.source_data_dir) != volume_key(&opts.target_root);
        let margin = if cross_volume {
            CROSS_VOLUME_MARGIN_FLOOR_BYTES.max(required / 10)
        } else {
            MIN_SAFETY_MARGIN_BYTES
        };
        if let Some(free) = available_disk_space(&probe_parent) {
            let needed = required.saturating_add(margin);
            ensure!(
                free >= needed,
                "目标磁盘剩余空间不足（需要约 {} MB，可用约 {} MB）",
                needed.div_ceil(1024 * 1024),
                free / (1024 * 1024)
            );
        }
    }

    Ok(security)
}

fn probe_dir_writable(dir: &Path) -> Result<()> {
    let probe = dir.join(format!(
        ".mi-hc-storage-probe-{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        f.write_all(b"probe")?;
        f.flush()?;
        Ok(())
    })();
    let _ = fs::remove_file(&probe);
    res.with_context(|| format!("目标目录不可写：{}", dir.display()))
}

fn sha256_file_hex(path: &Path) -> Result<(u64, String)> {
    let mut f =
        fs::File::open(path).with_context(|| format!("打开文件失败：{}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Copies a single file byte-for-byte preserving DPAPI ciphertext untouched and
/// applying private permissions on sensitive config/account files.
fn copy_file_with_hash(src: &Path, dst: &Path, is_private: bool) -> Result<(u64, String)> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut reader = fs::File::open(src)?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    if is_private {
        let mut data = Vec::new();
        reader.read_to_end(&mut data)?;
        total = data.len() as u64;
        hasher.update(&data);
        write_private_file_sync(dst, &data)?;
    } else {
        let tmp = dst.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
        let res = (|| -> Result<()> {
            let mut writer = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total = total.saturating_add(n as u64);
                hasher.update(&buf[..n]);
                writer.write_all(&buf[..n])?;
            }
            writer.sync_all()?;
            drop(writer);
            fs::rename(&tmp, dst)?;
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res?;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

fn is_sensitive_rel_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower.starts_with("config/") || lower.starts_with("data/accounts/")
}

fn read_backup(path: &Path) -> BootstrapBackup {
    let previous_bytes = fs::read(path).ok();
    BootstrapBackup {
        path: path.to_path_buf(),
        previous_bytes,
    }
}

fn restore_backups(backups: &[BootstrapBackup]) {
    for b in backups {
        match &b.previous_bytes {
            Some(bytes) => {
                let _ = write_private_file_sync(&b.path, bytes);
            }
            None => {
                let _ = fs::remove_file(&b.path);
            }
        }
    }
}

fn write_journal(path: &Path, journal: &MigrationJournal) -> Result<()> {
    let json = serde_json::to_vec_pretty(journal)?;
    write_private_file_sync(path, &json)
}

fn write_ownership_marker(target_root: &Path) -> Result<()> {
    let marker = StorageOwnershipMarker::current();
    let json = serde_json::to_vec_pretty(&marker)?;
    write_private_file_sync(&target_root.join(STORAGE_MARKER_FILE_NAME), &json)
}

fn verify_copied_manifest(
    target_config_dir: &Path,
    target_data_dir: &Path,
    files: &[MigratedFileEntry],
) -> Result<()> {
    for entry in files {
        let (base, rel) = if let Some(r) = entry.rel_path.strip_prefix("config/") {
            (target_config_dir, r)
        } else if let Some(r) = entry.rel_path.strip_prefix("data/") {
            (target_data_dir, r)
        } else {
            (target_data_dir, entry.rel_path.as_str())
        };
        let p = base.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        ensure!(p.is_file(), "校验失败，目标缺少文件：{}", entry.rel_path);
        let (actual_size, actual_sha) = sha256_file_hex(&p)?;
        ensure!(
            actual_size == entry.size_bytes && actual_sha == entry.sha256,
            "校验失败，文件完整性不匹配：{}",
            entry.rel_path
        );
    }
    let cfg_path = target_config_dir.join("config.json");
    if cfg_path.is_file() {
        let raw = fs::read(&cfg_path)?;
        serde_json::from_slice::<serde_json::Value>(&raw).context("目标 config.json 解析失败")?;
    }
    let acc_idx = target_data_dir.join("accounts").join("index.json");
    if acc_idx.is_file() {
        let raw = fs::read(&acc_idx)?;
        serde_json::from_slice::<serde_json::Value>(&raw)
            .context("目标 accounts/index.json 解析失败")?;
    }
    Ok(())
}

fn move_dir_contents(src_dir: &Path, dst_dir: &Path, promoted: &mut Vec<PathBuf>) -> Result<()> {
    if !src_dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst_dir.join(entry.file_name());
        if to.exists() {
            if to.is_dir() && from.is_dir() {
                move_dir_contents(&from, &to, promoted)?;
                let _ = fs::remove_dir(&from);
                continue;
            }
            if to.is_dir() {
                fs::remove_dir_all(&to)?;
            } else {
                fs::remove_file(&to)?;
            }
        }
        fs::rename(&from, &to)?;
        promoted.push(to);
    }
    Ok(())
}

fn cleanup_source_persistent(
    source_root: &Path,
    protected_receive_dir: Option<&Path>,
    copied_rel_prefix: &str,
    copied_rels: &BTreeSet<String>,
) {
    if !source_root.is_dir() {
        return;
    }
    let mut dirs_to_try_remove = Vec::new();
    cleanup_source_walk(
        source_root,
        source_root,
        protected_receive_dir,
        copied_rel_prefix,
        copied_rels,
        &mut dirs_to_try_remove,
    );
    // Remove empty subdirs deepest-first (never removes non-empty dirs or protected dirs).
    dirs_to_try_remove.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs_to_try_remove {
        if let Some(protected) = protected_receive_dir
            && is_same_or_descendant(&dir, protected)
        {
            continue;
        }
        let _ = fs::remove_dir(&dir);
    }
}

fn cleanup_source_walk(
    root: &Path,
    current: &Path,
    protected_receive_dir: Option<&Path>,
    prefix: &str,
    copied_rels: &BTreeSet<String>,
    empty_dirs: &mut Vec<PathBuf>,
) {
    let Ok(meta) = fs::symlink_metadata(current) else {
        return;
    };
    if is_symlink_or_reparse(&meta) {
        return;
    }
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(protected) = protected_receive_dir
            && is_same_or_descendant(&path, protected)
        {
            continue;
        }
        let Ok(m) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse(&m) {
            continue;
        }
        if m.is_dir() {
            cleanup_source_walk(
                root,
                &path,
                protected_receive_dir,
                prefix,
                copied_rels,
                empty_dirs,
            );
            empty_dirs.push(path);
        } else if m.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            if is_ephemeral_runtime_entry(rel) {
                continue;
            }
            let key = format!("{prefix}/{}", rel_to_slash(rel));
            if copied_rels.contains(&key) {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn rel_to_slash(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn commit_bootstrap(opts: &MigrationOptions) -> Result<()> {
    // Clear opposite-scope bootstrap/flag files so priority stays unambiguous.
    for flag in &opts.exe_portable_flags {
        if flag.exists() {
            let _ = fs::remove_file(flag);
        }
    }
    match opts.target_mode {
        StorageMode::Default => {
            if let Some(ref p) = opts.exe_bootstrap_path
                && p.exists()
            {
                let _ = fs::remove_file(p);
            }
            if let Some(ref p) = opts.user_bootstrap_path
                && p.exists()
            {
                let _ = fs::remove_file(p);
            }
            Ok(())
        }
        StorageMode::Portable => {
            if let Some(ref p) = opts.user_bootstrap_path
                && p.exists()
            {
                let _ = fs::remove_file(p);
            }
            let rel = opts
                .portable_relative_dir
                .clone()
                .unwrap_or_else(|| default_portable_dir_name().to_owned());
            ensure!(
                is_safe_relative_portable_dir(&rel),
                "便携数据目录相对路径不安全：{rel}"
            );
            let cfg = StorageBootstrapConfig::portable(rel);
            let json = serde_json::to_vec_pretty(&cfg)?;
            write_private_file_sync(&opts.bootstrap_write_path, &json)
        }
        StorageMode::Custom => {
            if let Some(ref p) = opts.exe_bootstrap_path
                && p.exists()
            {
                let _ = fs::remove_file(p);
            }
            let cfg = StorageBootstrapConfig::custom(opts.target_root.clone());
            let json = serde_json::to_vec_pretty(&cfg)?;
            write_private_file_sync(&opts.bootstrap_write_path, &json)
        }
    }
}

/// Returns the dedicated cross-process lock file path paired with `journal_path`.
/// Ends with `.lock` so `is_ephemeral_runtime_entry` always excludes it from migrations.
pub fn migration_lock_path(journal_path: &Path) -> PathBuf {
    let mut name = journal_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from(MIGRATION_JOURNAL_FILE_NAME));
    name.push(".lock");
    match journal_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

struct MigrationLockGuard {
    // Keep the file handle open for the entire migration/recovery scope; the OS
    // kernel releases the exclusive lock automatically on close or process crash,
    // avoiding unlink/recreate races and stale-lock deadlocks.
    _file: fs::File,
}

enum MigrationLockOutcome {
    Acquired(MigrationLockGuard),
    Busy,
    Error(std::io::Error),
}

fn try_acquire_migration_lock(journal_path: &Path) -> MigrationLockOutcome {
    let lock_path = migration_lock_path(journal_path);
    if let Some(parent) = lock_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = crate::common::ensure_private_dir_sync(parent)
    {
        return MigrationLockOutcome::Error(std::io::Error::other(err));
    }
    if let Ok(meta) = fs::symlink_metadata(&lock_path)
        && (is_symlink_or_reparse(&meta) || meta.is_dir())
    {
        return MigrationLockOutcome::Error(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "migration lock path is not a regular file: {}",
                lock_path.display()
            ),
        ));
    }

    #[cfg(target_os = "windows")]
    let mut file = {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};

        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
        const ERROR_SHARING_VIOLATION: u32 = 32;
        const ERROR_LOCK_VIOLATION: u32 = 33;

        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            h_event: isize,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LockFileEx(
                h_file: isize,
                dw_flags: u32,
                dw_reserved: u32,
                n_number_of_bytes_to_lock_low: u32,
                n_number_of_bytes_to_lock_high: u32,
                lp_overlapped: *mut Overlapped,
            ) -> i32;
            fn GetLastError() -> u32;
        }

        let file = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(err) => {
                if matches!(
                    err.raw_os_error(),
                    Some(x) if x == ERROR_SHARING_VIOLATION as i32 || x == ERROR_LOCK_VIOLATION as i32
                ) {
                    return MigrationLockOutcome::Busy;
                }
                return MigrationLockOutcome::Error(err);
            }
        };

        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: 0,
        };
        // SAFETY: `file.as_raw_handle()` is a valid open file handle owned by `file`,
        // and `overlapped` is a properly aligned, zero-initialized `OVERLAPPED` struct
        // matching the Win32 layout on both x64 and ARM64.
        let locked = unsafe {
            LockFileEx(
                file.as_raw_handle() as isize,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        if locked == 0 {
            // SAFETY: `GetLastError` takes no arguments and reads the calling thread's error code.
            let code = unsafe { GetLastError() };
            if code == ERROR_LOCK_VIOLATION || code == ERROR_SHARING_VIOLATION {
                return MigrationLockOutcome::Busy;
            }
            return MigrationLockOutcome::Error(std::io::Error::from_raw_os_error(code as i32));
        }
        file
    };

    #[cfg(not(target_os = "windows"))]
    let mut file = {
        use std::os::unix::{fs::OpenOptionsExt, io::AsRawFd};

        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;

        unsafe extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }

        let mut opts = fs::OpenOptions::new();
        opts.read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600);
        #[cfg(target_os = "linux")]
        {
            #[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
            const OPEN_FLAGS: i32 = 0o100000 | 0o2000000; // O_NOFOLLOW | O_CLOEXEC
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            const OPEN_FLAGS: i32 = 0o400000 | 0o2000000; // O_NOFOLLOW | O_CLOEXEC
            #[cfg(any(
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "x86_64",
            ))]
            opts.custom_flags(OPEN_FLAGS);
        }
        let file = match opts.open(&lock_path) {
            Ok(f) => f,
            Err(err) => return MigrationLockOutcome::Error(err),
        };
        // SAFETY: `file.as_raw_fd()` is an open descriptor owned by `file` for the duration of the call.
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                return MigrationLockOutcome::Busy;
            }
            return MigrationLockOutcome::Error(err);
        }
        file
    };

    // Write owner PID only after holding the exclusive lock so concurrent callers
    // never race on truncating the lock file.
    use std::io::{Seek, SeekFrom};
    let _ = file.set_len(0);
    let _ = file.seek(SeekFrom::Start(0));
    let _ = writeln!(file, "{}", std::process::id());
    let _ = file.flush();

    MigrationLockOutcome::Acquired(MigrationLockGuard { _file: file })
}

/// Runs the atomic, crash-recoverable migration transaction using explicit paths.
///
/// Pass `fault_hook` only in tests to inject corruption or simulated crashes at
/// exact stage boundaries.
pub fn migrate_storage_with<F>(
    opts: &MigrationOptions,
    mut fault_hook: F,
) -> Result<MigrationOutcome>
where
    F: FnMut(MigrationFaultPoint, &MigrationJournal) -> Result<()>,
{
    let security = validate_migration_target(opts)?;
    let _migration_lock = match try_acquire_migration_lock(&opts.journal_path) {
        MigrationLockOutcome::Acquired(guard) => guard,
        MigrationLockOutcome::Busy => {
            bail!("已有另一个进程正在执行数据目录迁移，请等待当前迁移完成后重试");
        }
        MigrationLockOutcome::Error(err) => {
            return Err(err).context("获取数据目录迁移锁失败");
        }
    };

    // Gather bootstrap backups before mutating anything.
    let mut bootstrap_backups = Vec::new();
    let mut seen_paths = BTreeSet::new();
    for p in [
        Some(&opts.bootstrap_write_path),
        opts.exe_bootstrap_path.as_ref(),
        opts.user_bootstrap_path.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if seen_paths.insert(p.clone()) {
            bootstrap_backups.push(read_backup(p));
        }
    }
    let portable_flag_backups: Vec<BootstrapBackup> = opts
        .exe_portable_flags
        .iter()
        .map(|p| read_backup(p))
        .collect();

    let tx_id = uuid::Uuid::new_v4().simple().to_string();
    let target_cfg_dir = opts.resolved_target_config_dir();
    let target_data_dir = opts.resolved_target_data_dir();
    let target_had_marker = opts.target_root.join(STORAGE_MARKER_FILE_NAME).is_file();
    let target_has_existing_app_data = (opts.target_root.is_dir()
        && is_existing_app_storage_dir(&opts.target_root))
        || (opts.target_mode == StorageMode::Default
            && (target_cfg_dir.join("config.json").is_file()
                || target_data_dir.join("accounts").is_dir()));

    // Special case: switch directly to an already-valid existing app directory.
    if target_has_existing_app_data && opts.conflict_policy == ConflictPolicy::UseExisting {
        let mut journal = MigrationJournal {
            tx_id: tx_id.clone(),
            stage: MigrationStage::Committed,
            target_mode: opts.target_mode,
            source_config_dir: opts.source_config_dir.clone(),
            source_data_dir: opts.source_data_dir.clone(),
            target_root: opts.target_root.clone(),
            target_config_dir: target_cfg_dir.clone(),
            target_data_dir: target_data_dir.clone(),
            staging_dir: opts
                .target_root
                .join(format!(".mi-hc-migrate-staging-{tx_id}")),
            target_had_marker,
            protected_receive_dir: opts.protected_receive_dir.clone(),
            delete_source_after_verify: false,
            bootstrap_backups,
            portable_flag_backups,
            promoted_config_paths: Vec::new(),
            promoted_data_paths: Vec::new(),
            files: Vec::new(),
            created_at_secs: epoch_secs(),
            owner_pid: Some(std::process::id()),
        };
        write_journal(&opts.journal_path, &journal)?;
        if let Err(err) = commit_bootstrap(opts) {
            restore_backups(&journal.bootstrap_backups);
            restore_backups(&journal.portable_flag_backups);
            journal.stage = MigrationStage::RolledBack;
            let _ = write_journal(&opts.journal_path, &journal);
            return Err(err);
        }
        let _ = fs::remove_file(&opts.journal_path);
        return Ok(MigrationOutcome {
            tx_id,
            target_root: opts.target_root.clone(),
            target_mode: opts.target_mode,
            copied_files: 0,
            copied_bytes: 0,
            skipped_ephemeral: 0,
            used_existing: true,
            warnings: security.warnings,
        });
    }

    // Standard path (empty target, new target, or ReplaceWithBackup).
    fs::create_dir_all(&opts.target_root)
        .with_context(|| format!("创建目标目录失败：{}", opts.target_root.display()))?;
    let staging_dir = opts
        .target_root
        .join(format!(".mi-hc-migrate-staging-{tx_id}"));
    let mut journal = MigrationJournal {
        tx_id: tx_id.clone(),
        stage: MigrationStage::Copying,
        target_mode: opts.target_mode,
        source_config_dir: opts.source_config_dir.clone(),
        source_data_dir: opts.source_data_dir.clone(),
        target_root: opts.target_root.clone(),
        target_config_dir: target_cfg_dir.clone(),
        target_data_dir: target_data_dir.clone(),
        staging_dir: staging_dir.clone(),
        target_had_marker,
        protected_receive_dir: opts.protected_receive_dir.clone(),
        delete_source_after_verify: opts.delete_source_after_verify,
        bootstrap_backups,
        portable_flag_backups,
        promoted_config_paths: Vec::new(),
        promoted_data_paths: Vec::new(),
        files: Vec::new(),
        created_at_secs: epoch_secs(),
        owner_pid: Some(std::process::id()),
    };
    write_journal(&opts.journal_path, &journal)?;

    // Stage 2: copy persistent config/ and data/ files into staging dir.
    let mut skipped_ephemeral = 0usize;
    let mut copied_bytes = 0u64;
    let copy_res: Result<()> = (|| {
        fs::create_dir_all(staging_dir.join("config"))?;
        fs::create_dir_all(staging_dir.join("data"))?;
        if opts.migrate_data {
            for (prefix, src_root) in [
                ("config", &opts.source_config_dir),
                ("data", &opts.source_data_dir),
            ] {
                if !src_root.is_dir() {
                    continue;
                }
                walk_persistent_files(
                    src_root,
                    src_root,
                    opts.protected_receive_dir.as_deref(),
                    &mut |rel, _meta| {
                        let rel_slash = format!("{prefix}/{}", rel_to_slash(rel));
                        let src_file = src_root.join(rel);
                        let dst_file = staging_dir.join(prefix).join(rel);
                        let (size, sha) = copy_file_with_hash(
                            &src_file,
                            &dst_file,
                            is_sensitive_rel_path(&rel_slash),
                        )?;
                        copied_bytes = copied_bytes.saturating_add(size);
                        journal.files.push(MigratedFileEntry {
                            rel_path: rel_slash,
                            size_bytes: size,
                            sha256: sha,
                        });
                        Ok(())
                    },
                    &mut skipped_ephemeral,
                )?;
            }
        }
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&staging_dir);
        journal.stage = MigrationStage::RolledBack;
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err).context("复制数据到临时目录失败，已回滚（原数据未受影响）");
    }

    // Update journal with exact copied file manifest before verification.
    if let Err(err) = write_journal(&opts.journal_path, &journal) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    if let Err(err) = fault_hook(MigrationFaultPoint::AfterCopyBeforeVerify, &journal) {
        let _ = fs::remove_dir_all(&staging_dir);
        journal.stage = MigrationStage::RolledBack;
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err);
    }

    // Stage 3: Verify SHA-256 integrity & JSON validity inside staging.
    if let Err(err) = verify_copied_manifest(
        &staging_dir.join("config"),
        &staging_dir.join("data"),
        &journal.files,
    ) {
        let _ = fs::remove_dir_all(&staging_dir);
        journal.stage = MigrationStage::RolledBack;
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err).context("新目录数据完整性校验失败，已放弃切换并保留原数据");
    }

    // Stage 4: Promote staging contents into target config/data dirs (backing up existing app dirs if requested).
    let backup_dir = if target_has_existing_app_data
        && opts.conflict_policy == ConflictPolicy::ReplaceWithBackup
    {
        let b = opts
            .target_root
            .join(format!(".mi-hc-backup-{}", epoch_secs()));
        fs::create_dir_all(&b)?;
        if target_cfg_dir.exists() {
            fs::rename(&target_cfg_dir, b.join("config"))?;
        }
        if target_data_dir.exists() {
            fs::rename(&target_data_dir, b.join("data"))?;
        }
        Some(b)
    } else {
        None
    };

    let promote_res: Result<()> = (|| {
        move_dir_contents(
            &staging_dir.join("config"),
            &target_cfg_dir,
            &mut journal.promoted_config_paths,
        )?;
        move_dir_contents(
            &staging_dir.join("data"),
            &target_data_dir,
            &mut journal.promoted_data_paths,
        )?;
        let _ = fs::remove_dir_all(&staging_dir);
        if opts.target_mode != StorageMode::Default {
            write_ownership_marker(&opts.target_root)?;
        }
        Ok(())
    })();

    if let Err(err) = promote_res {
        for p in journal
            .promoted_config_paths
            .iter()
            .chain(&journal.promoted_data_paths)
        {
            if p.is_dir() {
                let _ = fs::remove_dir_all(p);
            } else {
                let _ = fs::remove_file(p);
            }
        }
        if !target_had_marker && opts.target_mode != StorageMode::Default {
            let _ = fs::remove_file(opts.target_root.join(STORAGE_MARKER_FILE_NAME));
        }
        if let Some(b) = backup_dir {
            let bc = b.join("config");
            if bc.exists() {
                let _ = fs::rename(&bc, &target_cfg_dir);
            }
            let bd = b.join("data");
            if bd.exists() {
                let _ = fs::rename(&bd, &target_data_dir);
            }
            let _ = fs::remove_dir_all(&b);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        journal.stage = MigrationStage::RolledBack;
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err).context("提交新目录文件失败，已恢复原状态");
    }

    journal.stage = MigrationStage::Verified;
    write_journal(&opts.journal_path, &journal)?;

    if let Err(err) = fault_hook(MigrationFaultPoint::AfterPromoteBeforeCommit, &journal) {
        rollback_promoted(&mut journal, backup_dir.as_deref());
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err);
    }

    // Stage 5: Commit bootstrap pointer atomically.
    if let Err(err) = commit_bootstrap(opts) {
        rollback_promoted(&mut journal, backup_dir.as_deref());
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err).context("写入存储路径引导配置失败，已回滚");
    }
    journal.stage = MigrationStage::Committed;
    write_journal(&opts.journal_path, &journal)?;

    if let Err(err) = fault_hook(MigrationFaultPoint::AfterCommitBeforeReloadVerify, &journal) {
        rollback_promoted(&mut journal, backup_dir.as_deref());
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err);
    }

    // Stage 6: Reload & verify directly from the committed target dirs.
    if let Err(err) = verify_copied_manifest(&target_cfg_dir, &target_data_dir, &journal.files) {
        rollback_promoted(&mut journal, backup_dir.as_deref());
        let _ = write_journal(&opts.journal_path, &journal);
        return Err(err).context("切换后二次读取校验失败，已自动回滚至原数据目录");
    }

    // Stage 7: ONLY after verification succeeds may we clean up migrated files in source.
    if opts.delete_source_after_verify && opts.migrate_data && !journal.files.is_empty() {
        journal.stage = MigrationStage::CleaningSource;
        let _ = write_journal(&opts.journal_path, &journal);
        let copied_set: BTreeSet<String> =
            journal.files.iter().map(|f| f.rel_path.clone()).collect();
        cleanup_source_persistent(
            &opts.source_config_dir,
            opts.protected_receive_dir.as_deref(),
            "config",
            &copied_set,
        );
        cleanup_source_persistent(
            &opts.source_data_dir,
            opts.protected_receive_dir.as_deref(),
            "data",
            &copied_set,
        );
    }

    journal.stage = MigrationStage::Completed;
    let _ = fs::remove_file(&opts.journal_path);

    Ok(MigrationOutcome {
        tx_id,
        target_root: opts.target_root.clone(),
        target_mode: opts.target_mode,
        copied_files: journal.files.len(),
        copied_bytes,
        skipped_ephemeral,
        used_existing: false,
        warnings: security.warnings,
    })
}

fn rollback_promoted(journal: &mut MigrationJournal, backup_dir: Option<&Path>) {
    restore_backups(&journal.bootstrap_backups);
    restore_backups(&journal.portable_flag_backups);
    for p in journal
        .promoted_config_paths
        .iter()
        .chain(&journal.promoted_data_paths)
    {
        if p.is_dir() {
            let _ = fs::remove_dir_all(p);
        } else {
            let _ = fs::remove_file(p);
        }
    }
    if !journal.target_had_marker && journal.target_mode != StorageMode::Default {
        let _ = fs::remove_file(journal.target_root.join(STORAGE_MARKER_FILE_NAME));
    }
    if let Some(b) = backup_dir {
        let bc = b.join("config");
        if bc.exists() {
            let _ = fs::rename(&bc, journal.effective_target_config_dir());
        }
        let bd = b.join("data");
        if bd.exists() {
            let _ = fs::rename(&bd, journal.effective_target_data_dir());
        }
        let _ = fs::remove_dir_all(b);
    }
    let _ = fs::remove_dir_all(&journal.staging_dir);
    journal.stage = MigrationStage::RolledBack;
}

/// Convenience wrapper for runtime storage mode switches with no fault injection.
pub fn migrate_storage(opts: &MigrationOptions) -> Result<MigrationOutcome> {
    migrate_storage_with(opts, |_, _| Ok(()))
}

/// Result of startup crash recovery for an interrupted migration journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryResult {
    NoJournal,
    ActiveMigrationInProgress,
    RolledBack,
    FinalizedCommitted,
    ClearedStale,
}

/// Inspects `journal_path` on startup and recovers consistently from crashes or
/// power loss at any stage of a previous migration transaction.
///
/// Acquires the dedicated cross-process migration lock non-blockingly before
/// inspecting or modifying the journal so a concurrently launched process never
/// mistakes an in-flight migration for a crashed one (M-02).
pub fn recover_interrupted_migration_in(journal_path: &Path) -> RecoveryResult {
    match fs::symlink_metadata(journal_path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return RecoveryResult::NoJournal;
        }
        Err(_) => return RecoveryResult::NoJournal,
    }
    let _migration_lock = match try_acquire_migration_lock(journal_path) {
        MigrationLockOutcome::Acquired(guard) => guard,
        MigrationLockOutcome::Busy => {
            tracing::info!(
                "storage migration lock is currently held by another process; skipping crash recovery"
            );
            return RecoveryResult::ActiveMigrationInProgress;
        }
        MigrationLockOutcome::Error(err) => {
            tracing::warn!(
                "failed acquiring storage migration lock ({err}); skipping crash recovery to avoid clobbering an active migration"
            );
            return RecoveryResult::ActiveMigrationInProgress;
        }
    };
    let raw = match fs::read(journal_path) {
        Ok(b) => b,
        Err(_) => return RecoveryResult::NoJournal,
    };
    let mut journal: MigrationJournal = match serde_json::from_slice(&raw) {
        Ok(j) => j,
        Err(_) => {
            let _ = fs::remove_file(journal_path);
            return RecoveryResult::ClearedStale;
        }
    };

    match journal.stage {
        MigrationStage::Completed | MigrationStage::RolledBack => {
            if journal.staging_dir.exists() {
                let _ = fs::remove_dir_all(&journal.staging_dir);
            }
            let _ = fs::remove_file(journal_path);
            RecoveryResult::ClearedStale
        }
        MigrationStage::Copying | MigrationStage::Verified => {
            rollback_promoted(&mut journal, None);
            let _ = fs::remove_file(journal_path);
            tracing::warn!(
                tx_id = %journal.tx_id,
                owner_pid = ?journal.owner_pid,
                "recovered interrupted storage migration by rolling back to previous location"
            );
            RecoveryResult::RolledBack
        }
        MigrationStage::Committed | MigrationStage::CleaningSource => {
            let tcfg = journal.effective_target_config_dir();
            let tdata = journal.effective_target_data_dir();
            let marker_ok = journal.target_mode == StorageMode::Default
                || journal.target_root.join(STORAGE_MARKER_FILE_NAME).is_file()
                || is_existing_app_storage_dir(&journal.target_root);
            let target_valid = journal.target_root.is_dir()
                && marker_ok
                && verify_copied_manifest(&tcfg, &tdata, &journal.files).is_ok();
            if target_valid {
                if journal.delete_source_after_verify && !journal.files.is_empty() {
                    let copied_set: BTreeSet<String> =
                        journal.files.iter().map(|f| f.rel_path.clone()).collect();
                    cleanup_source_persistent(
                        &journal.source_config_dir,
                        journal.protected_receive_dir.as_deref(),
                        "config",
                        &copied_set,
                    );
                    cleanup_source_persistent(
                        &journal.source_data_dir,
                        journal.protected_receive_dir.as_deref(),
                        "data",
                        &copied_set,
                    );
                }
                let _ = fs::remove_file(journal_path);
                tracing::info!(
                    tx_id = %journal.tx_id,
                    owner_pid = ?journal.owner_pid,
                    target = %journal.target_root.display(),
                    "finalized committed storage migration after restart"
                );
                RecoveryResult::FinalizedCommitted
            } else {
                rollback_promoted(&mut journal, None);
                let _ = fs::remove_file(journal_path);
                tracing::warn!(
                    tx_id = %journal.tx_id,
                    owner_pid = ?journal.owner_pid,
                    "committed storage target missing or corrupted on restart; restored previous location"
                );
                RecoveryResult::RolledBack
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sandbox(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mhc-storage-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed_source(src_root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let cfg_dir = src_root.join("config");
        let data_dir = src_root.join("data");
        let recv_dir = src_root.join("ReceivedPersonal");
        fs::create_dir_all(cfg_dir.clone()).unwrap();
        fs::create_dir_all(data_dir.join("accounts").join("12345-pc")).unwrap();
        fs::create_dir_all(data_dir.join("modules").join("mi-mirror")).unwrap();
        fs::create_dir_all(
            data_dir
                .join("modules")
                .join("windows-aarch64")
                .join("mi-camera"),
        )
        .unwrap();
        fs::create_dir_all(data_dir.join("ffmpeg-cache").join("windows-x86_64")).unwrap();
        fs::create_dir_all(data_dir.join("ffmpeg-cache").join("windows-aarch64")).unwrap();
        fs::create_dir_all(data_dir.join("clipboard-cache")).unwrap();
        fs::create_dir_all(data_dir.join("icons")).unwrap();
        fs::create_dir_all(data_dir.join("logs")).unwrap();
        fs::create_dir_all(&recv_dir).unwrap();

        fs::write(
            cfg_dir.join("config.json"),
            r#"{"device_name":"测试电脑","setup_completed":true}"#,
        )
        .unwrap();
        fs::write(
            data_dir.join("accounts").join("index.json"),
            r#"{"active_id":"12345-pc","accounts":[]}"#,
        )
        .unwrap();
        // Simulated DPAPI ciphertext header must be copied raw without modification.
        fs::write(
            data_dir
                .join("accounts")
                .join("12345-pc")
                .join("credentials.json"),
            b"MIHCDP1\0encrypted-blob-bytes",
        )
        .unwrap();
        fs::write(
            data_dir
                .join("modules")
                .join("mi-mirror")
                .join("mi-mirror.exe"),
            b"x64-bin",
        )
        .unwrap();
        fs::write(
            data_dir
                .join("modules")
                .join("windows-aarch64")
                .join("mi-camera")
                .join("RSMedia.dll"),
            b"arm64-bin",
        )
        .unwrap();
        fs::write(
            data_dir
                .join("ffmpeg-cache")
                .join("windows-x86_64")
                .join("ffmpeg.exe"),
            b"ff-x64",
        )
        .unwrap();
        fs::write(
            data_dir
                .join("ffmpeg-cache")
                .join("windows-aarch64")
                .join("ffmpeg.exe"),
            b"ff-arm64",
        )
        .unwrap();
        // Ephemeral runtime artifacts that must NOT be migrated.
        fs::write(data_dir.join("daemon.ipc"), b"{\"port\":1234}").unwrap();
        fs::write(data_dir.join("daemon.lock"), b"999").unwrap();
        fs::write(data_dir.join("mirror-nav.state"), b"1").unwrap();
        fs::write(data_dir.join("p2p_restore.json"), b"{}").unwrap();
        fs::write(data_dir.join("clipboard-cache").join("tmp.png"), b"img").unwrap();
        fs::write(data_dir.join("update-info-1.json"), b"{}").unwrap();
        // Personal received file must NEVER be moved or deleted.
        fs::write(recv_dir.join("个人照片.jpg"), b"keep-me").unwrap();

        (cfg_dir, data_dir, recv_dir)
    }

    fn base_opts(
        src_cfg: PathBuf,
        src_data: PathBuf,
        recv_dir: PathBuf,
        target_root: PathBuf,
        sandbox: &Path,
        mode: StorageMode,
    ) -> MigrationOptions {
        MigrationOptions {
            target_mode: mode,
            source_config_dir: src_cfg,
            source_data_dir: src_data,
            target_root,
            target_config_dir: None,
            target_data_dir: None,
            protected_receive_dir: Some(recv_dir),
            bootstrap_write_path: sandbox.join("user-bootstrap.json"),
            exe_bootstrap_path: Some(sandbox.join("exe-bootstrap.json")),
            exe_portable_flags: vec![sandbox.join("portable.flag")],
            user_bootstrap_path: Some(sandbox.join("user-bootstrap.json")),
            portable_relative_dir: Some("便携 数据".into()),
            journal_path: sandbox.join(MIGRATION_JOURNAL_FILE_NAME),
            migrate_data: true,
            delete_source_after_verify: true,
            conflict_policy: ConflictPolicy::Fail,
        }
    }

    #[test]
    fn migrates_unicode_target_preserves_arch_dpapi_and_excludes_ephemeral_and_receive_dir() {
        let sandbox = temp_sandbox("happy");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));
        let target = sandbox.join("自定义 目录 中文");
        let opts = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            target.clone(),
            &sandbox,
            StorageMode::Custom,
        );

        let outcome = migrate_storage(&opts).expect("migration should succeed");
        assert!(outcome.copied_files >= 5);
        assert!(outcome.skipped_ephemeral >= 5);
        assert!(!outcome.used_existing);
        assert!(target.join(STORAGE_MARKER_FILE_NAME).is_file());
        assert!(target.join("config").join("config.json").is_file());
        assert_eq!(
            fs::read(
                target
                    .join("data")
                    .join("accounts")
                    .join("12345-pc")
                    .join("credentials.json")
            )
            .unwrap(),
            b"MIHCDP1\0encrypted-blob-bytes"
        );
        // x64 and ARM64 isolation preserved verbatim.
        assert_eq!(
            fs::read(
                target
                    .join("data")
                    .join("modules")
                    .join("mi-mirror")
                    .join("mi-mirror.exe")
            )
            .unwrap(),
            b"x64-bin"
        );
        assert_eq!(
            fs::read(
                target
                    .join("data")
                    .join("modules")
                    .join("windows-aarch64")
                    .join("mi-camera")
                    .join("RSMedia.dll")
            )
            .unwrap(),
            b"arm64-bin"
        );
        assert!(
            target
                .join("data")
                .join("ffmpeg-cache")
                .join("windows-x86_64")
                .join("ffmpeg.exe")
                .is_file()
        );
        assert!(
            target
                .join("data")
                .join("ffmpeg-cache")
                .join("windows-aarch64")
                .join("ffmpeg.exe")
                .is_file()
        );
        // Ephemeral runtime files were NOT migrated.
        for ephemeral in [
            "daemon.ipc",
            "daemon.lock",
            "mirror-nav.state",
            "p2p_restore.json",
            "clipboard-cache",
            "update-info-1.json",
        ] {
            assert!(
                !target.join("data").join(ephemeral).exists(),
                "ephemeral entry should not migrate: {ephemeral}"
            );
        }
        // Personal received files remain untouched in original folder.
        assert_eq!(fs::read(recv_dir.join("个人照片.jpg")).unwrap(), b"keep-me");
        assert!(!target.join("data").join("ReceivedPersonal").exists());
        // Bootstrap pointer updated & journal removed.
        assert!(opts.bootstrap_write_path.is_file());
        assert!(!opts.journal_path.exists());
        // Migrated persistent files cleaned from source after verify.
        assert!(!src_cfg.join("config.json").exists());
        assert!(!src_data.join("accounts").join("index.json").exists());

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn rejects_overlapping_unrelated_nonempty_and_missing_drive_targets() {
        let sandbox = temp_sandbox("conflicts");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));

        // Target == source_data_dir
        let same = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            src_data.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        assert!(validate_migration_target(&same).is_err());

        // Target is child of source_data_dir (recursion hazard)
        let child = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            src_data.join("nested-target"),
            &sandbox,
            StorageMode::Custom,
        );
        assert!(validate_migration_target(&child).is_err());

        // Target is parent of source_data_dir (recursion hazard)
        let parent = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            sandbox.join("src"),
            &sandbox,
            StorageMode::Custom,
        );
        assert!(validate_migration_target(&parent).is_err());

        // Non-empty unrelated user folder MUST be refused
        let unrelated = sandbox.join("other-user-files");
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(unrelated.join("important.docx"), b"user-data").unwrap();
        let conflict = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            unrelated.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        assert!(validate_migration_target(&conflict).is_err());
        assert_eq!(
            fs::read(unrelated.join("important.docx")).unwrap(),
            b"user-data"
        );

        // Target == receive_dir refused
        let same_recv = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            recv_dir.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        assert!(validate_migration_target(&same_recv).is_err());

        // Missing drive letter on Windows
        #[cfg(target_os = "windows")]
        {
            for letter in ['Q', 'W', 'Z'] {
                let root = format!("{letter}:\\");
                if !Path::new(&root).exists() {
                    let missing = base_opts(
                        src_cfg.clone(),
                        src_data.clone(),
                        recv_dir.clone(),
                        PathBuf::from(format!("{letter}:\\mi-hc-test")),
                        &sandbox,
                        StorageMode::Custom,
                    );
                    assert!(validate_migration_target(&missing).is_err());
                    break;
                }
            }
        }

        // UNC network share rejected
        let unc = base_opts(
            src_cfg,
            src_data,
            recv_dir,
            PathBuf::from(r"\\server\share\mi-hc"),
            &sandbox,
            StorageMode::Custom,
        );
        assert!(validate_migration_target(&unc).is_err());

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn checksum_mismatch_aborts_and_preserves_source_and_bootstrap() {
        let sandbox = temp_sandbox("verify-fail");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));
        let target = sandbox.join("dst");
        let opts = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir,
            target.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        fs::write(&opts.bootstrap_write_path, b"original-bootstrap").unwrap();

        let err = migrate_storage_with(&opts, |point, journal| {
            if point == MigrationFaultPoint::AfterCopyBeforeVerify {
                let corrupt = journal.staging_dir.join("config").join("config.json");
                fs::write(corrupt, b"corrupted!").unwrap();
            }
            Ok(())
        });
        assert!(err.is_err());
        assert_eq!(
            fs::read(&opts.bootstrap_write_path).unwrap(),
            b"original-bootstrap"
        );
        assert!(src_cfg.join("config.json").is_file());
        assert!(src_data.join("accounts").join("index.json").is_file());
        assert!(!target.join("config").exists());

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn post_commit_verify_failure_rolls_back_bootstrap_and_keeps_source() {
        let sandbox = temp_sandbox("post-commit-fail");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));
        let target = sandbox.join("dst");
        let opts = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir,
            target.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        fs::write(&opts.bootstrap_write_path, b"prev-bootstrap").unwrap();

        let err = migrate_storage_with(&opts, |point, journal| {
            if point == MigrationFaultPoint::AfterCommitBeforeReloadVerify {
                fs::write(
                    journal.target_root.join("config").join("config.json"),
                    b"tampered",
                )
                .unwrap();
            }
            Ok(())
        });
        assert!(err.is_err());
        assert_eq!(
            fs::read(&opts.bootstrap_write_path).unwrap(),
            b"prev-bootstrap"
        );
        assert!(src_cfg.join("config.json").is_file());
        assert!(!target.join(STORAGE_MARKER_FILE_NAME).exists());

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn crash_recovery_handles_copying_verified_and_committed_journals() {
        let sandbox = temp_sandbox("recovery");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));
        let target = sandbox.join("dst");
        let opts = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            target.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        let staging = target.join(".mi-hc-migrate-staging-crash");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("partial.bin"), b"incomplete").unwrap();
        fs::write(&opts.bootstrap_write_path, b"old-boot").unwrap();

        let j_copy = MigrationJournal {
            tx_id: "crash1".into(),
            stage: MigrationStage::Copying,
            target_mode: StorageMode::Custom,
            source_config_dir: src_cfg.clone(),
            source_data_dir: src_data.clone(),
            target_root: target.clone(),
            target_config_dir: target.join("config"),
            target_data_dir: target.join("data"),
            staging_dir: staging.clone(),
            target_had_marker: false,
            protected_receive_dir: Some(recv_dir.clone()),
            delete_source_after_verify: true,
            bootstrap_backups: vec![BootstrapBackup {
                path: opts.bootstrap_write_path.clone(),
                previous_bytes: Some(b"old-boot".to_vec()),
            }],
            portable_flag_backups: Vec::new(),
            promoted_config_paths: Vec::new(),
            promoted_data_paths: Vec::new(),
            files: Vec::new(),
            created_at_secs: epoch_secs(),
            owner_pid: None,
        };
        write_journal(&opts.journal_path, &j_copy).unwrap();
        assert_eq!(
            recover_interrupted_migration_in(&opts.journal_path),
            RecoveryResult::RolledBack
        );
        assert!(!staging.exists());
        assert!(!opts.journal_path.exists());
        assert_eq!(fs::read(&opts.bootstrap_write_path).unwrap(), b"old-boot");

        // Now simulate a committed migration whose marker + files are intact:
        // recovery should finalize cleanup and drop the journal.
        let promoted_cfg = target.join("config").join("config.json");
        fs::create_dir_all(promoted_cfg.parent().unwrap()).unwrap();
        let cfg_bytes = fs::read(src_cfg.join("config.json")).unwrap();
        fs::write(&promoted_cfg, &cfg_bytes).unwrap();
        write_ownership_marker(&target).unwrap();
        let j_committed = MigrationJournal {
            stage: MigrationStage::Committed,
            files: vec![MigratedFileEntry {
                rel_path: "config/config.json".into(),
                size_bytes: cfg_bytes.len() as u64,
                sha256: hex::encode(Sha256::digest(&cfg_bytes)),
            }],
            ..j_copy
        };
        write_journal(&opts.journal_path, &j_committed).unwrap();
        assert_eq!(
            recover_interrupted_migration_in(&opts.journal_path),
            RecoveryResult::FinalizedCommitted
        );
        assert!(!opts.journal_path.exists());
        assert!(!src_cfg.join("config.json").exists());
        assert!(promoted_cfg.is_file());
        assert!(recv_dir.join("个人照片.jpg").is_file());

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn active_migration_lock_blocks_concurrent_recovery_and_second_migration() {
        let sandbox = temp_sandbox("lock-active");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));
        let target = sandbox.join("dst");
        let opts = base_opts(
            src_cfg,
            src_data,
            recv_dir,
            target.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        let concurrent_opts = opts.clone();
        let mut saw_hook = false;

        let outcome = migrate_storage_with(&opts, |point, journal| {
            if point == MigrationFaultPoint::AfterCopyBeforeVerify {
                saw_hook = true;
                assert_eq!(journal.owner_pid, Some(std::process::id()));
                assert_eq!(
                    recover_interrupted_migration_in(&concurrent_opts.journal_path),
                    RecoveryResult::ActiveMigrationInProgress
                );
                assert!(
                    journal.staging_dir.exists(),
                    "concurrent recovery must not delete in-flight staging dir"
                );
                assert!(
                    concurrent_opts.journal_path.is_file(),
                    "concurrent recovery must not remove in-flight journal"
                );
                assert!(
                    migrate_storage(&concurrent_opts).is_err(),
                    "concurrent migration must fail while lock is held"
                );
            }
            Ok(())
        })
        .expect("outer migration should complete cleanly");

        assert!(saw_hook);
        assert!(outcome.copied_files >= 5);
        assert!(target.join("config").join("config.json").is_file());
        assert!(!opts.journal_path.exists());
        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn crashed_migration_after_lock_release_recovers_cleanly() {
        let sandbox = temp_sandbox("lock-crash");
        let (src_cfg, src_data, recv_dir) = seed_source(&sandbox.join("src"));
        let target = sandbox.join("dst");
        let opts = base_opts(
            src_cfg.clone(),
            src_data.clone(),
            recv_dir.clone(),
            target.clone(),
            &sandbox,
            StorageMode::Custom,
        );
        let staging = target.join(".mi-hc-migrate-staging-locked");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("partial.bin"), b"incomplete").unwrap();
        fs::write(&opts.bootstrap_write_path, b"old-boot").unwrap();

        let journal = MigrationJournal {
            tx_id: "locked-crash".into(),
            stage: MigrationStage::Copying,
            target_mode: StorageMode::Custom,
            source_config_dir: src_cfg,
            source_data_dir: src_data,
            target_root: target.clone(),
            target_config_dir: target.join("config"),
            target_data_dir: target.join("data"),
            staging_dir: staging.clone(),
            target_had_marker: false,
            protected_receive_dir: Some(recv_dir),
            delete_source_after_verify: true,
            bootstrap_backups: vec![BootstrapBackup {
                path: opts.bootstrap_write_path.clone(),
                previous_bytes: Some(b"old-boot".to_vec()),
            }],
            portable_flag_backups: Vec::new(),
            promoted_config_paths: Vec::new(),
            promoted_data_paths: Vec::new(),
            files: Vec::new(),
            created_at_secs: epoch_secs(),
            owner_pid: Some(std::process::id()),
        };
        write_journal(&opts.journal_path, &journal).unwrap();

        let guard = match try_acquire_migration_lock(&opts.journal_path) {
            MigrationLockOutcome::Acquired(g) => g,
            _ => panic!("expected to acquire migration lock"),
        };
        assert_eq!(
            recover_interrupted_migration_in(&opts.journal_path),
            RecoveryResult::ActiveMigrationInProgress
        );
        assert!(staging.exists());
        assert!(opts.journal_path.is_file());

        // Simulate process exit / crash by dropping the OS-held lock guard.
        drop(guard);

        assert_eq!(
            recover_interrupted_migration_in(&opts.journal_path),
            RecoveryResult::RolledBack
        );
        assert!(!staging.exists());
        assert!(!opts.journal_path.exists());
        assert_eq!(fs::read(&opts.bootstrap_write_path).unwrap(), b"old-boot");

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn public_shared_dir_warning_and_readonly_target_rejection() {
        let report = inspect_storage_security(Path::new(r"C:\Users\Public\MiHyperConnect"));
        assert!(report.is_public_shared_dir);
        assert!(!report.warnings.is_empty());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sandbox = temp_sandbox("readonly");
            let ro = sandbox.join("ro");
            fs::create_dir_all(&ro).unwrap();
            fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
            assert!(probe_dir_writable(&ro).is_err());
            fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
            let _ = fs::remove_dir_all(&sandbox);
        }
    }
}
