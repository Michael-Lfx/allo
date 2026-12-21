//! App-owned, versioned Windows x64 runtime. The worker never runs on the UI thread.
mod catalog;
mod download;
mod install;

use catalog::Package;
use flowy_core::{
    fs,
    persistence::{atomic_write_durable, ensure_no_symlink_components},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Core,
    Office,
}
impl Component {
    const fn package(self, packages: &[Package; 2]) -> &Package {
        match self {
            Self::Core => &packages[0],
            Self::Office => &packages[1],
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Office => "office",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Storage,
    Space,
    Download,
    Integrity,
    Installation,
    Check,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Workspace,
    Download {
        received: u64,
        total: u64,
        bytes_per_second: u64,
    },
    Verifying,
    Installing,
    Checking,
    Failed(Failure),
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub workspace_ready: bool,
    pub component: Component,
    pub phase: Phase,
    pub core: Option<PathBuf>,
    pub office: Option<PathBuf>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            workspace_ready: false,
            component: Component::Core,
            phase: Phase::Workspace,
            core: None,
            office: None,
        }
    }
}

impl Status {
    #[must_use]
    pub fn paths(&self) -> Option<Programs> {
        self.core
            .as_ref()
            .map(|base| Programs::new(base, self.office.as_deref()))
    }
}

#[derive(Debug, Clone)]
pub struct Programs {
    pub python: PathBuf,
    pub node: PathBuf,
    pub modules: PathBuf,
    pub uv: PathBuf,
    pub pandoc: PathBuf,
    pub soffice: Option<PathBuf>,
}

impl Programs {
    fn new(base: &Path, office: Option<&Path>) -> Self {
        Self {
            python: base.join("python/python.exe"),
            node: base.join("node-v26.15.0-win-x64/node.exe"),
            modules: base.join("js/node_modules"),
            uv: base.join("uv.exe"),
            pandoc: base.join("pandoc-3.14/pandoc.exe"),
            soffice: office.map(|p| p.join("program/soffice.com")),
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("local storage: {0}")]
    Io(#[from] io::Error),
    #[error("{0:?}")]
    Problem(Failure),
    #[error("network: {0}")]
    Network(#[from] reqwest::Error),
}
impl Error {
    fn kind(&self) -> Failure {
        match self {
            Self::Problem(k) => *k,
            Self::Io(e) if e.kind() == io::ErrorKind::StorageFull => {
                Failure::Space
            }
            Self::Io(_) => Failure::Storage,
            Self::Network(_) => Failure::Download,
        }
    }
}
type Result<T> = std::result::Result<T, Error>;
const INVALID: Error = Error::Problem(Failure::Integrity);

/// Clones share a single installer and a replayable stream, including across retries.
#[derive(Clone, Debug)]
pub struct Environment {
    root: PathBuf,
    state: watch::Sender<Status>,
    lock: Arc<Mutex<()>>,
}

impl Environment {
    #[must_use]
    pub fn new(data: &Path) -> Self {
        Self {
            root: data.join("runtime"),
            state: watch::Sender::new(Status::default()),
            lock: Arc::default(),
        }
    }

    /// A ready scratch environment for integration tests of host PowerShell
    /// commands that need no downloaded Python, Node or Office binaries.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn for_shell_test(data: &Path) -> Self {
        let env = Self::new(data);
        env.state.send_replace(Status {
            core: Some(data.to_owned()),
            ..Status::default()
        });
        env
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Status> {
        self.state.subscribe()
    }

    /// Snapshot only. Tools must not initiate or wait for installation.
    pub fn programs(
        &self,
        component: Component,
    ) -> std::result::Result<Programs, &'static str> {
        let programs = self.state.borrow().paths().ok_or(
            "Managed Core is unavailable. Install or repair it in Settings > Data before running commands.",
        )?;
        if component == Component::Office && programs.soffice.is_none() {
            return Err(
                "Managed LibreOffice is unavailable. Install or repair it in Settings > Data before converting documents.",
            );
        }
        Ok(programs)
    }

    /// Blocking. Call from the host worker. None only initializes local storage
    /// and discovers intact slots. Only an explicit selection may download.
    pub fn prepare(
        &self,
        requested: Option<Component>,
        mut notify: impl FnMut(Status),
    ) {
        let _permit = match self.lock.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let mut status = Status {
            component: requested.unwrap_or(Component::Core),
            ..Status::default()
        };
        let mut emit = |s: &Status| {
            self.state.send_replace(s.clone());
            notify(s.clone());
        };
        if let Err(err) = self.run(requested, &mut status, &mut emit) {
            tracing::warn!(component=?status.component, error=%err,"environment preparation failed");
            status.phase = Phase::Failed(err.kind());
            emit(&status);
        }
    }

    fn run(
        &self,
        requested: Option<Component>,
        s: &mut Status,
        emit: &mut impl FnMut(&Status),
    ) -> Result<()> {
        let work = self
            .root
            .parent()
            .ok_or(INVALID)?
            .join("sessions/workspaces");
        for dir in [&work, &self.root] {
            ensure_no_symlink_components(dir)?;
            fs::create_dir_all_private(dir)?;
        }
        let lock = self.root.join("prepare.lock");
        ensure_no_symlink_components(&lock)?;
        let file = fs::open_with(
            &lock,
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false),
        )?;
        file.try_lock().map_err(|_| Error::Problem(Failure::Busy))?;
        let probe = work.join(format!(".flowy-probe-{}", nonce()?));
        drop(fs::create_new(&probe)?);
        fs::remove_file(probe)?;
        s.workspace_ready = true;
        let packages = catalog::packages()?;
        for part in [Component::Core, Component::Office] {
            let pkg = part.package(&packages);
            let marker = self.root.join(format!("{}.active", part.id()));
            let current = active(&self.root, &marker, part, pkg);
            match part {
                Component::Core => s.core = current,
                Component::Office => s.office = current,
            }
        }
        if let Some(part) = requested {
            s.component = part;
            let pkg = part.package(&packages);
            let marker = self.root.join(format!("{}.active", part.id()));
            let downloads = self.root.join("downloads");
            ensure_no_symlink_components(&downloads)?;
            fs::create_dir_all_private(&downloads)?;
            let mut report = |phase| {
                s.phase = phase;
                emit(s);
            };
            let archive = download::fetch(&self.root, pkg, &mut report)?;
            let slot = format!(
                "{}-{}-{:016x}",
                part.id(),
                &pkg.sha256[..16],
                nonce()?
            );
            let dir = self.root.join(&slot);
            fs::create_dir(&dir)?;
            let result = install::build(&dir, part, &archive, &mut report)
                .and_then(|()| {
                    atomic_write_durable(&marker, slot.as_bytes())
                        .map_err(Error::from)
                });
            if let Err(e) = result {
                let _ = fs::remove_dir_all(&dir);
                return Err(e);
            }
            let _ = fs::remove_file(archive);
            let base = dir.join("run");
            match part {
                Component::Core => s.core = Some(base),
                Component::Office => s.office = Some(base),
            }
        }
        s.phase = Phase::Ready;
        emit(s);
        Ok(())
    }
}

fn nonce() -> Result<u64> {
    getrandom::u64().map_err(|_| Error::Problem(Failure::Storage))
}

fn active(
    root: &Path,
    marker: &Path,
    part: Component,
    pkg: &Package,
) -> Option<PathBuf> {
    ensure_no_symlink_components(marker).ok()?;
    let slot = fs::read_to_string(marker).ok()?;
    let suffix =
        slot.strip_prefix(&format!("{}-{}-", part.id(), &pkg.sha256[..16]))?;
    if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let base = root.join(slot).join("run");
    ensure_no_symlink_components(&base).ok()?;
    install::intact(&base, part).then_some(base)
}

#[cfg(test)]
mod tests;
