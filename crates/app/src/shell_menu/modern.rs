//! Optional integration with the Store build of Custom Context Menu.
use anyhow::Result;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const FAMILY: &str = "7061touchwp.CustomContextMenu_m9vp3t2f55f5t";
// Reserved for this app. Never edit commands by matching their localized titles.
const COMMAND: &str = "Aurum807.MiHyperConnectLite.Send.json";

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetPackagesByPackageFamily(
        family: *const u16,
        count: *mut u32,
        names: *mut *mut u16,
        length: *mut u32,
        buffer: *mut u16,
    ) -> i32;
}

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
    if unsafe { RtlGetVersion(&mut version) } != 0 || version.build < 22000 {
        return false;
    }
    let family: Vec<_> = FAMILY.encode_utf16().chain([0]).collect();
    let (mut count, mut len) = (0, 0);
    // SAFETY: NUL-terminated family, zero capacities and null output buffers
    // request only the sizes for packages registered to the current user.
    let rc = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    rc == 122 && count > 0 // ERROR_INSUFFICIENT_BUFFER
}

fn command_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Packages")
            .join(FAMILY)
            .join("LocalState")
            .join("custom_commands")
            .join(COMMAND),
    )
}

pub fn modern_status() -> &'static str {
    if !supported() {
        "不适用或未安装 Custom Context Menu"
    } else if command_path().is_some_and(|p| p.is_file()) {
        "已写入配置"
    } else {
        "未注册"
    }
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

fn write_command(path: &Path, exe: &str, icon: &str) -> Result<()> {
    // JOIN supplies each quoted path. Only a single selection needs explicit quotes.
    let command = serde_json::json!({
        "title": super::imp::MENU_LABEL, "index": 1, "exe": exe, "icon": icon,
        "param": "--send-ui \"{path}\"", "acceptDirectoryFlag": 1,
        "acceptFileFlag": 4, "acceptExts": "*", "acceptMultipleFilesFlag": 2,
        "pathDelimiter": " ", "paramForMultipleFiles": "--send-ui {path}",
        "showWindowFlag": 0, "runAsFlag": 0
    });
    let data = serde_json::to_vec_pretty(&command)?;
    if fs::read(path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    replace(path, &data)
}

pub(super) fn install(exe: &str, icon: &str) -> Result<()> {
    if supported()
        && let Some(path) = command_path()
    {
        write_command(&path, exe, icon)?;
    }
    Ok(())
}

fn remove_command(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

pub(super) fn remove() -> Result<()> {
    if let Some(path) = command_path() {
        remove_command(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_lifecycle_preserves_other_commands() -> Result<()> {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join(COMMAND);
        write_command(&path, "old.exe", "old.ico")?;
        let other = dir.join("用小米互传发送.json");
        fs::write(&other, b"{}")?;
        let exe = r"D:\测试 文件\mi-hyperconnect.exe";
        write_command(&path, exe, "new.ico")?;
        let item: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(item["exe"], exe);
        assert_eq!(item["icon"], "new.ico");
        assert_eq!(item["param"], "--send-ui \"{path}\"");
        assert_eq!(item["paramForMultipleFiles"], "--send-ui {path}");
        remove_command(&path)?;
        remove_command(&path)?;
        assert!(!path.exists());
        assert_eq!(fs::read(&other)?, b"{}");
        fs::remove_file(other)?;
        fs::remove_dir(dir)?;
        Ok(())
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
