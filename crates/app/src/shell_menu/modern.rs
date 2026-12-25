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

fn package(action: &str) -> Result<String> {
    let output = Command::new(super::imp::system_powershell_exe())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("package.ps1"),
        ])
        .env("MI_MENU_ACTION", action)
        .env("MI_MENU_ROOT", std::env::current_exe()?.parent().unwrap())
        .creation_flags(0x0800_0000)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "Explorer package {action} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub fn modern_status() -> &'static str {
    if !supported() {
        return "不适用";
    }
    match package("Status").as_deref() {
        Ok("Installed") => "已注册",
        Ok("Missing") => "未注册",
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
    fn explorer_icon_decodes_as_rgba() -> Result<()> {
        let icon = image::load_from_memory_with_format(&icon_bytes()?, image::ImageFormat::Ico)?;
        assert_eq!(
            icon.to_rgba8().into_raw(),
            crate::icon::build_brand_rgba(256).0
        );
        Ok(())
    }
}
