//! Cross-platform pure-Rust Xiaomi HyperConnect / Lyra LAN core.
//! Zero proprietary Xiaomi binaries, zero OpenSSL, zero FFmpeg.
pub mod common;
pub mod config;
pub mod features;
pub mod identity;
pub mod modules;
pub mod paths;
pub mod pe;
pub mod proximity;
pub mod session;
pub mod storage;
pub mod transport;
pub mod updater;

pub const DEFAULT_DEVICE_NAME: &str = "MiHyperConnect";
/// Effective application version. Windows ARM64 releases independently as `2.7.0`
/// while Windows x64 / Linux retain the workspace package version (`2.7.0-dev.21`).
#[cfg(all(target_os = "windows", target_arch = "aarch64"))]
pub const APP_VERSION: &str = "2.7.0";
#[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub use common::{Error, Result};
pub use config::{
    AppConfig, ClipboardSyncMode, MirrorBackend, TransferSpeedUnit, TrayCustomAction, UpdateSource,
};
pub use features::{clipboard, mirror, mishare};
pub use identity::{
    Account, AccountRecord, AccountStore, Credentials, DeviceProfile, QrLogin, ServiceRegion,
};
pub use mi_proto as protocol;
pub use paths::{StorageHealth, StorageMode};
pub use proximity::WifiCapabilities;
pub use session::{ConnectOptions, LinkKind, Session};
pub use transport::discovery;
