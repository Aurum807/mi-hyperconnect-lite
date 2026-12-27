//! Current-user sparse package for the optional Windows 11 Explorer command.
use anyhow::Result;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use std::{fs, os::windows::process::CommandExt, path::Path, process::Command};
#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut VersionInfo) -> i32;
}

#[repr(C)]
struct VersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    service_pack: [u16; 128],
}

fn supported() -> bool {
    let mut version = VersionInfo {
        size: std::mem::size_of::<VersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    // SAFETY: initialized RTL_OSVERSIONINFOW with the required size.
    unsafe { RtlGetVersion(&mut version) == 0 && version.build >= 22000 }
}

fn run_with_timeout(
    mut command: Command,
    limit: std::time::Duration,
) -> Result<std::process::ExitStatus> {
    let mut child = command.spawn()?;
    let deadline = std::time::Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Explorer package operation timed out after {limit:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn package(action: &str) -> Result<bool> {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let limit = Duration::from_secs(if action == "Status" { 5 } else { 45 });
    let deadline = (SystemTime::now().duration_since(UNIX_EPOCH)? + limit).as_secs();
    let mut command = Command::new(super::imp::system_powershell_exe());
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("package.ps1"),
        ])
        .env("MI_MENU_ACTION", action)
        .env("MI_MENU_DEADLINE", deadline.to_string())
        .env("MI_MENU_ROOT", std::env::current_exe()?.parent().unwrap())
        .creation_flags(0x0800_0000);
    let status = run_with_timeout(command, limit)?;
    if action == "Status" && status.code() == Some(3) {
        return Ok(false);
    }
    anyhow::ensure!(
        status.success(),
        "Explorer package {action} failed: {status}"
    );
    Ok(true)
}

pub fn modern_status() -> &'static str {
    if !supported() {
        return "不适用";
    }
    match package("Status") {
        Ok(true) => "已注册",
        Ok(false) => "未注册",
        _ => "检查失败",
    }
}

pub(super) fn install() -> Result<()> {
    if supported() {
        package("Install")?;
    }
    Ok(())
}

pub(super) fn remove() -> Result<()> {
    if supported() {
        package("Remove")?;
    }
    Ok(())
}
fn replace(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::File::create_new(&tmp)?;
    let written = file.write_all(data);
    drop(file);
    if let Err(err) = written.and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(err.into());
    }
    Ok(())
}

fn icon_bytes() -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let (rgba, w, h) = crate::icon::build_brand_rgba(size);
        frames.push(IcoFrame::as_png(
            &rgba,
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(&mut data).encode_images(&frames)?;
    Ok(data)
}

pub(super) fn menu_icon() -> Result<String> {
    let path = mi_core::paths::try_data_dir()?.join("shell-menu-v1.ico");
    if !path.try_exists()? {
        replace(&path, &icon_bytes()?)?;
    }
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_timeout_stops_a_stalled_process() {
        let mut cmd = Command::new(super::super::imp::system_powershell_exe());
        cmd.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .creation_flags(0x0800_0000);
        let start = std::time::Instant::now();
        let err = run_with_timeout(cmd, std::time::Duration::from_millis(300)).unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert!(start.elapsed().as_secs() < 10);
    }

    #[test]
    fn explorer_icon_decodes_as_rgba() -> Result<()> {
        let icon = image::load_from_memory_with_format(&icon_bytes()?, image::ImageFormat::Ico)?;
        assert_eq!(
            icon.to_rgba8().into_raw(),
            crate::icon::build_brand_rgba(256).0
        );
        Ok(())
    }
}
