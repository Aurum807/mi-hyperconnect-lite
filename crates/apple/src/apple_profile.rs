//! The OS share sheet selects its icon and subtitle from the certified device type.
//! Registration is always explicit. Never alter an existing PC identity.
use anyhow::{Result, ensure};
use mi_core::{Account, DeviceProfile};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
    time::Duration,
};

pub fn profile(value: &str) -> Result<DeviceProfile> {
    match value {
        #[cfg(target_os = "macos")]
        "macbook" => Ok(DeviceProfile::MacBook),
        #[cfg(target_os = "ios")]
        "ipad" => Ok(DeviceProfile::Ipad),
        _ => anyhow::bail!("不支持此设备类型"),
    }
}

pub async fn load(identity: &Path, kind: DeviceProfile) -> Result<Account> {
    let original = Account::load(identity).await?;
    let dir = identity.join(kind.slug());
    ensure!(!identity.is_symlink() && !dir.is_symlink(), "身份目录无效");
    let account = Account::load_profile(&dir, kind).await?;
    ensure!(original.uid == account.uid, "本机身份不属于同一账号");
    Ok(account)
}

pub async fn register(identity: &Path, kind: DeviceProfile) -> Result<Account> {
    ensure!(profile(kind.slug())? == kind, "设备类型不匹配");
    ensure!(!identity.is_symlink(), "身份目录无效");
    let _original = Account::load(identity).await?;
    let dir = identity.join(kind.slug());
    ensure!(!dir.is_symlink(), "身份目录无效");
    if !dir.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    // Keep a stable device ID even after a network timeout. A completed
    // registration can be re-selected without making another cloud request.
    if dir.join("cert3.pem").try_exists()? {
        return load(identity, kind).await;
    }
    let original = identity.join("credentials.json");
    let linked = dir.join("credentials.json");
    let src = original.symlink_metadata()?;
    ensure!(src.is_file() && !linked.is_symlink(), "登录文件无效");
    if !linked.try_exists()? {
        fs::hard_link(&original, &linked)?;
    }
    let dst = linked.symlink_metadata()?;
    ensure!(
        dst.is_file() && (src.dev(), src.ino()) == (dst.dev(), dst.ino()),
        "请检查原登录状态"
    );
    tokio::time::timeout(
        Duration::from_secs(35),
        Account::register_profile(&dir, kind),
    )
    .await??;
    load(identity, kind).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_only_supports_native_kind() {
        for invalid in ["", "pc", "other-pc", "12", "14", "../macbook"] {
            assert!(profile(invalid).is_err());
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(profile("macbook").unwrap(), DeviceProfile::MacBook);
            assert!(profile("ipad").is_err());
        }
    }
}
