fn main() {
    println!("cargo::rustc-check-cfg=cfg(mobile)");
    println!("cargo::rustc-check-cfg=cfg(desktop)");
    println!("cargo::rerun-if-env-changed=PKG_CONFIG_PATH");
    #[cfg(feature = "tauri-runtime")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
            emit_appindicator_rpath();
        }
        tauri_build::build();
    }
}

#[cfg(feature = "tauri-runtime")]
fn emit_appindicator_rpath() {
    for pkg in ["ayatana-appindicator3-0.1", "appindicator3-0.1"] {
        let Ok(output) = std::process::Command::new("pkg-config")
            .args(["--variable=libdir", pkg])
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let libdir = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !libdir.is_empty() && std::path::Path::new(&libdir).is_dir() {
            println!("cargo::rustc-link-arg=-Wl,-rpath,{libdir}");
            break;
        }
    }
}
