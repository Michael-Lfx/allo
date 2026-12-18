//! Only single pinned registry requests are translated to host-owned install commands.
//! This is an installation contract, not an OS sandbox for arbitrary user-approved code.
use flowy_core::{
    fs,
    persistence::{atomic_write_durable, ensure_no_symlink_components},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Language {
    Python,
    Javascript,
}

#[derive(Debug)]
pub(super) struct Request {
    language: Language,
    name: String,
    version: String,
}

const INVALID: &str = "Use a separate command: uv pip install name==1.2.3 or npm install name@1.2.3. No flags, paths, URLs or global installs.";

fn valid_name(name: &str, language: Language) -> bool {
    let valid = |s: &str| {
        s.len() <= 128
            && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            && !s.contains("..")
    };
    if language == Language::Javascript
        && let Some((scope, pkg)) =
            name.strip_prefix('@').and_then(|s| s.split_once('/'))
    {
        return valid(scope) && valid(pkg);
    }
    valid(name)
}
fn valid_version(s: &str) -> bool {
    s.len() <= 48
        && s.split('.').count() >= 2
        && s.split('.')
            .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
}

fn python_script(command: &str) -> bool {
    let Some((_, args)) = command.trim_start().split_once(char::is_whitespace)
    else {
        return false;
    };
    let args = args.trim_start();
    let path = match args.chars().next() {
        Some(quote @ ('\'' | '"')) => {
            let Some((path, rest)) = args[1..].split_once(quote) else {
                return false;
            };
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return false;
            }
            path
        }
        _ => args.split_whitespace().next().unwrap_or_default(),
    };
    !path.starts_with('-') && path.to_ascii_lowercase().ends_with(".py")
}

pub(super) fn parse(command: &str) -> Result<Option<Request>, &'static str> {
    let words = command.split_whitespace().collect::<Vec<_>>();
    let lower = words
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let head = lower.first().map_or("", String::as_str);
    let head = head
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(".exe")
        .trim_end_matches(".cmd");
    if !matches!(
        head,
        "uv" | "python"
            | "python3"
            | "pip"
            | "pip3"
            | "npm"
            | "pnpm"
            | "yarn"
            | "npx"
    ) {
        return Ok(None);
    }
    if head == "npx" {
        return Err(INVALID);
    }
    // Positional arguments to a Python script are not installer subcommands.
    if matches!(head, "python" | "python3")
        && python_script(command)
        && !command.contains(['&', '|', ';', '\n', '\r', '<', '>'])
    {
        return Ok(None);
    }
    if !lower.iter().skip(1).any(|v| {
        matches!(
            v.as_str(),
            "install"
                | "i"
                | "add"
                | "ci"
                | "uninstall"
                | "remove"
                | "update"
                | "upgrade"
                | "sync"
                | "exec"
                | "link"
                | "runx"
                | "--global"
                | "-g"
        )
    }) {
        return Ok(None);
    }
    let (language, name, version) = match words.as_slice() {
        ["uv", "pip", "install", spec] => {
            let (n, v) = spec.split_once("==").ok_or(INVALID)?;
            (Language::Python, n, v)
        }
        ["npm", "install", spec] => {
            let (n, v) = spec.rsplit_once('@').ok_or(INVALID)?;
            (Language::Javascript, n, v)
        }
        _ => return Err(INVALID),
    };
    if !valid_name(name, language) || !valid_version(version) {
        return Err(INVALID);
    }
    Ok(Some(Request {
        language,
        name: name.to_owned(),
        version: version.to_owned(),
    }))
}

#[derive(Default)]
pub(super) struct Overlay {
    pub(super) python: Option<PathBuf>,
    pub(super) javascript: Option<PathBuf>,
}
#[derive(Default, Serialize, Deserialize)]
struct Manifest {
    slot: String,
    packages: BTreeMap<String, String>,
}
fn marker(root: &Path, lang: Language) -> PathBuf {
    root.join(match lang {
        Language::Python => "python.json",
        Language::Javascript => "node.json",
    })
}
fn current(root: &Path, lang: Language) -> io::Result<Option<Manifest>> {
    let path = marker(root, lang);
    ensure_no_symlink_components(&path)?;
    if fs::probe_symlink_metadata(&path)?.is_none() {
        return Ok(None);
    }
    let m: Manifest = serde_json::from_slice(&fs::read(path)?)?;
    if m.slot.len() != 16
        || !m.slot.bytes().all(|c| c.is_ascii_hexdigit())
        || m.packages.is_empty()
        || m.packages.len() > 64
        || m.packages
            .iter()
            .any(|(n, v)| !valid_name(n, lang) || !valid_version(v))
    {
        return Err(io::Error::other("invalid dependency manifest"));
    }
    let dir = root.join(&m.slot);
    ensure_no_symlink_components(&dir)?;
    if !fs::is_dir(&dir) {
        return Err(io::Error::other("missing dependency directory"));
    }
    Ok(Some(m))
}
impl Overlay {
    pub(super) fn load(root: &Path) -> io::Result<Self> {
        Ok(Self {
            python: current(root, Language::Python)?.map(|m| root.join(m.slot)),
            javascript: current(root, Language::Javascript)?
                .map(|m| root.join(m.slot).join("node_modules")),
        })
    }
}

pub(super) struct Install {
    root: PathBuf,
    lang: Language,
    manifest: Manifest,
    activated: bool,
    _lock: std::fs::File,
}
impl Install {
    pub(super) fn stage(root: &Path, request: Request) -> io::Result<Self> {
        let path = root.join("install.lock");
        ensure_no_symlink_components(&path)?;
        let lock = fs::open_with(
            path,
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true),
        )?;
        lock.try_lock().map_err(|_| {
            io::Error::other("another dependency install is active")
        })?;
        let lang = request.language;
        let mut manifest = current(root, lang)?.unwrap_or_default();
        manifest.packages.insert(request.name, request.version);
        if manifest.packages.len() > 64 {
            return Err(io::Error::other("dependency limit reached"));
        }
        manifest.slot = format!(
            "{:016x}",
            getrandom::u64().map_err(|_| io::Error::other("random id"))?
        );
        fs::create_dir(root.join(&manifest.slot))?;
        Ok(Self {
            root: root.to_owned(),
            lang,
            manifest,
            activated: false,
            _lock: lock,
        })
    }
    pub(super) fn dir(&self) -> PathBuf {
        self.root.join(&self.manifest.slot)
    }
    pub(super) fn activate(&mut self) -> io::Result<()> {
        atomic_write_durable(
            &marker(&self.root, self.lang),
            &serde_json::to_vec(&self.manifest)?,
        )?;
        self.activated = true;
        Ok(())
    }
    pub(super) fn command(&self) -> String {
        let pins = self
            .manifest
            .packages
            .iter()
            .map(|(name, v)| match self.lang {
                Language::Python => format!("'{name}=={v}'"),
                Language::Javascript => format!("'{name}@{v}'"),
            })
            .collect::<Vec<_>>()
            .join(" ");
        let names = self
            .manifest
            .packages
            .keys()
            .map(|n| format!("'{n}'"))
            .collect::<Vec<_>>()
            .join(",");
        match self.lang {
            Language::Python => format!(
                r#"
$env:UV_OFFLINE='0'
uv --no-config pip install --python (Get-Command python.exe).Source --target . --only-binary :all: --default-index https://pypi.org/simple {pins}
if ($LASTEXITCODE) {{exit $LASTEXITCODE}}
$env:PYTHONPATH=$PWD.Path
python -c "import importlib,importlib.metadata as md,sys; mods=md.packages_distributions(); [importlib.import_module(next((k for k,v in mods.items() if n.lower().replace('_','-') in [p.lower().replace('_','-') for p in v]),n.replace('-','_'))) for n in sys.argv[1:]]" @({names})
"#
            ),
            Language::Javascript => format!(
                r#"
$env:NPM_CONFIG_OFFLINE='false'
npm.cmd install --prefix . --ignore-scripts --no-audit --no-fund --registry=https://registry.npmjs.org/ {pins}
if ($LASTEXITCODE) {{exit $LASTEXITCODE}}
node --input-type=module -e "for(const name of process.argv.slice(1)) await import(name)" @({names})
"#
            ),
        }
    }
}
impl Drop for Install {
    fn drop(&mut self) {
        if !self.activated {
            let _ = fs::remove_dir_all(self.dir());
        }
    }
}
