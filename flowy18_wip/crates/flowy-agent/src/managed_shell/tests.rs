use super::*;
use flowy_agent_core::{CancelToken, SessionOrigin};
use flowy_runtime::Status;
use std::path::PathBuf;

fn context() -> ToolRunContext {
    ToolRunContext {
        signal: CancelToken::new(),
        project_session_id: None,
        agent_id: None,
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    }
}

#[test]
fn pins_and_sources() {
    for cmd in [
        "uv pip install seaborn==0.13.2",
        "npm install @scope/example@2.1.0",
    ] {
        assert!(packages::parse(cmd).unwrap().is_some());
        assert!(risk(cmd).unwrap().contains("network"));
    }
    for cmd in [
        "npm install a@latest",
        "npm install -g a@1.2.3",
        "pip install a",
        "uv pip install a==2.0 --index bad",
        "npm install ../bad@1.2.0",
        "npm install a@1.2.3;dir",
        "npx abc",
    ] {
        assert!(risk(cmd).is_err(), "{cmd}");
    }
    for command in [
        "uv add requests",
        "uv sync",
        "python -I -m pip install requests",
        "python -m pip install requests",
        "python report.py && uv add requests",
    ] {
        assert!(packages::parse(command).is_err(), "{command}");
    }
    assert!(packages::parse("python report.py").unwrap().is_none());
    for command in [
        "python '销售 报表.py' update",
        r#"python "销售 报表.py" install"#,
        "python report.py update",
        "python report.py install",
        "python -c 'print(\"update\")'",
        "node report.js install",
    ] {
        assert!(
            packages::parse(command).unwrap().is_none(),
            "ordinary script argument was treated as a package operation: {command}"
        );
    }
    assert!(requires_office(&json!({"command":"soffice --headless"})));
    assert!(requires_office(
        &json!({"command":"python x.py","requires_office":true})
    ));
}

#[test]
fn failed_install_preserves_previous_project() {
    let temp = tempfile::tempdir().unwrap();
    let request = || {
        packages::parse("uv pip install demo==1.2.3")
            .unwrap()
            .unwrap()
    };
    let mut first = Install::stage(temp.path(), request()).unwrap();
    assert!(Install::stage(temp.path(), request()).is_err());
    let path = first.dir();
    first.activate().unwrap();
    drop(first);
    let second = Install::stage(temp.path(), request()).unwrap();
    let failed = second.dir();
    drop(second);
    assert!(!fs::is_dir(&failed));
    assert_eq!(Overlay::load(temp.path()).unwrap().python, Some(path));
}

#[tokio::test]
async fn missing_runtime_fails_without_execution_or_waiting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let cold = Environment::new(root);
    let core_only = Environment::for_shell_test(root);
    let command = "Set-Content should-not-run.txt executed";
    for (service, arguments, missing) in [
        (&cold, json!({"command": command}), "Core"),
        (
            &core_only,
            json!({"command": command, "requires_office": true}),
            "LibreOffice",
        ),
        (
            &core_only,
            json!({"command": "soffice --headless"}),
            "LibreOffice",
        ),
    ] {
        let shell = definition(root, root, service);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            (shell.execute)(
                ToolCallArgs {
                    call_id: "test".into(),
                    name: "powershell".into(),
                    arguments,
                },
                context(),
            ),
        )
        .await
        .expect("must not wait for installation");
        assert!(
            matches!(&result, ToolExecutionResult::Error { code, message, .. } if code=="RUNTIME_UNAVAILABLE" && message.contains(missing)),
            "{result:?}"
        );
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn cancellation_precedes_missing_runtime() {
    let temp = tempfile::tempdir().unwrap();
    let service = Environment::new(temp.path());
    let shell = definition(temp.path(), temp.path(), &service);
    let ctx = context();
    let cancel = ctx.signal.clone();
    let result = (shell.execute)(
        ToolCallArgs {
            call_id: "test".into(),
            name: "powershell".into(),
            arguments: json!({"command":"soffice --headless"}),
        },
        ctx,
    );
    cancel.cancel();
    assert!(
        matches!(result.await,ToolExecutionResult::Error{code,..} if code=="CANCELLED")
    );
}

fn programs(dir: &Path) -> Programs {
    Status {
        core: Some(dir.to_owned()),
        ..Status::default()
    }
    .paths()
    .unwrap()
}

#[tokio::test]
async fn powershell_unicode_output_and_failure() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("中文 space");
    fs::create_dir(&dir).unwrap();
    let p = programs(&dir);
    let ctx = context();
    let call = Call {
        cwd: &dir,
        root: temp.path(),
        programs: &p,
        ctx: &ctx,
        timeout: 60.,
    };
    let result=call.run("Write-Output '你好'; [Console]::Error.WriteLine('diagnostic'); Set-Content '测试.csv' 'one'; Set-Content hidden.py 'code'",None).await.unwrap();
    let ToolExecutionResult::Success { value, .. } = &result else {
        panic!("{result:?}")
    };
    assert!(
        value["stdout"].as_str().unwrap().contains("你好"),
        "{result:?}"
    );
    assert_eq!(value["stderr"].as_str().unwrap().trim(), "diagnostic");
    assert_eq!(value["changed_files"].as_array().unwrap().len(), 1);
    let failure = call.run("exit 17", None).await.unwrap();
    assert!(
        matches!(&failure,ToolExecutionResult::Error{code,message,..} if code=="SCRIPT_FAILED" && message.contains("17")),
        "{failure:?}"
    );
}

#[tokio::test]
async fn timeout_and_cancellation_reap_children() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let p = programs(dir);
    for cancel in [false, true] {
        let ctx = context();
        let call = Call {
            cwd: dir,
            root: dir,
            programs: &p,
            ctx: &ctx,
            // Include cold Windows PowerShell startup on busy CI runners.
            timeout: if cancel { 60. } else { 30. },
        };
        let pid_file = dir.join("child.pid");
        let run = call.run(
            r#"
            $p = Start-Process -FilePath "$PSHOME\powershell.exe" -ArgumentList '-NoProfile -Command Start-Sleep 180' -WindowStyle Hidden -PassThru
            Set-Content child.tmp $p.Id
            Move-Item child.tmp child.pid
            Wait-Process -Id $p.Id
            "#,
            None,
        );
        tokio::pin!(run);
        if cancel {
            // Publish the complete PID before cancelling. If startup fails,
            // report the shell result instead of waiting forever for the file.
            tokio::select! {
                result = &mut run => panic!("shell ended before cancellation: {result:?}"),
                () = async {
                    while !fs::is_file(&pid_file) {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                } => ctx.signal.cancel(),
            }
        }
        let result = run.await.unwrap();
        let expected = if cancel { "CANCELLED" } else { "TIMEOUT" };
        assert!(
            matches!(&result,ToolExecutionResult::Error{code,..} if code==expected),
            "{result:?}"
        );
        let pid = fs::read_to_string(&pid_file)
            .unwrap_or_else(|e| panic!("missing child PID: {e}, {result:?}"))
            .trim()
            .parse::<u32>()
            .unwrap();
        let check=Call{ctx:&context(),timeout:60.,..call}.run(&format!("if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{exit 9}}"),None).await.unwrap();
        assert!(!check.is_error(), "{check:?}");
        fs::remove_file(pid_file).unwrap();
    }
}

#[tokio::test]
#[ignore = "requires FLOWY_TEST_RUNTIME pointing at unpacked Windows x64 runtime"]
async fn real_document_scripts() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("报表 测试");
    fs::create_dir(&dir).unwrap();
    let p = programs(&PathBuf::from(
        std::env::var_os("FLOWY_TEST_RUNTIME").unwrap(),
    ));
    let ctx = context();
    let call = Call {
        cwd: &dir,
        root: temp.path(),
        programs: &p,
        ctx: &ctx,
        timeout: 90.,
    };
    fs::write(
        dir.join("数据 分析.py"),
        r"import openpyxl, matplotlib.pyplot as plt, os
assert not os.getenv('FLOWY_LLM_API_KEY')
for i in range(2):
    w=openpyxl.Workbook()
    w.active.append([i+1])
    w.save(f'{i}.xlsx')
v=[openpyxl.load_workbook(f'{i}.xlsx').active['A1'].value for i in range(2)]
w=openpyxl.Workbook()
w.active.append([sum(v)])
w.save('汇总.xlsx')
assert openpyxl.load_workbook('汇总.xlsx').active['A1'].value==3
plt.bar([1,2],v)
plt.savefig('chart.png')
",
    )
    .unwrap();
    fs::write(
        dir.join("deck.mjs"),
        r"import pptxgen from 'pptxgenjs'
import sharp from 'sharp'
import { createRequire } from 'node:module'
createRequire(import.meta.url)('react')
await sharp('chart.png').resize(300).toFile('small.png')
const ppt=new pptxgen()
ppt.addSlide().addImage({path:'small.png',x:1,y:1,w:4,h:3})
await ppt.writeFile({fileName:'演示.pptx'})
",
    )
    .unwrap();
    for cmd in [
        "python '数据 分析.py'",
        "node deck.mjs",
        r#"python -c "import pptx;assert len(pptx.Presentation('演示.pptx').slides)==1""#,
    ] {
        let result = call.run(cmd, None).await.unwrap();
        assert!(!result.is_error(), "{cmd} {result:?}");
    }
    let failure = call
        .run("python -c 'import missing_flowy_test_package'", None)
        .await
        .unwrap();
    assert!(
        matches!(&failure,ToolExecutionResult::Error{code,..} if code=="DEPENDENCY_MISSING"),
        "{failure:?}"
    );
}

#[tokio::test]
#[ignore = "requires FLOWY_TEST_RUNTIME pointing at unpacked Windows x64 runtime"]
async fn real_bundled_preview_without_office() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("中文 preview");
    fs::create_dir(&dir).unwrap();
    flowy_skills::seed_official(temp.path()).unwrap();
    let skills = flowy_skills::load_installed(temp.path()).unwrap().skills;
    let skill = skills.iter().find(|s| s.id.slug == "pdf").unwrap();
    let script = fs::canonicalize(skill.root.join("scripts/pages.py")).unwrap();
    let fixture = skills
        .iter()
        .find(|s| s.id.slug == "theme-factory")
        .unwrap();
    fs::copy(
        fixture.root.join("theme-showcase.pdf"),
        dir.join("样例.pdf"),
    )
    .unwrap();
    let programs = programs(&PathBuf::from(
        std::env::var_os("FLOWY_TEST_RUNTIME").unwrap(),
    ));
    assert!(programs.soffice.is_none());
    let ctx = context();
    let call = Call {
        cwd: &dir,
        root: temp.path(),
        programs: &programs,
        ctx: &ctx,
        timeout: 60.,
    };
    let command = crate::skill_tools::build_command(
        &script,
        &[
            "样例.pdf",
            "fresh",
            "--mode",
            "all",
            "--first",
            "1",
            "--last",
            "1",
        ]
        .map(String::from),
    );
    let result = call.run(&command, None).await.unwrap();
    assert!(!result.is_error(), "{result:?}");
    let image = flowy_agent_core::prepare_image_content(
        &dir.join("fresh/page-000001.png"),
        "image/png",
    )
    .unwrap();
    let row: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(dir.join("fresh/pages.jsonl")).unwrap(),
    )
    .unwrap();
    assert_eq!(row["preview_sha256"], image.sha256);
}

#[tokio::test]
#[ignore = "requires FLOWY_TEST_RUNTIME and its sibling stage/1 kit"]
async fn offline_package_activation() {
    let temp = tempfile::tempdir().unwrap();
    let runtime =
        PathBuf::from(std::env::var_os("FLOWY_TEST_RUNTIME").unwrap());
    let kit = runtime.parent().unwrap().join("stage/1");
    let p = programs(&runtime);
    let ctx = context();
    let project = environment::project(temp.path(), temp.path()).unwrap();
    for command in [
        "uv pip install defusedxml==0.7.1",
        "npm install react@19.3.1",
    ] {
        let request = packages::parse(command).unwrap().unwrap();
        let mut stage = Install::stage(&project, request).unwrap();
        let dir = stage.dir();
        let payload = stage
            .command()
            .replace(
                "--default-index https://pypi.org/simple",
                &format!(
                    "--offline --no-index --find-links '{}'",
                    kit.join("wheels").display()
                ),
            )
            .replace(
                "--registry=https://registry.npmjs.org/ 'react@19.3.1'",
                &format!(
                    "--offline '{}'",
                    kit.join("js/react-19.3.1.tgz").display()
                ),
            );
        assert!(!payload.contains("https://"));
        let call = Call {
            cwd: &dir,
            root: temp.path(),
            programs: &p,
            ctx: &ctx,
            timeout: 60.,
        };
        let result = call.run(&payload, None).await.unwrap();
        assert!(!result.is_error(), "{command} {result:?}");
        stage.activate().unwrap();
    }
    let call = Call {
        cwd: temp.path(),
        root: temp.path(),
        programs: &p,
        ctx: &ctx,
        timeout: 30.,
    };
    for cmd in [
        r#"python -c "import defusedxml;print(defusedxml.__file__)""#,
        r#"node -p "require.resolve('react')""#,
    ] {
        let result = call.run(cmd, None).await.unwrap();
        let ToolExecutionResult::Success { value, .. } = result else {
            panic!("{result:?}")
        };
        assert!(
            value["stdout"].as_str().unwrap().contains("environments"),
            "{value}"
        );
    }
}
