use super::packages::Overlay;
use flowy_core::{fs, persistence::ensure_no_symlink_components};
use flowy_runtime::Programs;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

pub(super) fn directory(path: &Path) -> io::Result<()> {
    ensure_no_symlink_components(path)?;
    fs::create_dir_all_private(path)
}

pub(super) fn project(root: &Path, cwd: &Path) -> io::Result<PathBuf> {
    let canonical = fs::canonicalize(cwd)?;
    let key = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    let path = root.join("environments/projects").join(format!("{key:x}"));
    directory(&path)?;
    Ok(path)
}

pub(super) struct Scratch(pub PathBuf);
impl Scratch {
    pub(super) fn create(root: &Path) -> io::Result<Self> {
        let parent = root.join("runtime/scratch");
        directory(&parent)?;
        let id = getrandom::u64().map_err(|_| io::Error::other("random id"))?;
        let path = parent.join(format!("{id:x}"));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path_list(dirs: &[&Path]) -> io::Result<String> {
    std::env::join_paths(dirs)
        .map_err(io::Error::other)?
        .into_string()
        .map_err(|_| io::Error::other("invalid path"))
}

fn parent(p: &Path) -> io::Result<&Path> {
    p.parent()
        .ok_or_else(|| io::Error::other("missing runtime directory"))
}

pub(super) fn prepare(
    p: &Programs,
    scratch: &Path,
    project: &Path,
    overlay: &Overlay,
) -> io::Result<(PathBuf, HashMap<String, String>)> {
    let windows = PathBuf::from(
        std::env::var_os("SystemRoot")
            .ok_or_else(|| io::Error::other("SystemRoot"))?,
    );
    let system = windows.join("System32");
    let ps_dir = system.join("WindowsPowerShell/v1.0");
    let shell = ps_dir.join("powershell.exe");
    let mut vars = HashMap::new();
    for name in [
        "SystemRoot",
        "WINDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "OS",
        "COMPUTERNAME",
        "USERNAME",
        "SystemDrive",
    ] {
        if let Ok(v) = std::env::var(name) {
            vars.insert(name.to_owned(), v);
        }
    }
    let uv = parent(&p.uv)?;
    let python = parent(&p.python)?;
    let node = parent(&p.node)?;
    let scripts = python.join("Scripts");
    let mut paths = vec![python, &scripts, node, uv, parent(&p.pandoc)?];
    if let Some(soffice) = &p.soffice {
        paths.push(parent(soffice)?);
    }
    paths.extend([system.as_path(), &windows, &ps_dir]);
    vars.insert("PATH".into(), path_list(&paths)?);
    if let Some(py) = &overlay.python {
        vars.insert("PYTHONPATH".into(), path_list(&[py])?);
    }
    let mut modules = vec![p.modules.as_path()];
    if let Some(js) = &overlay.javascript {
        modules.insert(0, js);
    }
    vars.insert("NODE_PATH".into(), path_list(&modules)?);
    let hook = scratch.join("resolve.mjs");
    fs::write(&hook, include_str!("resolve.mjs"))?;
    let url = url::Url::from_file_path(&hook)
        .map_err(|()| io::Error::other("module path"))?;
    vars.insert("NODE_OPTIONS".into(), format!("--import={url}"));
    let profile = scratch.join("profile");
    for dir in [
        &profile,
        &profile.join("Roaming"),
        &profile.join("Local"),
        &project.join("cache"),
    ] {
        directory(dir)?;
    }
    for (name, path) in [
        ("TEMP", scratch.to_owned()),
        ("TMP", scratch.to_owned()),
        ("USERPROFILE", profile.clone()),
        ("HOME", profile.clone()),
        ("APPDATA", profile.join("Roaming")),
        ("LOCALAPPDATA", profile.join("Local")),
        ("COMSPEC", system.join("cmd.exe")),
        ("UV_CACHE_DIR", project.join("cache/uv")),
        ("NPM_CONFIG_CACHE", project.join("cache/npm")),
        ("NPM_CONFIG_USERCONFIG", scratch.join("empty.npmrc")),
        ("NPM_CONFIG_GLOBALCONFIG", scratch.join("global.npmrc")),
        ("MPLCONFIGDIR", scratch.join("mpl")),
    ] {
        vars.insert(name.to_owned(), path.to_string_lossy().into_owned());
    }
    for (k, v) in [
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD"),
        ("PYTHONUTF8", "1"),
        ("PYTHONNOUSERSITE", "1"),
        ("PYTHONDONTWRITEBYTECODE", "1"),
        ("PIP_REQUIRE_VIRTUALENV", "1"),
        ("UV_NO_CONFIG", "1"),
        ("UV_PYTHON_DOWNLOADS", "never"),
        ("UV_OFFLINE", "1"),
        ("PIP_NO_INDEX", "1"),
        ("NPM_CONFIG_OFFLINE", "true"),
        ("NPM_CONFIG_IGNORE_SCRIPTS", "true"),
        ("NPM_CONFIG_UPDATE_NOTIFIER", "false"),
        ("SAL_DISABLE_DEFAULTPRINTER", "1"),
        ("SAL_DISABLE_PRINTERLIST", "1"),
        ("SAL_DISABLE_OPENCL", "1"),
    ] {
        vars.insert(k.to_owned(), v.to_owned());
    }
    Ok((shell, vars))
}
