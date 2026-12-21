use flowy_core::fs;
use std::path::PathBuf;

pub fn is_enabled() -> bool {
    path().is_some_and(fs::is_file)
}

pub fn refresh() -> Result<(), String> {
    let path = path().ok_or_else(|| "autostart is unsupported".to_owned())?;
    let body = launch_body()?;
    #[cfg(windows)]
    if crate::is_windows_package(crate::brand().bundle_id) {
        return check_owner(&path, body.as_bytes());
    }
    refresh_file(&path, body.as_bytes()).map_err(|error| error.to_string())
}

fn refresh_file(path: &std::path::Path, body: &[u8]) -> std::io::Result<()> {
    if fs::read(path)? != body {
        flowy_core::persistence::atomic_write(path, body)?;
    }
    Ok(())
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let path = path().ok_or_else(|| "autostart is unsupported".to_owned())?;
    #[cfg(windows)]
    if crate::is_windows_package(crate::brand().bundle_id) && fs::is_file(&path)
    {
        check_owner(&path, launch_body()?.as_bytes())?;
    }
    if enabled {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let body = launch_body()?;
        flowy_core::persistence::atomic_write(&path, body.as_bytes())
            .map_err(|error| error.to_string())?;
    } else if fs::is_file(&path) {
        fs::remove_file(&path).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = directories::UserDirs::new()?.home_dir().to_path_buf();
        Some(
            home.join("Library/LaunchAgents")
                .join(format!("{}.plist", crate::brand().bundle_id)),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let home = directories::UserDirs::new()?.home_dir().to_path_buf();
        Some(
            home.join(".config/autostart")
                .join(format!("{}.desktop", crate::brand().url_scheme)),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = directories::BaseDirs::new()?.data_dir().to_path_buf();
        Some(
            base.join("Microsoft/Windows/Start Menu/Programs/Startup")
                .join(format!("{}.cmd", crate::brand().url_scheme)),
        )
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    )))]
    {
        None
    }
}

#[cfg(windows)]
fn package_launcher() -> Option<&'static str> {
    match crate::brand().bundle_id {
        "com.Flowy.Studio.Preview" => Some(
            r"%LOCALAPPDATA%\Programs\FlowyStudio.1.8.Preview\FlowyPreview.exe",
        ),
        "com.Flowy.Studio" => {
            Some(r"%LOCALAPPDATA%\Programs\FlowyStudio\FlowyStudio.exe")
        }
        _ => None,
    }
}

#[cfg(windows)]
fn check_owner(path: &std::path::Path, body: &[u8]) -> Result<(), String> {
    flowy_core::persistence::ensure_no_symlink_components(path)
        .map_err(|err| err.to_string())?;
    if fs::read(path).map_err(|err| err.to_string())? != body {
        return Err(
            "Windows startup file belongs to another application".into()
        );
    }
    Ok(())
}

fn launch_body() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe = exe.display().to_string();
    #[cfg(target_os = "macos")]
    {
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
"#,
            crate::brand().bundle_id,
            xml_escape(&exe),
        ))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\n",
            crate::brand().product,
            exe.replace('"', "\\\""),
        ))
    }
    #[cfg(target_os = "windows")]
    {
        Ok(format!(
            "@echo off\r\nstart \"\" \"{}\"\r\n",
            package_launcher().unwrap_or(&exe).replace('"', "")
        ))
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    )))]
    {
        let _ = exe;
        Err("autostart is unsupported".into())
    }
}

#[cfg(target_os = "macos")]
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
#[cfg(windows)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::refresh_file;

    #[test]
    fn failed_launcher_replacement_keeps_the_current_contents() {
        const FILE_SHARE_READ: u32 = 1;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "flowy-autostart-{}-{stamp}.cmd",
            std::process::id()
        ));
        fs::write(&path, b"old launcher").unwrap();
        let in_use = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        assert!(refresh_file(&path, b"new launcher").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old launcher");
        drop(in_use);
        refresh_file(&path, b"new launcher").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new launcher");
        fs::remove_file(path).unwrap();
    }
}
