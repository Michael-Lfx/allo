//! Build in an unpublished slot. Python launchers contain absolute paths,
//! so activation swaps a small pointer, never the install directory itself.
use super::{Component, Error, Failure, INVALID, Phase, Programs, Result};
use flowy_core::{
    fs,
    persistence::{atomic_write_durable, ensure_no_symlink_components},
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const INSTALL: Error = Error::Problem(Failure::Installation);
const CHECK: Error = Error::Problem(Failure::Check);
const MAX_EXPANDED: u64 = 2_000_000_000;
const TIMEOUT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(150);

fn checked_path(root: &Path, name: &str) -> Result<PathBuf> {
    let mut result = root.to_owned();
    for segment in name.trim_end_matches('/').split('/') {
        if segment.is_empty()
            || segment.contains(['\\', ':', '\0'])
            || segment.ends_with(['.', ' '])
        {
            return Err(INVALID);
        }
        let stem = segment
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "NUL" | "AUX" | "PRN")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit())
        {
            return Err(INVALID);
        }
        result.push(segment);
    }
    Ok(result)
}

fn extract(
    root: &Path,
    name: &str,
    is_dir: bool,
    reader: &mut impl Read,
    budget: &mut u64,
) -> Result<()> {
    let path = checked_path(root, name)?;
    if is_dir {
        fs::create_dir_all(path)?;
        return Ok(());
    }
    fs::create_dir_all(path.parent().ok_or(INVALID)?)?;
    let copied =
        io::copy(&mut reader.take(*budget + 1), &mut fs::create_new(&path)?)?;
    *budget = budget.checked_sub(copied).ok_or(INVALID)?;
    Ok(())
}

fn unzip(path: &Path, root: &Path) -> Result<()> {
    let mut z = zip::ZipArchive::new(fs::open_regular_reader(path)?)
        .map_err(|_| INVALID)?;
    if z.len() > 50_000 {
        return Err(INVALID);
    }
    let mut budget = MAX_EXPANDED;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|_| INVALID)?;
        if f.is_symlink() || f.enclosed_name().is_none() {
            return Err(INVALID);
        }
        let name = f.name().to_owned();
        extract(root, &name, f.is_dir(), &mut f, &mut budget)?;
    }
    Ok(())
}

fn python_archive(path: &Path, root: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(fs::open_regular_reader(path)?);
    let mut tar = tar::Archive::new(gz);
    let mut budget = MAX_EXPANDED;
    for (index, item) in tar.entries()?.enumerate() {
        let mut f = item?;
        let kind = f.header().entry_type();
        if index >= 50_000 || !(kind.is_file() || kind.is_dir()) {
            return Err(INVALID);
        }
        let name = String::from_utf8(f.path_bytes().into_owned())
            .map_err(|_| INVALID)?;
        extract(root, &name, kind.is_dir(), &mut f, &mut budget)?;
    }
    Ok(())
}

fn command(exe: &Path, cwd: &Path, cache: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .env_remove("NODE_OPTIONS")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("UV_OFFLINE", "1")
        .env("UV_PYTHON_DOWNLOADS", "never")
        .env("UV_CACHE_DIR", cache.join("uv"))
        .env("NPM_CONFIG_UPDATE_NOTIFIER", "false")
        .env("NPM_CONFIG_OFFLINE", "true")
        .env("NPM_CONFIG_CACHE", cache.join("npm"))
        .env("NPM_CONFIG_USERCONFIG", cache.join("empty.npmrc"))
        .env("SAL_DISABLE_OPENCL", "1")
        .env("MPLCONFIGDIR", cache)
        .env("TEMP", cache)
        .env("TMP", cache);
    cmd
}

fn execute(cmd: &mut Command) -> Result<()> {
    #[cfg(test)]
    {
        cmd.stderr(Stdio::inherit()).stdout(Stdio::inherit());
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                tracing::warn!(program=?cmd.get_program(),?status,"runtime subprocess failed");
                Err(INSTALL)
            };
        }
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(INSTALL);
        }
        std::thread::sleep(POLL);
    }
}

fn core(stage: &Path, run: &Path, cache: &Path) -> Result<()> {
    for entry in fs::read_dir(stage)? {
        let path = entry?.path();
        match path.extension().and_then(|x| x.to_str()) {
            Some("zip") => unzip(&path, run)?,
            Some("gz") => python_archive(&path, run)?,
            _ => {}
        }
    }
    let p = Programs::new(run, None);
    execute(
        command(&p.uv, stage, cache)
            .args(["--no-config", "pip", "install", "--python"])
            .arg(&p.python)
            .args(["--no-index", "--find-links"])
            .arg("wheels")
            .args(["--link-mode", "copy", "-r"])
            .arg("requirements.in")
            .arg("-c")
            .arg("requirements.lock"),
    )?;
    let js = run.join("js");
    fs::create_dir(&js)?;
    let raw = include_str!("../npm-offline.json");
    let lock: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| INVALID)?;
    fs::write(js.join("package-lock.json"), raw)?;
    fs::write(js.join("package.json"), lock["packages"][""].to_string())?;
    let npm = p
        .node
        .with_file_name("node_modules")
        .join("npm/bin/npm-cli.js");
    execute(command(&p.node, &js, cache).arg(npm).args([
        "ci",
        "--offline",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
    ]))?;
    Ok(())
}

fn office(stage: &Path, run: &Path, cache: &Path) -> Result<()> {
    let exe = PathBuf::from(std::env::var_os("SystemRoot").ok_or(INSTALL)?)
        .join("System32/msiexec.exe");
    let mut cmd = command(&exe, stage, cache);
    cmd.arg("/a")
        .arg(stage.join("LibreOffice_26.8.3_Win_x86-64.msi"))
        .arg("/qn");
    // MSI parses property assignments itself. Quoting the whole argument
    // instead of just its value opens the Windows Installer usage dialog.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if !run.is_absolute()
            || run.as_os_str().as_encoded_bytes().contains(&b'"')
        {
            return Err(INVALID);
        }
        let mut target = std::ffi::OsString::from("TARGETDIR=\"");
        target.push(run);
        target.push("\"");
        cmd.raw_arg(target);
    }
    #[cfg(not(windows))]
    let _ = run;
    execute(&mut cmd)
}

fn check_core(run: &Path, cache: &Path) -> Result<()> {
    let p = Programs::new(run, None);
    execute(
        command(&p.uv, run, cache)
            .args(["--no-config", "pip", "check", "--python"])
            .arg(&p.python),
    )?;
    execute(command(&p.python, cache, cache).args([
        "-I",
        "-B",
        "-c",
        include_str!("check.py"),
    ]))?;
    let probe = r"
        for (const mod of ['docx', 'pptxgenjs', 'react', 'react-dom/server', 'react-icons/fa']) {
            require(mod);
        }
        require('sharp')({create: {width: 2, height: 2, channels: 3, background: 'white'}})
            .png().toBuffer().catch(() => process.exit(1));
    ";
    execute(
        command(&p.node, cache, cache)
            .env("NODE_PATH", &p.modules)
            .args(["-e", probe]),
    )?;
    execute(command(&p.pandoc, cache, cache).arg("--version"))
}

fn check_office(run: &Path, cache: &Path) -> Result<()> {
    let profile = reqwest::Url::from_directory_path(cache.join("profile"))
        .map_err(|()| CHECK)?;
    fs::write(cache.join("probe.rtf"), r"{\rtf1\ansi Flowy}")?;
    execute(
        command(&run.join("program/soffice.com"), cache, cache)
            // Even headless Writer may show a modal dialog for a disconnected printer.
            .env("SAL_DISABLE_DEFAULTPRINTER", "1")
            .env("SAL_DISABLE_PRINTERLIST", "1")
            .arg(format!("-env:UserInstallation={profile}"))
            .args(["--headless", "--convert-to", "pdf", "probe.rtf"]),
    )?;
    if !fs::read(cache.join("probe.pdf"))?.starts_with(b"%PDF-") {
        return Err(CHECK);
    }
    Ok(())
}

// Detect damage to an installed component independently of the archive cache.
// Only the installer records a baseline, after the signed package passed self-checks.
pub(super) const fn critical_paths(part: Component) -> &'static [&'static str] {
    match part {
        Component::Core => &[
            "python/python.exe",
            "python/python312.dll",
            "python/msvcp140.dll",
            "python/msvcp140_1.dll",
            "uv.exe",
            "node-v26.15.0-win-x64/node.exe",
            "pandoc-3.14/pandoc.exe",
            "python/Lib/site-packages/pypdfium2/__init__.py",
            "js/node_modules/@img/sharp-win32-x64/lib/sharp-win32-x64-0.35.6.node",
            "js/node_modules/@img/sharp-win32-x64/lib/libvips-42.dll",
            "js/node_modules/docx/package.json",
            "js/node_modules/react/package.json",
            "js/node_modules/react-dom/package.json",
            "js/node_modules/react-icons/package.json",
            "js/node_modules/sharp/package.json",
            "python/Lib/site-packages/openpyxl/__init__.py",
            "python/Lib/site-packages/pandas/__init__.py",
            "python/Lib/site-packages/numpy/__init__.py",
            "python/Lib/site-packages/docx/__init__.py",
            "python/Lib/site-packages/pptx/__init__.py",
            "python/Lib/site-packages/markitdown/__init__.py",
            "js/node_modules/pptxgenjs/package.json",
        ],
        Component::Office => &[
            "program/soffice.com",
            "program/soffice.bin",
            "program/soffice.exe",
            "program/swlo.dll",
        ],
    }
}

fn fingerprint(base: &Path, part: Component) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    for name in critical_paths(part) {
        let path = base.join(name);
        ensure_no_symlink_components(&path)?;
        let mut file = fs::open_regular_reader(&path)?;
        hash.update(name.as_bytes());
        let bytes = io::copy(&mut file, &mut hash)?;
        if bytes == 0 {
            return Err(CHECK);
        }
        hash.update(bytes.to_le_bytes());
    }
    Ok(hash.finalize().into())
}

pub fn record_fingerprint(base: &Path, part: Component) -> Result<()> {
    let stamp = base.join(".flowy-sha256");
    ensure_no_symlink_components(&stamp)?;
    atomic_write_durable(&stamp, &fingerprint(base, part)?)?;
    Ok(())
}

pub fn intact(base: &Path, part: Component) -> bool {
    let stamp = base.join(".flowy-sha256");
    ensure_no_symlink_components(&stamp).is_ok()
        && fs::metadata(&stamp).is_ok_and(|m| m.is_file() && m.len() == 32)
        && fs::read(stamp).is_ok_and(|expected| {
            fingerprint(base, part)
                .is_ok_and(|actual| actual.as_slice() == expected)
        })
}

pub fn build(
    dir: &Path,
    part: Component,
    archive: &Path,
    report: &mut impl FnMut(Phase),
) -> Result<()> {
    report(Phase::Installing);
    let run = dir.join("run");
    let stage = dir.join("stage");
    let cache = dir.join("cache");
    for path in [&run, &stage, &cache] {
        fs::create_dir(path)?;
    }
    unzip(archive, &stage)?;
    match part {
        Component::Core => core(&stage, &run, &cache)?,
        Component::Office => office(&stage, &run, &cache)?,
    }
    report(Phase::Checking);
    match part {
        Component::Core => check_core(&run, &cache),
        Component::Office => check_office(&run, &cache),
    }
    .map_err(|_| CHECK)?;
    record_fingerprint(&run, part)?;
    for path in [stage, cache] {
        let _ = fs::remove_dir_all(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unsafe_archive_entries() {
        let root = Path::new("slot");
        for path in [
            "",
            "../x",
            "e/../../out",
            "C:/x",
            "/root",
            "a\\b",
            "a:ads",
            "nul.txt",
            "COM1",
            "foo./a",
            "../",
        ] {
            assert!(checked_path(root, path).is_err(), "{path}");
        }
        assert!(checked_path(root, "python/Lib/中文 test.py").is_ok());
    }

    #[test]
    fn limits_unpacked_size_and_refuses_duplicates() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut budget = 4;
        extract(tmp.path(), "a", false, &mut &b"abc"[..], &mut budget)?;
        assert!(
            extract(tmp.path(), "a", false, &mut &b"d"[..], &mut budget)
                .is_err()
        );
        assert!(
            extract(tmp.path(), "b", false, &mut &b"ef"[..], &mut budget)
                .is_err()
        );
        Ok(())
    }
}
