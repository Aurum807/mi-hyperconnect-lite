fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
        && std::path::Path::new("assets/app.ico").exists()
    {
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        let rc_path = format!("{out_dir}/app.rc");
        let res_path = format!("{out_dir}/app_icon.o");
        let ico_path = std::env::current_dir()
            .expect("cwd")
            .join("assets/app.ico")
            .display()
            .to_string()
            .replace('\\', "/");
        std::fs::write(&rc_path, format!("1 ICON \"{ico_path}\"\n")).expect("write rc");
        if let Ok(status) = std::process::Command::new("windres")
            .args([&rc_path, "-O", "coff", "-o", &res_path])
            .status()
            && status.success()
        {
            println!("cargo:rustc-link-arg={res_path}");
        }
    }
}
