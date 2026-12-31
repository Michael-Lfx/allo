//! Optional local interpreter for bounded, read-only text operations.
//! No terminal surface, inherited account environment, or caller-provided script.
use super::*;
use flowy_pa_harness::CommandHost;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};

type ApproveCommand = Box<dyn Fn(&str, &str, &str) -> bool + Send + Sync>;
pub(super) struct Interpreter {
    path: PathBuf,
    approve: ApproveCommand,
}
fn valid(path: &Path) -> bool {
    path.is_absolute()
        && path.is_file()
        && matches!(
            path.file_name().and_then(|x| x.to_str()),
            Some("bash" | "bash.exe")
        )
        && flowy_platform::persistence::ensure_no_symlink_components(path)
            .is_ok()
}
impl crate::ipc::PaIpc {
    pub fn on_local_command(
        &self,
        path: PathBuf,
        approve: impl Fn(&str, &str, &str) -> bool + Send + Sync + 'static,
    ) -> bool {
        valid(&path)
            && self
                .gate
                .workspace
                .interpreter
                .set(Interpreter {
                    path,
                    approve: Box::new(approve),
                })
                .is_ok()
    }
}
impl Workspace {
    pub(crate) fn wire_commands(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        let Some(shell) = self.interpreter.get() else {
            return Ok(());
        };
        let path = shell.path.clone();
        let weak = Arc::downgrade(gate);
        let host = Arc::downgrade(running);
        let ui = weak.clone();
        running
            .harness
            .register_command_host(CommandHost {
                confirm: Arc::new(move |label, command| {
                    let Some(session) = ui.upgrade() else {
                        return false;
                    };
                    let Some(epoch) = session.visible_epoch() else {
                        return false;
                    };
                    session.authorized(&epoch).is_ok()
                        && session.workspace.interpreter.get().is_some_and(
                            |p| (p.approve)(&epoch, label, command),
                        )
                        && session.authorized(&epoch).is_ok()
                }),
                active: Arc::new(move || {
                    let (Some(session), Some(host)) =
                        (weak.upgrade(), host.upgrade())
                    else {
                        return false;
                    };
                    !host.gateway.is_revoked()
                        && session.background(&host).is_ok()
                }),
                run: Arc::new(move |program, text| {
                    run(&path, program, text)
                        .map_err(|_| "offline check unavailable".into())
                }),
            })
            .map_err(|_| Failure::Unavailable)
    }
}

fn run(path: &Path, program: &str, text: &str) -> std::io::Result<String> {
    use std::io::Error;
    if !valid(path) || text.len() > 65536 {
        return Err(Error::other("unsupported runtime or input"));
    }
    let script = match program {
        "date -u" => "exec date -u",
        "wc -c" => "exec wc -c",
        "wc -l" => "exec wc -l",
        "sha256sum" => "exec sha256sum",
        "head" => "exec head",
        "tail" => "exec tail",
        "sort" => "exec sort",
        "sort -u" => "exec sort -u",
        "uniq -c" => "exec uniq -c",
        _ => return Err(Error::other("not a text operation")),
    };
    let dir = path
        .parent()
        .ok_or_else(|| Error::other("no tool directory"))?;
    let mut cmd = Command::new(path);
    cmd.env_clear()
        .current_dir(dir)
        .env("PATH", dir)
        .env("LC_ALL", "C")
        .args(["--noprofile", "--norc", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
        if let Some(root) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
    }
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().ok_or_else(|| Error::other("stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| Error::other("stdout"))?;
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let result = stdin.write_all(text.as_bytes());
            drop(stdin);
            result
        });
        let reader = scope.spawn(move || {
            let mut result = String::new();
            stdout.take(65537).read_to_string(&mut result)?;
            Ok::<_, Error>(result)
        });
        let start = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if start.elapsed() < Duration::from_secs(5) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::other("command cancelled"));
                }
            }
        };
        let written = writer.join().map_err(|_| Error::other("pipe closed"))?;
        if program != "head" {
            written?;
        }
        let result =
            reader.join().map_err(|_| Error::other("reader closed"))??;
        if !status.success() || result.len() > 65536 {
            return Err(Error::other("offline operation failed"));
        }
        Ok(result)
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "explicit test interpreter required"]
    fn offline_command_operates_only_on_supplied_text() {
        let path =
            PathBuf::from(std::env::var_os("FLOWY_PA_TEST_BASH").unwrap());
        let data = "z\na\nz\n$(date)\n";
        assert_eq!(run(&path, "sort -u", data).unwrap(), "$(date)\na\nz\n");
        assert_eq!(run(&path, "wc -l", data).unwrap().trim(), "4");
        assert!(run(&path, "date -u; id", data).is_err());
        assert_eq!(
            run(&path, "head", &"x\n".repeat(32768)).unwrap(),
            "x\n".repeat(10)
        );
    }
}
