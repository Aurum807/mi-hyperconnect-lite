//! `mi-mirror-linux` — Linux Mirror ("妙享桌面") plugin process.
//!
//! The implementation only builds on Linux (ALSA + FFmpeg system libraries).
//! On other platforms the binary is a stub that reports the platform requirement.

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("mi-mirror-linux is only supported on Linux");
    std::process::exit(1);
}
