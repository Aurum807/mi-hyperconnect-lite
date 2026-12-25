//! Windows Explorer integration:
//! - Second-layer classic context menu ("显示更多选项" -> "用小米互联发送")
//! - "发送到" (`SendTo\小米互联发送.lnk`)
//! - Windows 11 via the optional Custom Context Menu Store app.
//!
//! Uses pure Win32 Registry API (`advapi32`) so `*` in `HKCU\Software\Classes\*\shell`
//! is never misinterpreted as a shell wildcard.

#[cfg(windows)]
mod modern;

#[cfg(any(target_os = "windows", test))]
const MAX_LNK_SCAN_BYTES: usize = 64 * 1024;

#[cfg(any(target_os = "windows", test))]
fn u16_ascii_lower(u: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&u) {
        u + 32
    } else {
        u
    }
}

#[cfg(any(target_os = "windows", test))]
fn is_ascii_path_boundary(b: u8) -> bool {
    b == 0 || b.is_ascii_whitespace() || b == b'"'
}

#[cfg(any(target_os = "windows", test))]
fn is_utf16_path_boundary(u: u16) -> bool {
    if u <= 0x7f {
        is_ascii_path_boundary(u as u8)
    } else {
        char::from_u32(u32::from(u)).is_some_and(char::is_whitespace)
    }
}

#[cfg(any(target_os = "windows", test))]
fn contains_subslice_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let max_start = haystack.len() - needle.len();
    for start in 0..=max_start {
        let end = start + needle.len();
        let start_ok = start == 0 || is_ascii_path_boundary(haystack[start - 1]);
        let end_ok = end == haystack.len() || is_ascii_path_boundary(haystack[end]);
        if start_ok && end_ok && haystack[start..end].eq_ignore_ascii_case(needle) {
            return true;
        }
    }
    false
}

#[cfg(any(target_os = "windows", test))]
fn contains_utf16le_ci(haystack: &[u8], needle_utf16: &[u16]) -> bool {
    let needle_bytes = needle_utf16.len().saturating_mul(2);
    if needle_utf16.is_empty() || haystack.len() < needle_bytes {
        return false;
    }
    for offset in [0usize, 1usize] {
        if haystack.len() < offset + needle_bytes {
            continue;
        }
        let aligned = &haystack[offset..];
        let units = aligned.len() / 2;
        if units < needle_utf16.len() {
            continue;
        }
        let max_start = units - needle_utf16.len();
        for start in 0..=max_start {
            let start_ok = if start == 0 {
                offset == 0 || (offset == 1 && is_ascii_path_boundary(haystack[0]))
            } else {
                let sp = (start - 1) * 2;
                let prev_u16 = u16::from_le_bytes([aligned[sp], aligned[sp + 1]]);
                is_utf16_path_boundary(prev_u16)
            };
            if !start_ok {
                continue;
            }
            let base = start * 2;
            let matched = needle_utf16.iter().enumerate().all(|(idx, &want)| {
                let p = base + idx * 2;
                let got = u16::from_le_bytes([aligned[p], aligned[p + 1]]);
                u16_ascii_lower(got) == u16_ascii_lower(want)
            });
            if matched {
                let end_idx = start + needle_utf16.len();
                let end_ok = if end_idx == units {
                    end_idx * 2 == aligned.len()
                } else {
                    let ep = end_idx * 2;
                    let next_u16 = u16::from_le_bytes([aligned[ep], aligned[ep + 1]]);
                    is_utf16_path_boundary(next_u16)
                };
                if end_ok {
                    return true;
                }
            }
        }
    }
    false
}

/// Checks whether the first 64 KiB of a `.lnk` buffer contains `exe_str`
/// as ASCII or UTF-16LE (case-insensitively on ASCII letters).
#[cfg(any(target_os = "windows", test))]
fn bytes_contain_exe_path(bytes: &[u8], exe_str: &str) -> bool {
    if exe_str.is_empty() {
        return false;
    }
    let data = &bytes[..bytes.len().min(MAX_LNK_SCAN_BYTES)];
    if exe_str.is_ascii() && contains_subslice_ascii_ci(data, exe_str.as_bytes()) {
        return true;
    }
    let needle_utf16: Vec<u16> = exe_str.encode_utf16().collect();
    contains_utf16le_ci(data, &needle_utf16)
}

#[cfg(target_os = "windows")]
mod imp {
    use anyhow::Result;
    use std::{
        ffi::OsStr,
        io::Read,
        os::windows::{ffi::OsStrExt, process::CommandExt},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001
    const KEY_WRITE: u32 = 0x20006;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub(super) const MENU_LABEL: &str = "用小米互联发送";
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

    fn read_sz(subkey: &str, name: Option<&str>) -> Option<String> {
        let name = name.map(to_wide);
        let value = name.as_ref().map_or(core::ptr::null(), |v| v.as_ptr());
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
                value,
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
                value,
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
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                    out.push(ch);
                    out.push(ch);
                }
                c => out.push(c),
            }
        }
        out
    }

    fn system_powershell_exe() -> PathBuf {
        let root = std::env::var_os("SystemRoot")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        PathBuf::from(root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe")
    }

    fn lnk_points_to_exe(lnk: &Path, exe_str: &str) -> bool {
        let Ok(file) = std::fs::File::open(lnk) else {
            return false;
        };
        let mut buf = Vec::new();
        if file
            .take(super::MAX_LNK_SCAN_BYTES as u64)
            .read_to_end(&mut buf)
            .is_err()
        {
            return false;
        }
        super::bytes_contain_exe_path(&buf, exe_str)
    }

    fn create_sendto_shortcut(exe: &str, lnk: &Path, icon: &str) -> Result<()> {
        const TIMEOUT: Duration = Duration::from_secs(10);
        if let Some(parent) = lnk.parent() {
            mi_core::warn_on_err!(
                std::fs::create_dir_all(parent),
                "failed to create SendTo directory {}",
                parent.display()
            );
        }
        let work_dir = Path::new(exe)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let lnk_str = lnk.display().to_string();
        let script = format!(
            "$ws=New-Object -ComObject WScript.Shell; $s=$ws.CreateShortcut('{lnk}'); $s.TargetPath='{exe}'; $s.Arguments='--send-ui'; $s.WorkingDirectory='{wd}'; $s.IconLocation='{icon}'; $s.Save()",
            icon = ps_quote(icon),
            lnk = ps_quote(&lnk_str),
            exe = ps_quote(exe),
            wd = ps_quote(&work_dir),
        );
        let mut child = Command::new(system_powershell_exe())
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        anyhow::bail!("powershell shortcut creation timed out after 10s");
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err.into());
                }
            }
        };
        if !status.success() {
            anyhow::bail!("failed to create SendTo shortcut: {status}");
        }
        Ok(())
    }

    fn register_classic(exe_str: &str, icon_val: &str, repair: bool) -> Result<()> {
        let cmd_val = format!("\"{exe_str}\" --send-ui \"%1\"");
        let mut changed = false;
        for base in [STAR_SUBKEY, DIR_SUBKEY] {
            if repair
                && read_sz(&format!(r"{base}\command"), None).as_deref() == Some(&cmd_val)
                && read_sz(base, Some("Icon")).as_deref() == Some(icon_val)
            {
                continue;
            }
            changed = true;
            set_sz(base, None, MENU_LABEL)?;
            set_sz(base, Some("Icon"), icon_val)?;
            set_sz(base, Some("MultiSelectModel"), "Player")?;
            set_sz(&format!(r"{base}\command"), None, &cmd_val)?;
        }
        if let Some(lnk) = sendto_lnk_path()
            && (!repair || changed || !lnk_points_to_exe(&lnk, exe_str))
        {
            create_sendto_shortcut(exe_str, &lnk, icon_val)?;
        }
        Ok(())
    }

    fn register(repair: bool) -> Result<()> {
        let exe = std::env::current_exe()?;
        let exe = exe.display().to_string();
        let icon = super::modern::menu_icon().unwrap_or_else(|e| {
            tracing::warn!("Cannot cache Explorer icon: {e:#}");
            format!("{exe},0")
        });
        let classic = register_classic(&exe, &icon, repair);
        if let Err(e) = super::modern::install(&exe, &icon) {
            tracing::warn!("Custom Context Menu registration failed: {e:#}");
        }
        classic
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        if enabled {
            return register(false);
        }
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
        super::modern::remove()
    }

    /// Ensure Explorer context menu & SendTo point to the current executable path
    /// (runs fast Registry check and only writes if missing or pointing to an old version).
    pub fn ensure_registered(enabled: bool) {
        let result = if enabled {
            register(true)
        } else {
            super::modern::remove()
        };
        if let Err(e) = result {
            tracing::warn!("reconcile Explorer shell menu failed: {e:#}");
        }
    }

    pub fn registration_status() -> (bool, bool) {
        let ctx_ok = read_sz(&format!(r"{STAR_SUBKEY}\command"), None).is_some()
            && read_sz(&format!(r"{DIR_SUBKEY}\command"), None).is_some();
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
}

#[cfg(target_os = "windows")]
pub use imp::registration_status;
pub use imp::{ensure_registered, set_enabled};
#[cfg(windows)]
pub use modern::modern_status;

#[cfg(test)]
mod tests {
    use super::*;

    fn to_utf16le_bytes(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn bytes_contain_exe_path_matches_ascii_case_insensitively() {
        let exe = r"C:\Apps\MiHyperConnect\mi-hyperconnect.exe";
        let mut buf = vec![0u8; 32];
        buf.extend_from_slice(br"c:\apps\mihyperconnect\MI-HYPERCONNECT.EXE");
        buf.push(0);
        assert!(bytes_contain_exe_path(&buf, exe));
    }

    #[test]
    fn bytes_contain_exe_path_matches_utf16le_even_and_odd_alignment() {
        let exe = r"C:\Users\张三\App\mi-hyperconnect.exe";
        let upper_ascii = r"c:\users\张三\app\MI-HYPERCONNECT.EXE";
        let mut even = vec![0u8; 16];
        even.extend_from_slice(&to_utf16le_bytes(upper_ascii));
        assert!(bytes_contain_exe_path(&even, exe));

        let mut odd = vec![0u8; 17];
        odd.extend_from_slice(&to_utf16le_bytes(upper_ascii));
        assert!(bytes_contain_exe_path(&odd, exe));
    }

    #[test]
    fn bytes_contain_exe_path_rejects_non_match_empty_and_past_cap() {
        let exe = r"C:\Apps\v2.2.3\mi-hyperconnect.exe";
        let old = to_utf16le_bytes(r"C:\Apps\v2.2.2\mi-hyperconnect.exe");
        assert!(!bytes_contain_exe_path(&old, exe));
        assert!(!bytes_contain_exe_path(&old, ""));

        let mut beyond_cap = vec![0u8; MAX_LNK_SCAN_BYTES];
        beyond_cap.extend_from_slice(exe.as_bytes());
        assert!(!bytes_contain_exe_path(&beyond_cap, exe));
    }

    #[test]
    fn bytes_contain_exe_path_rejects_prefix_spoofs_and_requires_boundary() {
        let exe = r"C:\Apps\v2.2.3\mi-hyperconnect.exe";
        for spoof in [
            r"C:\Apps\v2.2.3\mi-hyperconnect.exe.bak",
            r"C:\Apps\v2.2.3\mi-hyperconnect.exe2",
            r"C:\Apps\v2.2.3\mi-hyperconnect.exe,evil.exe",
        ] {
            assert!(
                !bytes_contain_exe_path(spoof.as_bytes(), exe),
                "ASCII spoof should fail: {spoof}"
            );
            assert!(
                !bytes_contain_exe_path(&to_utf16le_bytes(spoof), exe),
                "UTF-16LE spoof should fail: {spoof}"
            );
        }
        let mut trailing_dot = to_utf16le_bytes(exe);
        trailing_dot.push(b'.');
        assert!(!bytes_contain_exe_path(&trailing_dot, exe));

        for valid in [
            exe.to_string(),
            format!("{exe}\0rest"),
            format!("{exe} --send-ui"),
            format!("\"{exe}\" --send-ui"),
        ] {
            assert!(
                bytes_contain_exe_path(valid.as_bytes(), exe),
                "ASCII valid boundary should match: {valid:?}"
            );
            assert!(
                bytes_contain_exe_path(&to_utf16le_bytes(&valid), exe),
                "UTF-16LE valid boundary should match: {valid:?}"
            );
        }

        // Later valid occurrence still matches after an earlier prefix spoof.
        let combined = format!("{exe}.bak\0{exe}\0");
        assert!(bytes_contain_exe_path(combined.as_bytes(), exe));
        assert!(bytes_contain_exe_path(&to_utf16le_bytes(&combined), exe));
    }

    #[test]
    fn bytes_contain_exe_path_rejects_start_boundary_spoofs() {
        let exe = r"C:\Apps\v2.2.3\mi-hyperconnect.exe";
        for spoof in [
            format!(r"\\server\{exe}"),
            format!(r"evil{exe}"),
            format!(r"X:\fake\{exe}"),
        ] {
            assert!(
                !bytes_contain_exe_path(spoof.as_bytes(), exe),
                "ASCII start spoof should fail: {spoof}"
            );
            assert!(
                !bytes_contain_exe_path(&to_utf16le_bytes(&spoof), exe),
                "UTF-16LE start spoof should fail: {spoof}"
            );
        }
        let mut odd_spoof = vec![b'x'];
        odd_spoof.extend_from_slice(&to_utf16le_bytes(exe));
        assert!(!bytes_contain_exe_path(&odd_spoof, exe));

        let mut odd_valid = vec![0u8];
        odd_valid.extend_from_slice(&to_utf16le_bytes(exe));
        assert!(bytes_contain_exe_path(&odd_valid, exe));
    }
}
