//! Shared by both Windows build scripts. Only explicit package builds opt in.
#[derive(Clone, Copy)]
pub struct WindowsPackage {
    pub product: &'static str,
    pub filename: &'static str,
    pub bundle: &'static str,
    pub scheme: &'static str,
}

pub fn selected() -> Option<WindowsPackage> {
    use std::env;
    println!("cargo:rerun-if-env-changed=FLOWY_WINDOWS_CHANNEL");
    let channel = env::var("FLOWY_WINDOWS_CHANNEL").ok()?;
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("windows"));
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").as_deref(), Ok("x86_64"));
    assert_eq!(
        env::var("FLOWY_BRAND").as_deref().unwrap_or("flowy"),
        "flowy"
    );
    if channel == "preview" {
        Some(WindowsPackage {
            product: "Flowy Studio 1.8 Preview",
            filename: "FlowyPreview.exe",
            bundle: "com.Flowy.Studio.Preview",
            scheme: "flowystudio-preview",
        })
    } else {
        assert_eq!(channel, "stable", "expected preview or stable");
        Some(WindowsPackage {
            product: "Flowy Studio",
            filename: "FlowyStudio.exe",
            bundle: "com.Flowy.Studio",
            scheme: "flowystudio",
        })
    }
}
