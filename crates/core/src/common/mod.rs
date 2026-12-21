//! Infrastructure shared by every layer: errors, time, private file storage and pure-Rust AES-256-GCM.
pub mod logging;
pub use crate::paths;
pub use anyhow::{Error, Result};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use anyhow::ensure;
use rand::RngCore;
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

/// Logs a non-fatal error with context instead of silently swallowing it via `let _ =`.
#[doc(hidden)]
pub fn log_warn_err(context: &str, err: &dyn std::fmt::Display) {
    tracing::warn!("{context}: {err}");
}

/// Logs a warning when a `Result` expression evaluates to `Err`.
#[macro_export]
macro_rules! warn_on_err {
    ($expr:expr, $($arg:tt)+) => {
        if let Err(ref __err) = $expr {
            $crate::common::log_warn_err(&format!($($arg)+), __err);
        }
    };
}

/// Acquires a `std::sync::Mutex`, logging and recovering if a prior holder panicked.
#[inline]
pub fn lock_or_recover<'a, T>(mutex: &'a Mutex<T>, label: &str) -> MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|err| {
        tracing::warn!("mutex `{label}` was poisoned by a previous panic; recovering");
        err.into_inner()
    })
}

pub(crate) fn aes_encrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("invalid AES-256-GCM key length"))?;
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    #[allow(deprecated)]
    let ct_and_tag = cipher
        .encrypt(Nonce::from_slice(&iv), data)
        .map_err(|_| anyhow::anyhow!("AES-256-GCM encryption failed"))?;
    let mut out = Vec::with_capacity(12 + ct_and_tag.len());
    out.extend_from_slice(&iv);
    out.extend_from_slice(&ct_and_tag);
    Ok(out)
}

pub(crate) fn aes_decrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    ensure!(data.len() >= 28, "Truncated AES-GCM packet");
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("invalid AES-256-GCM key length"))?;
    #[allow(deprecated)]
    cipher
        .decrypt(Nonce::from_slice(&data[..12]), &data[12..])
        .map_err(|_| anyhow::anyhow!("AES-256-GCM decryption failed"))
}

pub(crate) fn ensure_private_dir_sync(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
mod win_acl {
    use core::ffi::c_void;
    use std::{fs::File, os::windows::io::AsRawHandle};

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const SDDL_REVISION_1: u32 = 1;
    const SE_FILE_OBJECT: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: isize,
            desired_access: u32,
            token_handle: *mut isize,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: isize,
            token_information_class: u32,
            token_information: *mut u8,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *const c_void, string_sid: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorDacl(
            security_descriptor: *mut c_void,
            dacl_present: *mut i32,
            dacl: *mut *mut c_void,
            dacl_defaulted: *mut i32,
        ) -> i32;
        fn SetSecurityInfo(
            handle: isize,
            object_type: u32,
            security_info: u32,
            psid_owner: *mut c_void,
            psid_group: *mut c_void,
            pdacl: *mut c_void,
            psacl: *mut c_void,
        ) -> u32;
    }

    fn current_user_sid_string() -> Option<String> {
        let mut token: isize = 0;
        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle valid for the current process,
        // and `token` points to valid writable stack storage.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if ok == 0 || token == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        // SAFETY: Null buffer with length 0 queries the required buffer size without writing.
        unsafe {
            let _ = GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                core::ptr::null_mut(),
                0,
                &mut needed,
            );
        }
        if needed == 0 || needed > 64 * 1024 {
            // SAFETY: `token` was successfully opened by `OpenProcessToken` above.
            unsafe {
                let _ = CloseHandle(token);
            }
            return None;
        }
        // Use u64 backing storage so `TOKEN_USER` (`SID_AND_ATTRIBUTES`) is 8-byte aligned.
        let words = (needed as usize).div_ceil(8);
        let mut buf = vec![0u64; words];
        // SAFETY: `buf` has capacity >= `needed` bytes and 8-byte alignment for `TOKEN_USER`.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr().cast::<u8>(),
                (words * 8) as u32,
                &mut needed,
            )
        };
        // SAFETY: `token` is no longer needed after querying user SID.
        unsafe {
            let _ = CloseHandle(token);
        }
        if ok == 0 {
            return None;
        }
        // SAFETY: `TOKEN_USER` begins with `PSID User.Sid` at offset 0.
        let sid_ptr = unsafe { *(buf.as_ptr().cast::<*const c_void>()) };
        if sid_ptr.is_null() {
            return None;
        }
        let mut str_ptr: *mut u16 = core::ptr::null_mut();
        // SAFETY: `sid_ptr` points inside live `buf` memory; `str_ptr` receives a LocalAlloc string.
        if unsafe { ConvertSidToStringSidW(sid_ptr, &mut str_ptr) } == 0 || str_ptr.is_null() {
            return None;
        }
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 buffer freed via `LocalFree`.
        let sid_string = unsafe {
            let mut len = 0usize;
            while *str_ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(core::slice::from_raw_parts(str_ptr, len));
            let _ = LocalFree(str_ptr.cast::<c_void>());
            s
        };
        (!sid_string.is_empty()).then_some(sid_string)
    }

    /// Replaces the file handle's DACL with a protected DACL granting full control only to
    /// `LOCAL SYSTEM` and the current user (blocking inherited `Users`/`Everyone` ACEs).
    pub(super) fn restrict_file_to_current_user(file: &File) -> std::result::Result<(), u32> {
        let Some(sid) = current_user_sid_string() else {
            return Err(0);
        };
        let sddl = format!("D:P(A;;FA;;;SY)(A;;FA;;;{sid})");
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd: *mut c_void = core::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated UTF-16; `sd` receives a LocalAlloc security descriptor.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                core::ptr::null_mut(),
            )
        } == 0
            || sd.is_null()
        {
            return Err(1);
        }
        let mut present: i32 = 0;
        let mut defaulted: i32 = 0;
        let mut dacl: *mut c_void = core::ptr::null_mut();
        // SAFETY: `sd` is valid until `LocalFree` below; `dacl` borrows from `sd`.
        let ok = unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) };
        let rc = if ok != 0 && present != 0 && !dacl.is_null() {
            // SAFETY: `file.as_raw_handle()` is live for the duration of this call and `dacl`
            // borrows from live `sd`.
            unsafe {
                SetSecurityInfo(
                    file.as_raw_handle() as isize,
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                    dacl,
                    core::ptr::null_mut(),
                )
            }
        } else {
            2
        };
        // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
        unsafe {
            let _ = LocalFree(sd);
        }
        if rc == 0 { Ok(()) } else { Err(rc) }
    }

    #[cfg(test)]
    pub(super) fn read_file_sddl(path: &std::path::Path) -> Option<String> {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn GetNamedSecurityInfoW(
                object_name: *const u16,
                object_type: u32,
                security_info: u32,
                psid_owner: *mut *mut c_void,
                psid_group: *mut *mut c_void,
                pdacl: *mut *mut c_void,
                psacl: *mut *mut c_void,
                psecurity_descriptor: *mut *mut c_void,
            ) -> u32;
            fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd: *mut c_void,
                requested_sddl_revision: u32,
                security_information: u32,
                string_sd: *mut *mut u16,
                string_sd_len: *mut u32,
            ) -> i32;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sd: *mut c_void = core::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; `sd` receives a LocalAlloc descriptor freed below.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                &mut sd,
            )
        };
        if rc != 0 || sd.is_null() {
            return None;
        }
        let mut out_ptr: *mut u16 = core::ptr::null_mut();
        // SAFETY: `sd` is valid until `LocalFree`; `out_ptr` receives a LocalAlloc UTF-16 string.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut out_ptr,
                core::ptr::null_mut(),
            )
        };
        let res = if ok != 0 && !out_ptr.is_null() {
            // SAFETY: `out_ptr` is NUL-terminated UTF-16 allocated by Windows API.
            unsafe {
                let mut len = 0usize;
                while *out_ptr.add(len) != 0 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(core::slice::from_raw_parts(out_ptr, len));
                let _ = LocalFree(out_ptr.cast::<c_void>());
                Some(s)
            }
        } else {
            None
        };
        // SAFETY: `sd` was allocated by `GetNamedSecurityInfoW`.
        unsafe {
            let _ = LocalFree(sd);
        }
        res
    }
}

pub fn write_private_file_sync(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        ensure_private_dir_sync(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let res = (|| -> Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // GENERIC_WRITE (0x4000_0000) | READ_CONTROL (0x0002_0000) | WRITE_DAC (0x0004_0000)
            opts.access_mode(0x4006_0000);
        }
        let mut file = opts.open(&tmp)?;
        #[cfg(target_os = "windows")]
        if let Err(code) = win_acl::restrict_file_to_current_user(&file) {
            // Non-NTFS volumes (e.g. FAT32/exFAT) do not support DACLs; keep saves working.
            tracing::debug!(
                "could not tighten Windows ACL for {} (code={code})",
                path.display()
            );
        }
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

pub(crate) async fn save_private(path: &Path, data: &[u8]) -> Result<()> {
    let path = path.to_path_buf();
    let data = data.to_vec();
    tokio::task::spawn_blocking(move || write_private_file_sync(&path, &data)).await?
}

pub(crate) fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_or_recover_survives_poisoned_mutex() {
        let mutex = std::sync::Arc::new(Mutex::new(41usize));
        let m2 = mutex.clone();
        let _ = std::thread::spawn(move || {
            let mut g = m2.lock().unwrap();
            *g = 42;
            panic!("intentional poison test");
        })
        .join();
        assert_eq!(*lock_or_recover(&mutex, "test-poison"), 42);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn write_private_file_applies_protected_dacl_on_ntfs() {
        let dir = std::env::temp_dir().join(format!("mhc-acl-{}", uuid::Uuid::new_v4()));
        let file = dir.join("secret.pem");
        write_private_file_sync(&file, b"top-secret").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"top-secret");
        if let Some(sddl) = win_acl::read_file_sddl(&file) {
            assert!(
                sddl.starts_with("D:P"),
                "expected protected DACL (D:P), got: {sddl}"
            );
            assert!(
                sddl.contains(";;;SY"),
                "expected SYSTEM ACE in SDDL: {sddl}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
