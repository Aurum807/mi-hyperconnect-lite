//! Local official dependency extractor & verifier for the optional `mi-mirror` module.
//!
//! Strictly NEVER executes any official installer `.exe`. Reads the embedded 7z archive
//! directly via a zero-copy `OffsetReader`, extracts only the allowlisted runtime files
//! into a staging directory, verifies Authenticode digital signatures, PE `FileVersion`,
//! and SHA-256 hashes, and atomically swaps them into place.

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const SEVENZ_MAGIC: [u8; 6] = [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
const MAX_OVERLAY_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SINGLE_FILE_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Parser, Debug)]
#[command(
    name = "mi-mirror-extract",
    version,
    about = "Extract and verify official Xiaomi MiScreenShare dependencies locally"
)]
struct Cli {
    /// Path to Xiaomi official installer (.exe), .7z archive, or extracted directory.
    #[arg(long)]
    source: Option<PathBuf>,

    /// Path to module-manifest.json (defaults to <exe_dir>/module-manifest.json).
    #[arg(long)]
    manifest: Option<PathBuf>,

    /// Target runtime directory for the 15 verified files.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Only verify an existing --out directory without extracting.
    #[arg(long)]
    verify_only: bool,

    /// Allow newer Xiaomi-signed files whose SHA-256 differs from the pinned manifest
    /// (still strictly enforces valid Authenticode signatures from Xiaomi).
    #[arg(long)]
    allow_signed_newer: bool,

    /// Emit machine-readable JSON lines on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Manifest {
    schema_version: u32,
    id: String,
    version: String,
    api_version: String,
    official_dependencies: OfficialDeps,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct OfficialDeps {
    archive_subpath: String,
    required_signer_cn: String,
    files: Vec<OfficialFileSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct OfficialFileSpec {
    name: String,
    sha256: String,
    size_bytes: u64,
    #[serde(default)]
    file_version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LockFileEntry {
    name: String,
    sha256: String,
    size_bytes: u64,
    file_version: String,
    signer: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ComponentsLock {
    schema_version: u32,
    module_id: String,
    verified_at_secs: u64,
    source_kind: String,
    signed_override: bool,
    files: Vec<LockFileEntry>,
}

#[derive(Serialize)]
struct ProgressEvent<'a> {
    event: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_override: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    out_dir: Option<String>,
}

struct Emitter {
    json: bool,
}

impl Emitter {
    fn info(&self, stage: &str, message: &str) {
        if self.json {
            let ev = ProgressEvent {
                event: "progress",
                stage: Some(stage),
                file: None,
                current: None,
                total: None,
                message: Some(message),
                ok: None,
                signed_override: None,
                out_dir: None,
            };
            if let Ok(line) = serde_json::to_string(&ev) {
                println!("{line}");
            }
        } else {
            println!("[{stage}] {message}");
        }
    }

    fn file_progress(&self, stage: &str, file: &str, current: usize, total: usize) {
        if self.json {
            let ev = ProgressEvent {
                event: "file",
                stage: Some(stage),
                file: Some(file),
                current: Some(current),
                total: Some(total),
                message: None,
                ok: None,
                signed_override: None,
                out_dir: None,
            };
            if let Ok(line) = serde_json::to_string(&ev) {
                println!("{line}");
            }
        } else {
            println!("[{stage}] ({current}/{total}) {file}");
        }
    }

    fn done(&self, ok: bool, message: &str, signed_override: bool, out_dir: &Path) {
        if self.json {
            let ev = ProgressEvent {
                event: "done",
                stage: None,
                file: None,
                current: None,
                total: None,
                message: Some(message),
                ok: Some(ok),
                signed_override: Some(signed_override),
                out_dir: Some(out_dir.display().to_string()),
            };
            if let Ok(line) = serde_json::to_string(&ev) {
                println!("{line}");
            }
        } else if ok {
            println!("[OK] {message} -> {}", out_dir.display());
        } else {
            eprintln!("[ERROR] {message}");
        }
    }
}

/// Zero-copy reader that exposes a sub-slice `[base_offset..file_len]` as `[0..len]`
/// for reading embedded 7z payloads inside signed PE installers.
struct OffsetReader<R> {
    inner: R,
    base_offset: u64,
    total_len: u64,
    pos: u64,
}

impl<R: Read + Seek> OffsetReader<R> {
    fn new(mut inner: R, base_offset: u64) -> io::Result<Self> {
        let file_len = inner.seek(SeekFrom::End(0))?;
        if base_offset > file_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "base offset exceeds file length",
            ));
        }
        inner.seek(SeekFrom::Start(base_offset))?;
        Ok(Self {
            inner,
            base_offset,
            total_len: file_len - base_offset,
            pos: 0,
        })
    }
}

impl<R: Read + Seek> Read for OffsetReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.total_len.saturating_sub(self.pos);
        if remaining == 0 {
            return Ok(0);
        }
        let max = buf.len().min(remaining.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut buf[..max])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for OffsetReader<R> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let next: i128 = match style {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => self.total_len as i128 + d as i128,
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek before overlay start",
            ));
        }
        let clamped = next as u64;
        self.inner.seek(SeekFrom::Start(
            self.base_offset
                .checked_add(clamped)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?,
        ))?;
        self.pos = clamped;
        Ok(self.pos)
    }
}

/// Parses PE section headers to find the raw overlay start offset.
/// Returns `None` if the file is not a valid PE binary.
fn pe_overlay_offset(buf: &[u8]) -> Option<u64> {
    if buf.len() < 0x40 || &buf[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(buf[0x3C..0x40].try_into().ok()?) as usize;
    if pe_off + 24 > buf.len() || &buf[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    let num_sections = u16::from_le_bytes(buf[pe_off + 6..pe_off + 8].try_into().ok()?) as usize;
    let opt_size = u16::from_le_bytes(buf[pe_off + 20..pe_off + 22].try_into().ok()?) as usize;
    let sec_start = pe_off + 24 + opt_size;
    let mut max_end: u64 = 0;
    for s in 0..num_sections {
        let off = sec_start + s * 40;
        if off + 24 > buf.len() {
            return None;
        }
        let raw_size = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as u64;
        let raw_ptr = u32::from_le_bytes(buf[off + 20..off + 24].try_into().ok()?) as u64;
        max_end = max_end.max(raw_ptr.saturating_add(raw_size));
    }
    (max_end > 0).then_some(max_end)
}

/// Locates the 7z archive header offset in a raw `.7z` file or inside a PE installer overlay.
fn find_7z_offset(file: &mut File) -> Result<u64> {
    let mut head = [0u8; 6];
    file.seek(SeekFrom::Start(0))?;
    if file.read_exact(&mut head).is_ok() && head == SEVENZ_MAGIC {
        return Ok(0);
    }

    let file_len = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let hdr_len = file_len.min(64 * 1024) as usize;
    let mut hdr = vec![0u8; hdr_len];
    file.read_exact(&mut hdr)?;
    let scan_start = pe_overlay_offset(&hdr).unwrap_or(0);
    let scan_end = scan_start
        .saturating_add(MAX_OVERLAY_SCAN_BYTES)
        .min(file_len);

    file.seek(SeekFrom::Start(scan_start))?;
    let mut window = vec![0u8; 64 * 1024 + SEVENZ_MAGIC.len()];
    let mut offset = scan_start;
    let mut carry = 0usize;

    while offset < scan_end {
        let to_read = (64 * 1024usize).min((scan_end - offset) as usize);
        let n = file.read(&mut window[carry..carry + to_read])?;
        if n == 0 {
            break;
        }
        let valid = carry + n;
        if let Some(rel) = window[..valid]
            .windows(SEVENZ_MAGIC.len())
            .position(|w| w == SEVENZ_MAGIC)
        {
            return Ok(offset - carry as u64 + rel as u64);
        }
        let keep = SEVENZ_MAGIC.len() - 1;
        if valid >= keep {
            window.copy_within(valid - keep..valid, 0);
            carry = keep;
        } else {
            carry = valid;
        }
        offset += n as u64;
    }

    bail!("未在文件中找到嵌入的 7z 安装载荷（请确认提供的是小米官方互联安装包或 .7z 文件）")
}

fn validate_safe_filename(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.contains("..")
            && !name.contains('/')
            && !name.contains('\\')
            && !name.contains(':'),
        "不安全的文件名: {name}"
    );
    let mut comps = Path::new(name).components();
    ensure!(
        matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none(),
        "非法文件名组件: {name}"
    );
    Ok(())
}

fn match_allowlisted_name(
    entry_name: &str,
    subpath: &str,
    allowlist: &BTreeMap<String, &OfficialFileSpec>,
) -> Option<String> {
    let norm = entry_name.replace('\\', "/");
    let norm = norm.trim_start_matches("./").trim_start_matches('/');
    if norm.split('/').any(|seg| seg == "..") || norm.contains(':') {
        return None;
    }
    let norm_lower = norm.to_ascii_lowercase();
    let prefix = format!("{}/", subpath.trim_matches('/').to_ascii_lowercase());
    let file_part = norm_lower.strip_prefix(&prefix)?;
    if file_part.contains('/') {
        return None;
    }
    allowlist
        .get(file_part)
        .map(|spec| spec.name.clone())
}

fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path).with_context(|| format!("读取文件失败: {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn default_manifest_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("module-manifest.json")))
        .unwrap_or_else(|| PathBuf::from("module-manifest.json"))
}

fn default_runtime_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local)
            .join("aurum807")
            .join("mi-hyperconnect-lite")
            .join("data")
            .join("modules")
            .join("mi-mirror-runtime")
            .join("Xiaomi")
    } else {
        PathBuf::from("Xiaomi")
    }
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(target_os = "windows")]
mod win_verify {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            Foundation::HWND,
            Security::{
                Cryptography::{
                    CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                    CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CertCloseStore,
                    CertFindCertificateInStore, CertFreeCertificateContext, CertGetNameStringW,
                    CryptMsgClose, CryptMsgGetParam, CryptQueryObject, CMSG_SIGNER_INFO_PARAM,
                    CMSG_SIGNER_INFO, HCERTSTORE, X509_ASN_ENCODING, PKCS_7_ASN_ENCODING,
                },
                WinTrust::{
                    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
                    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE,
                    WTD_REVOKE_NONE, WTD_STATEACTION_IGNORE, WTD_UI_NONE, WinVerifyTrust,
                },
            },
            Storage::FileSystem::{
                GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
            },
        },
        core::PCWSTR,
    };

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn verify_authenticode(path: &Path) -> Result<String> {
        let wide = to_wide(path.as_os_str());
        let mut file_info = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(wide.as_ptr()),
            ..Default::default()
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info,
            },
            dwStateAction: WTD_STATEACTION_IGNORE,
            dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
            ..Default::default()
        };
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        // SAFETY: All pointers reference live stack locals for the duration of `WinVerifyTrust`.
        let status = unsafe {
            WinVerifyTrust(
                HWND::default(),
                &mut action,
                &mut data as *mut WINTRUST_DATA as *mut _,
            )
        };
        ensure!(
            status == 0,
            "数字签名校验失败（WinVerifyTrust=0x{:08X}）：{}",
            status as u32,
            path.display()
        );

        let signer = read_signer_name(&wide)
            .with_context(|| format!("读取签名者证书失败: {}", path.display()))?;
        Ok(signer)
    }

    fn read_signer_name(wide_path: &[u16]) -> Result<String> {
        let mut store = HCERTSTORE::default();
        let mut msg: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: Queries embedded PKCS7 signature metadata from an existing PE file path.
        unsafe {
            CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                wide_path.as_ptr() as *const _,
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                None,
                None,
                None,
                Some(&mut store),
                Some(&mut msg),
                None,
            )
            .context("CryptQueryObject failed")?;
        }
        let result = (|| -> Result<String> {
            let mut signer_size: u32 = 0;
            // SAFETY: First call queries required buffer size for CMSG_SIGNER_INFO.
            unsafe {
                CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, None, &mut signer_size)
                    .context("query signer info size")?;
            }
            let mut signer_buf = vec![0u8; signer_size as usize];
            // SAFETY: `signer_buf` is allocated with `signer_size` bytes.
            unsafe {
                CryptMsgGetParam(
                    msg,
                    CMSG_SIGNER_INFO_PARAM,
                    0,
                    Some(signer_buf.as_mut_ptr() as *mut _),
                    &mut signer_size,
                )
                .context("read signer info")?;
            }
            let info = unsafe { &*(signer_buf.as_ptr() as *const CMSG_SIGNER_INFO) };
            let mut cert_info = windows::Win32::Security::Cryptography::CERT_INFO {
                Issuer: info.Issuer,
                SerialNumber: info.SerialNumber,
                ..Default::default()
            };
            // SAFETY: Searches the opened store for the signer certificate matching issuer + serial.
            let cert_ctx = unsafe {
                CertFindCertificateInStore(
                    store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    0,
                    windows::Win32::Security::Cryptography::CERT_FIND_SUBJECT_CERT,
                    Some(&mut cert_info as *mut _ as *const _),
                    None,
                )
            };
            ensure!(!cert_ctx.is_null(), "未找到签名者证书");
            let name_res = (|| {
                // SAFETY: First call queries UTF-16 character count including null terminator.
                let chars = unsafe {
                    CertGetNameStringW(
                        cert_ctx,
                        CERT_NAME_SIMPLE_DISPLAY_TYPE,
                        0,
                        None,
                        None,
                    )
                };
                ensure!(chars > 1, "证书主体名为空");
                let mut name_buf = vec![0u16; chars as usize];
                // SAFETY: `name_buf` holds `chars` UTF-16 units.
                let written = unsafe {
                    CertGetNameStringW(
                        cert_ctx,
                        CERT_NAME_SIMPLE_DISPLAY_TYPE,
                        0,
                        None,
                        Some(&mut name_buf),
                    )
                };
                ensure!(written > 1, "读取证书主体名失败");
                let len = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
                Ok(String::from_utf16_lossy(&name_buf[..len]))
            })();
            // SAFETY: Releases certificate context acquired from `CertFindCertificateInStore`.
            unsafe {
                let _ = CertFreeCertificateContext(Some(cert_ctx));
            }
            name_res
        })();
        // SAFETY: Always release message and store handles returned by `CryptQueryObject`.
        unsafe {
            let _ = CryptMsgClose(Some(msg));
            let _ = CertCloseStore(store, 0);
        }
        result
    }

    pub fn read_file_version(path: &Path) -> String {
        #[repr(C)]
        struct VsFixedFileInfo {
            dw_signature: u32,
            dw_struc_version: u32,
            dw_file_version_ms: u32,
            dw_file_version_ls: u32,
        }
        let wide = to_wide(path.as_os_str());
        let mut dummy: u32 = 0;
        // SAFETY: Queries required version resource size for `path`.
        let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut dummy)) };
        if size == 0 {
            return String::new();
        }
        let mut data = vec![0u8; size as usize];
        // SAFETY: `data` has capacity `size` bytes.
        let ok = unsafe { GetFileVersionInfoW(PCWSTR(wide.as_ptr()), 0, size, data.as_mut_ptr() as *mut _) };
        if ok.is_err() {
            return String::new();
        }
        let root: Vec<u16> = to_wide(OsStr::new("\\"));
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        // SAFETY: Queries root `VS_FIXEDFILEINFO` block inside `data`.
        let found = unsafe {
            VerQueryValueW(
                data.as_ptr() as *const _,
                PCWSTR(root.as_ptr()),
                &mut ptr,
                &mut len,
            )
            .as_bool()
        };
        if !found || ptr.is_null() || (len as usize) < std::mem::size_of::<VsFixedFileInfo>() {
            return String::new();
        }
        // SAFETY: Verified non-null and at least `size_of::<VsFixedFileInfo>()` bytes.
        let info = unsafe { &*(ptr as *const VsFixedFileInfo) };
        if info.dw_signature != 0xFEEF_04BD {
            return String::new();
        }
        format!(
            "{}.{}.{}.{}",
            (info.dw_file_version_ms >> 16) & 0xFFFF,
            info.dw_file_version_ms & 0xFFFF,
            (info.dw_file_version_ls >> 16) & 0xFFFF,
            info.dw_file_version_ls & 0xFFFF
        )
    }

    pub fn ensure_not_reparse(path: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(path)
            .with_context(|| format!("读取文件属性失败: {}", path.display()))?;
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "拒绝处理符号链接或重解析点: {}",
            path.display()
        );
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
mod win_verify {
    use super::*;
    pub fn verify_authenticode(_path: &Path) -> Result<String> {
        bail!("Authenticode 数字签名验证仅支持 Windows")
    }
    pub fn read_file_version(_path: &Path) -> String {
        String::new()
    }
    pub fn ensure_not_reparse(path: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(path)?;
        ensure!(!meta.file_type().is_symlink(), "拒绝符号链接: {}", path.display());
        Ok(())
    }
}

fn verify_dir_files(
    dir: &Path,
    manifest: &Manifest,
    allow_signed_newer: bool,
    emitter: &Emitter,
    stage: &str,
) -> Result<(Vec<LockFileEntry>, bool)> {
    win_verify::ensure_not_reparse(dir)?;
    let required_signer = &manifest.official_dependencies.required_signer_cn;
    let total = manifest.official_dependencies.files.len();
    let mut entries = Vec::with_capacity(total);
    let mut used_override = false;

    for (idx, spec) in manifest.official_dependencies.files.iter().enumerate() {
        validate_safe_filename(&spec.name)?;
        let path = dir.join(&spec.name);
        ensure!(path.is_file(), "缺少官方依赖文件: {}", spec.name);
        win_verify::ensure_not_reparse(&path)?;

        emitter.file_progress(stage, &spec.name, idx + 1, total);

        let (actual_sha, actual_size) = sha256_file(&path)?;
        ensure!(
            actual_size > 0 && actual_size <= MAX_SINGLE_FILE_BYTES,
            "文件体积异常: {} ({actual_size} bytes)",
            spec.name
        );

        let signer = win_verify::verify_authenticode(&path)?;
        ensure!(
            signer.contains(required_signer),
            "文件 {} 签名主体不匹配（要求包含 {}，实际 {}）",
            spec.name,
            required_signer,
            signer
        );

        let file_version = win_verify::read_file_version(&path);
        let hash_matches = actual_sha.eq_ignore_ascii_case(&spec.sha256);
        if !hash_matches {
            if !allow_signed_newer {
                bail!(
                    "文件 {} SHA-256 与清单不一致（期望 {}，实际 {}）。若您使用的是更新的小米官方安装包，请加 --allow-signed-newer 参数重新提取。",
                    spec.name,
                    spec.sha256,
                    actual_sha
                );
            }
            used_override = true;
        }

        entries.push(LockFileEntry {
            name: spec.name.clone(),
            sha256: actual_sha,
            size_bytes: actual_size,
            file_version,
            signer,
        });
    }

    Ok((entries, used_override))
}

fn write_lock_and_checksums(
    dir: &Path,
    manifest: &Manifest,
    source_kind: &str,
    signed_override: bool,
    entries: &[LockFileEntry],
) -> Result<()> {
    let lock = ComponentsLock {
        schema_version: 1,
        module_id: manifest.id.clone(),
        verified_at_secs: epoch_secs(),
        source_kind: source_kind.to_owned(),
        signed_override,
        files: entries.to_vec(),
    };
    let lock_json = serde_json::to_vec_pretty(&lock)?;
    fs::write(dir.join("components.lock.json"), lock_json)?;

    let mut txt = String::new();
    for entry in entries {
        txt.push_str(&format!("{}  {}\n", entry.sha256, entry.name));
    }
    fs::write(dir.join("components.txt"), txt)?;
    Ok(())
}

fn extract_from_archive(
    source_path: &Path,
    manifest: &Manifest,
    staging: &Path,
    emitter: &Emitter,
) -> Result<&'static str> {
    let ext = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let source_kind = if ext == "exe" {
        emitter.info("verify-installer", "正在校验官方安装包数字签名（不会运行安装包）...");
        let signer = win_verify::verify_authenticode(source_path)?;
        let required = &manifest.official_dependencies.required_signer_cn;
        ensure!(
            signer.contains(required),
            "安装包签名主体不是小米官方（要求包含 {required}，实际 {signer}）"
        );
        "official_installer_exe"
    } else {
        "official_7z_archive"
    };

    emitter.info("extract", "正在定位并解析嵌入的 7z 依赖载荷...");
    let mut file = File::open(source_path)
        .with_context(|| format!("打开源安装包失败: {}", source_path.display()))?;
    let offset = find_7z_offset(&mut file)?;
    let reader = OffsetReader::new(file, offset)?;

    let mut allowlist: BTreeMap<String, &OfficialFileSpec> = BTreeMap::new();
    for spec in &manifest.official_dependencies.files {
        validate_safe_filename(&spec.name)?;
        allowlist.insert(spec.name.to_ascii_lowercase(), spec);
    }

    let mut archive = sevenz_rust2::ArchiveReader::new(reader, sevenz_rust2::Password::empty())
        .context("打开 7z 归档失败")?;

    let expected_count = manifest.official_dependencies.files.len();
    let mut extracted = 0usize;
    let subpath = &manifest.official_dependencies.archive_subpath;

    archive.for_each_entries(|entry, reader| {
        if entry.is_directory() {
            return Ok(true);
        }
        let Some(target_name) = match_allowlisted_name(entry.name(), subpath, &allowlist) else {
            return Ok(true);
        };
        if entry.size() > MAX_SINGLE_FILE_BYTES {
            return Err(sevenz_rust2::Error::Other(
                format!("file too large: {target_name}").into(),
            ));
        }
        extracted += 1;
        emitter.file_progress("extract", &target_name, extracted, expected_count);

        let dest = staging.join(&target_name);
        let mut out = File::create(&dest)
            .map_err(|e| sevenz_rust2::Error::Io(e, dest.display().to_string().into()))?;
        let mut buf = [0u8; 64 * 1024];
        let mut written: u64 = 0;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| sevenz_rust2::Error::Io(e, target_name.clone().into()))?;
            if n == 0 {
                break;
            }
            written = written.saturating_add(n as u64);
            if written > MAX_SINGLE_FILE_BYTES {
                return Err(sevenz_rust2::Error::Other(
                    format!("extracted stream exceeded limit: {target_name}").into(),
                ));
            }
            out.write_all(&buf[..n])
                .map_err(|e| sevenz_rust2::Error::Io(e, target_name.clone().into()))?;
        }
        out.flush()
            .map_err(|e| sevenz_rust2::Error::Io(e, target_name.into()))?;
        Ok(true)
    })?;

    ensure!(
        extracted == expected_count,
        "安装包内只找到 {extracted}/{expected_count} 个所需官方文件，请确认版本匹配"
    );
    Ok(source_kind)
}

fn copy_from_directory(
    source_dir: &Path,
    manifest: &Manifest,
    staging: &Path,
    emitter: &Emitter,
) -> Result<&'static str> {
    let nested = source_dir.join(
        manifest
            .official_dependencies
            .archive_subpath
            .replace('/', std::path::MAIN_SEPARATOR_STR),
    );
    let base = if nested.join("MiScreenShare.exe").is_file() {
        nested
    } else if source_dir.join("MiScreenShare.exe").is_file() {
        source_dir.to_path_buf()
    } else {
        bail!("指定目录中未找到 MiScreenShare.exe（请确认选择的是官方安装目录或其 win32 子目录）");
    };

    let total = manifest.official_dependencies.files.len();
    for (idx, spec) in manifest.official_dependencies.files.iter().enumerate() {
        validate_safe_filename(&spec.name)?;
        let src = base.join(&spec.name);
        ensure!(src.is_file(), "目录中缺少文件: {}", spec.name);
        win_verify::ensure_not_reparse(&src)?;
        emitter.file_progress("copy", &spec.name, idx + 1, total);
        let dst = staging.join(&spec.name);
        fs::copy(&src, &dst)
            .with_context(|| format!("复制文件失败: {} -> {}", src.display(), dst.display()))?;
    }
    Ok("local_directory")
}

fn run(cli: &Cli, emitter: &Emitter, out_dir: &Path) -> Result<bool> {
    let manifest_path = cli.manifest.clone().unwrap_or_else(default_manifest_path);
    let manifest_bytes = fs::read(&manifest_path)
        .with_context(|| format!("读取模块清单失败: {}", manifest_path.display()))?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).context("解析 module-manifest.json 失败")?;
    ensure!(manifest.schema_version == 1, "不支持的清单版本");
    ensure!(
        !manifest.official_dependencies.files.is_empty(),
        "清单缺少 official_dependencies.files"
    );

    if cli.verify_only {
        emitter.info("verify", "正在校验已提取的官方运行依赖...");
        let (entries, used_override) =
            verify_dir_files(out_dir, &manifest, cli.allow_signed_newer, emitter, "verify")?;
        let mut msg = format!(
            "已校验 {} 个官方组件（签名：{}）",
            entries.len(),
            manifest.official_dependencies.required_signer_cn
        );
        if used_override {
            msg.push_str(" [newer signed version]");
        }
        emitter.info("verify", &msg);
        return Ok(used_override);
    }

    let source = cli
        .source
        .as_deref()
        .context("必须指定 --source <安装包.exe / .7z / 目录> 或 --verify-only")?;
    ensure!(source.exists(), "指定路径不存在: {}", source.display());
    win_verify::ensure_not_reparse(source)?;

    let parent = out_dir
        .parent()
        .context("无效输出目录")?;
    fs::create_dir_all(parent).context("创建目标父目录失败")?;
    let nonce = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let staging = parent.join(format!(".staging-{nonce}"));
    let backup = parent.join(format!(".backup-{nonce}"));
    fs::create_dir_all(&staging).context("创建临时解压目录失败")?;

    let result = (|| -> Result<bool> {
        let source_kind = if source.is_dir() {
            copy_from_directory(source, &manifest, &staging, emitter)?
        } else {
            extract_from_archive(source, &manifest, &staging, emitter)?
        };

        emitter.info("verify", "正在校验全部官方文件的数字签名、版本与 SHA-256...");
        let (entries, used_override) = verify_dir_files(
            &staging,
            &manifest,
            cli.allow_signed_newer,
            emitter,
            "verify",
        )?;
        write_lock_and_checksums(&staging, &manifest, source_kind, used_override, &entries)?;

        // Atomic directory swap with rollback protection.
        if out_dir.exists() {
            fs::rename(out_dir, &backup)
                .context("无法替换旧依赖目录（请先关闭正在运行的妙享桌面窗口）")?;
        }
        if let Err(err) = fs::rename(&staging, out_dir) {
            if backup.exists() {
                let _ = fs::rename(&backup, out_dir);
            }
            return Err(err).context("写入最终官方依赖目录失败");
        }
        if backup.exists() {
            let _ = fs::remove_dir_all(&backup);
        }
        Ok(used_override)
    })();

    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn main() {
    let cli = Cli::parse();
    let emitter = Emitter { json: cli.json };
    let out_dir = cli.out.clone().unwrap_or_else(default_runtime_dir);
    match run(&cli, &emitter, &out_dir) {
        Ok(used_override) => {
            emitter.done(
                true,
                "官方依赖提取与签名完整性校验完成",
                used_override,
                &out_dir,
            );
        }
        Err(err) => {
            emitter.done(false, &format!("{err:#}"), false, &out_dir);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn offset_reader_exposes_subslice_correctly() {
        let mut raw = vec![0xAAu8; 32];
        raw.extend_from_slice(b"7z_payload_hello");
        let mut reader = OffsetReader::new(Cursor::new(raw), 32).unwrap();
        let mut out = String::new();
        reader.read_to_string(&mut out).unwrap();
        assert_eq!(out, "7z_payload_hello");

        assert_eq!(reader.seek(SeekFrom::Start(3)).unwrap(), 3);
        let mut slice = [0u8; 7];
        reader.read_exact(&mut slice).unwrap();
        assert_eq!(&slice, b"payload");
        assert_eq!(reader.seek(SeekFrom::End(-5)).unwrap(), 11);
        assert!(reader.seek(SeekFrom::Start(0)).is_ok());
        assert!(reader.seek(SeekFrom::Current(-1)).is_err());
    }

    #[test]
    fn pe_overlay_offset_parses_minimal_header() {
        let mut buf = vec![0u8; 256];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        buf[0x94..0x96].copy_from_slice(&0x10u16.to_le_bytes()); // opt hdr size
        let sec = 0x80 + 24 + 0x10;
        buf[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes()); // raw size
        buf[sec + 20..sec + 24].copy_from_slice(&0x400u32.to_le_bytes()); // raw ptr
        assert_eq!(pe_overlay_offset(&buf), Some(0x600));
    }

    #[test]
    fn allowlist_matcher_blocks_traversal_and_matches_exact_subpath() {
        let spec = OfficialFileSpec {
            name: "MiScreenShare.exe".into(),
            sha256: "0".repeat(64),
            size_bytes: 1,
            file_version: "1.0.0.999".into(),
        };
        let mut map = BTreeMap::new();
        map.insert("miscreenshare.exe".into(), &spec);

        assert_eq!(
            match_allowlisted_name(
                "resources\\native-interconnect\\win32\\MiScreenShare.exe",
                "resources/native-interconnect/win32",
                &map
            ),
            Some("MiScreenShare.exe".into())
        );
        assert!(
            match_allowlisted_name(
                "resources/native-interconnect/win32/../MiScreenShare.exe",
                "resources/native-interconnect/win32",
                &map
            )
            .is_none()
        );
        assert!(
            match_allowlisted_name(
                "resources/native-interconnect/win32/sub/MiScreenShare.exe",
                "resources/native-interconnect/win32",
                &map
            )
            .is_none()
        );
        assert!(validate_safe_filename("../evil.dll").is_err());
        assert!(validate_safe_filename("a/b.dll").is_err());
        assert!(validate_safe_filename("MiScreenShare.exe").is_ok());
    }

    #[test]
    fn manifest_template_parses_cleanly() {
        let raw = include_str!("../../manifest.template.json");
        let parsed: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed.id, "mi-mirror");
        assert_eq!(parsed.api_version, "mirror-ipc-v1");
        assert_eq!(parsed.official_dependencies.files.len(), 15);
    }
}
