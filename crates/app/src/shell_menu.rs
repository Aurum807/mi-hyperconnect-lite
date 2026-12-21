//! Windows Explorer integration:
//! - Second-layer classic context menu ("显示更多选项" -> "用小米互联发送")
//! - First-layer "发送到" (`SendTo\小米互联发送.lnk`)
//!
//! Uses pure Win32 Registry API (`advapi32`) so `*` in `HKCU\Software\Classes\*\shell`
//! is never misinterpreted as a shell wildcard.

#[cfg(target_os = "windows")]
mod imp {
    use anyhow::Result;
    use std::{
        ffi::OsStr,
        os::windows::{ffi::OsStrExt, process::CommandExt},
        path::PathBuf,
        process::Command,
    };

    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001
    const KEY_WRITE: u32 = 0x20006;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const MENU_LABEL: &str = "用小米互联发送";
    const STAR_SUBKEY: &str = r"Software\Classes\*\shell\MiHyperConnectLiteSend";
    const DIR_SUBKEY: &str = r"Software\Classes\Directory\shell\MiHyperConnectLiteSend";
    const SENDTO_NAME: &str = "小米互联发送.lnk";

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegCreateKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const core::ffi::c_void,
            phk_result: *mut isize,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegSetValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegDeleteTreeW(hkey: isize, lp_sub_key: *const u16) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn set_sz(subkey: &str, name: Option<&str>, val: &str) -> Result<()> {
        let sk_w = to_wide(subkey);
        let mut hkey: isize = 0;
        // SAFETY: `sk_w` is NUL-terminated UTF-16 and `hkey` points to writable stack storage.
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sk_w.as_ptr(),
                0,
                core::ptr::null(),
                0,
                KEY_WRITE,
                core::ptr::null(),
                &mut hkey,
                core::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            anyhow::bail!("RegCreateKeyExW({subkey}) failed: {rc}");
        }
        let name_w = name.map(to_wide);
        let val_w = to_wide(val);
        // SAFETY: `hkey` is open; `name_w` (if any) and `val_w` are NUL-terminated UTF-16 buffers.
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ref().map_or(core::ptr::null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                val_w.as_ptr() as *const u8,
                (val_w.len() * 2) as u32,
            )
        };
        // SAFETY: `hkey` was created/opened above and is closed once.
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if rc2 != ERROR_SUCCESS {
            anyhow::bail!("RegSetValueExW({subkey}) failed: {rc2}");
        }
        Ok(())
    }

    fn read_default_sz(subkey: &str) -> Option<String> {
        let sk_w = to_wide(subkey);
        let mut hkey: isize = 0;
        // SAFETY: `sk_w` is NUL-terminated UTF-16 and `hkey` is writable stack storage.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sk_w.as_ptr(), 0, KEY_READ, &mut hkey) }
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut len: u32 = 0;
        let mut kind: u32 = 0;
        // SAFETY: Null data buffer queries required byte length without writing.
        let q1 = unsafe {
            RegQueryValueExW(
                hkey,
                core::ptr::null(),
                core::ptr::null_mut(),
                &mut kind,
                core::ptr::null_mut(),
                &mut len,
            )
        };
        if q1 != ERROR_SUCCESS || kind != REG_SZ || !(2..=8192).contains(&len) {
            // SAFETY: `hkey` was opened by `RegOpenKeyExW` above.
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        // SAFETY: `buf` holds at least `len` writable bytes matching `len` passed to Win32.
        let q2 = unsafe {
            RegQueryValueExW(
                hkey,
                core::ptr::null(),
                core::ptr::null_mut(),
                &mut kind,
                buf.as_mut_ptr() as *mut u8,
                &mut len,
            )
        };
        // SAFETY: `hkey` was opened by `RegOpenKeyExW` above and is closed once.
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if q2 != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    fn sendto_lnk_path() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        Some(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("SendTo")
                .join(SENDTO_NAME),
        )
    }

    fn ps_quote(s: &str) -> String {
        s.replace('\'', "''")
    }

    fn create_sendto_shortcut(exe: &str, lnk: &std::path::Path) -> Result<()> {
        if let Some(parent) = lnk.parent() {
            mi_core::warn_on_err!(
                std::fs::create_dir_all(parent),
                "failed to create SendTo directory {}",
                parent.display()
            );
        }
        let work_dir = std::path::Path::new(exe)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let lnk_str = lnk.display().to_string();
        let script = format!(
            "$ws=New-Object -ComObject WScript.Shell; $s=$ws.CreateShortcut('{lnk}'); $s.TargetPath='{exe}'; $s.Arguments='--send-ui'; $s.WorkingDirectory='{wd}'; $s.IconLocation='{exe},0'; $s.Save()",
            lnk = ps_quote(&lnk_str),
            exe = ps_quote(exe),
            wd = ps_quote(&work_dir),
        );
        let status = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if !status.success() {
            anyhow::bail!("failed to create SendTo shortcut: {status}");
        }
        Ok(())
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        if enabled {
            let exe = std::env::current_exe()?;
            let exe_str = exe.display().to_string();
            let icon_val = format!("{exe_str},0");
            let cmd_val = format!("\"{exe_str}\" --send-ui \"%1\"");
            for base in [STAR_SUBKEY, DIR_SUBKEY] {
                set_sz(base, None, MENU_LABEL)?;
                set_sz(base, Some("Icon"), &icon_val)?;
                set_sz(base, Some("MultiSelectModel"), "Player")?;
                set_sz(&format!(r"{base}\command"), None, &cmd_val)?;
            }
            if let Some(lnk) = sendto_lnk_path() {
                create_sendto_shortcut(&exe_str, &lnk)?;
            }
        } else {
            for base in [STAR_SUBKEY, DIR_SUBKEY] {
                let w = to_wide(base);
                // SAFETY: `w` is a NUL-terminated UTF-16 subkey path under `HKEY_CURRENT_USER`.
                unsafe {
                    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, w.as_ptr());
                }
            }
            if let Some(lnk) = sendto_lnk_path()
                && lnk.exists()
            {
                let _ = std::fs::remove_file(lnk);
            }
        }
        Ok(())
    }

    /// Ensure Explorer context menu & SendTo point to the current executable path
    /// (runs fast Registry check and only writes if missing or pointing to an old version).
    pub fn ensure_registered(enabled: bool) {
        if !enabled {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let exe_str = exe.display().to_string();
        let expected_cmd = format!("\"{exe_str}\" --send-ui \"%1\"");
        let star_ok = read_default_sz(&format!(r"{STAR_SUBKEY}\command"))
            .is_some_and(|v| v.eq_ignore_ascii_case(&expected_cmd));
        let dir_ok = read_default_sz(&format!(r"{DIR_SUBKEY}\command"))
            .is_some_and(|v| v.eq_ignore_ascii_case(&expected_cmd));
        let lnk_ok = sendto_lnk_path().is_some_and(|p| p.exists());
        if !star_ok || !dir_ok || !lnk_ok {
            if let Err(e) = set_enabled(true) {
                tracing::warn!("register Explorer shell menu failed: {e:#}");
            } else {
                tracing::info!("registered Explorer context menu & SendTo for {exe_str}");
            }
        }
    }

    pub fn registration_status() -> (bool, bool) {
        let ctx_ok = read_default_sz(&format!(r"{STAR_SUBKEY}\command")).is_some()
            && read_default_sz(&format!(r"{DIR_SUBKEY}\command")).is_some();
        let sendto_ok = sendto_lnk_path().is_some_and(|p| p.exists());
        (ctx_ok, sendto_ok)
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use anyhow::Result;
    pub fn set_enabled(_enabled: bool) -> Result<()> {
        Ok(())
    }
    pub fn ensure_registered(_enabled: bool) {}
    pub fn registration_status() -> (bool, bool) {
        (false, false)
    }
}

pub use imp::{ensure_registered, registration_status, set_enabled};
