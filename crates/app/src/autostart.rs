//! Cross-platform auto-start helper (Windows HKCU Run / Linux XDG autostart `.desktop`).
use anyhow::Result;

pub fn set_enabled(enabled: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "windows")]
    {
        use std::process::Command;
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let name = "MiHyperConnectLite";
        if enabled {
            let cmd = format!("\"{}\" --daemon", exe.display());
            let mut c = Command::new("reg");
            c.args(["add", key, "/v", name, "/t", "REG_SZ", "/d", &cmd, "/f"]);
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let out = c.output()?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!(
                    "reg add autostart failed ({}): {}",
                    out.status,
                    stderr.trim()
                );
            }
        } else {
            let mut c = Command::new("reg");
            c.args(["delete", key, "/v", name, "/f"]);
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            let out = c.output()?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                tracing::debug!(
                    "reg delete autostart exited {} (may already be absent): {}",
                    out.status,
                    stderr.trim()
                );
            }
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"))
            })
            .ok_or_else(|| anyhow::anyhow!("cannot locate ~/.config"))?;
        let dir = base.join("autostart");
        let file = dir.join("mi-hyperconnect.desktop");
        if enabled {
            std::fs::create_dir_all(&dir)?;
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=Mi HyperConnect Lite\nExec=\"{}\" --daemon\nX-GNOME-Autostart-enabled=true\nNoDisplay=false\n",
                exe.display()
            );
            std::fs::write(file, content)?;
        } else if file.exists() {
            std::fs::remove_file(file)?;
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (enabled, exe);
        Ok(())
    }
}
