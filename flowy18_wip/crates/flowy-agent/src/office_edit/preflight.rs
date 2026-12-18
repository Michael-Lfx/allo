//! Only the bundled Excel Skill receives an immutable snapshot via stdin.
//! No shell, command, user script, output path or workspace cwd is exposed.
use flowy_agent_core::{
    ToolCallArgs, ToolDefinition, ToolExecutionResult, ToolRunContext,
    tools::ToolSource,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    path: String,
    revision: String,
    operations: Vec<Value>,
}

pub fn definition(python: Option<PathBuf>) -> Arc<ToolDefinition> {
    let schema = json!({
        "type":"object", "additionalProperties":false,
        "required":["path","revision","operations"],
        "properties":{
            "path":{"type":"string"},
            "revision":{"type":"string","pattern":"^sha256:[0-9a-f]{64}$"},
            "operations":{"type":"array","minItems":1,"maxItems":1000,"items":{
                "type":"object","additionalProperties":false,
                "required":["sheet","type","cell"],
                "properties":{
                    "sheet":{"type":"string"},"cell":{"type":"string"},
                    "type":{"type":"string","enum":["set_cell","clear_cell","set_formula"]},
                    "value":{"type":["number","string","boolean"]},"formula":{"type":"string"}
                }
            }}
        }
    });
    let def = ToolDefinition::new(
        "excel_preflight",
        "Simulate Excel Skill edits in memory. Use the path and revision from inspect_office. Supply value for set_cell or formula for set_formula. Report unsupported checks explicitly. No files are written.",
        schema,
        move |args: ToolCallArgs, ctx: ToolRunContext| {
            Box::pin(execute(python.clone(), args.arguments, ctx))
        },
    );
    Arc::new(def.with_read_only(true).with_source(ToolSource::Host))
}

async fn execute(
    python: Option<PathBuf>,
    args: Value,
    ctx: ToolRunContext,
) -> ToolExecutionResult {
    let Ok(req) = serde_json::from_value::<Request>(args) else {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "Expected path, revision and operations only",
        );
    };
    if !(1..=1000).contains(&req.operations.len()) {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "Expected 1..1000 operations",
        );
    }
    let Some(python) = python else {
        return ToolExecutionResult::error(
            "RUNTIME_UNAVAILABLE",
            "Excel Skill requires managed Python and enabled built-in Excel scripts. No checks ran.",
        );
    };
    let signal = ctx.signal.clone();
    let check = async move {
        let (ops, bytes) = tokio::task::spawn_blocking(move || {
            let (_, bytes, revision) = super::snapshot(&req.path, &ctx)?;
            if revision != req.revision {
                return Err("Stale revision. Inspect again.".to_owned());
            }
            super::Package::open(&bytes, "xlsx")?;
            let ops = serde_json::to_vec(&req.operations)
                .map_err(|e| e.to_string())?;
            if ops.len() > 256 * 1024 {
                return Err("Operations exceed size limit".into());
            }
            Ok((ops, bytes))
        })
        .await
        .map_err(|e| e.to_string())??;
        run(&python, &ops, &bytes).await.map_err(|e| e.to_string())
    };
    tokio::select! {
        biased;
        () = signal.cancelled() => ToolExecutionResult::error("CANCELLED", "Excel preflight cancelled"),
        result = tokio::time::timeout(Duration::from_secs(30), check) => match result {
            Ok(Ok(value)) => ToolExecutionResult::success_value(value),
            Ok(Err(e)) => ToolExecutionResult::error("PREFLIGHT_FAILED", e),
            Err(_) => ToolExecutionResult::error("TIMEOUT", "Excel preflight timed out"),
        }
    }
}

async fn run(
    python: &Path,
    ops: &[u8],
    bytes: &[u8],
) -> std::io::Result<Value> {
    use std::io::Error;
    let mut command = Command::new(python);
    command.env_clear();
    for key in [
        "SystemRoot",
        "WINDIR",
        "SystemDrive",
        "PROCESSOR_ARCHITECTURE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .args(["-I", "-B", "-S", "-c", flowy_skills::EXCEL_PREFLIGHT])
        .current_dir(
            python
                .parent()
                .ok_or_else(|| Error::other("Invalid runtime path"))?,
        )
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin =
        child.stdin.take().ok_or_else(|| Error::other("No stdin"))?;
    stdin.write_all(ops).await?;
    stdin.write_all(b"\n").await?;
    stdin.write_all(bytes).await?;
    drop(stdin);
    let output = child.wait_with_output().await?;
    if !output.status.success() {
        return Err(Error::other("Excel Skill failed. No validation result."));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::{SessionOrigin, ToolRegistry, types::CancelToken};

    #[tokio::test]
    #[ignore = "requires FLOWY_TEST_PYTHON pointing to managed python.exe"]
    async fn real_excel_preflight_is_read_only() {
        let python = std::env::var_os("FLOWY_TEST_PYTHON").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("中文.xlsx");
        let mut book = rust_xlsxwriter::Workbook::new();
        book.add_worksheet().write_number(0, 0, 42).unwrap();
        book.save(&file).unwrap();
        let before = std::fs::read(&file).unwrap();
        let registry = ToolRegistry::new();
        crate::office::registry::inspection(
            &registry,
            crate::office::OfficeAccess::ValidateOnly,
            Some(python.into()),
        );
        let ctx = ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: None,
            cwd: Some(dir.path().display().to_string()),
            todos: None,
            submission_id: None,
            session_origin: SessionOrigin::Project { project_id: None },
            output_root: None,
            artifact_delivery_available: false,
        };
        let result = registry
            .execute(
                "inspect".into(),
                "inspect_office".into(),
                json!({"path":"中文.xlsx"}),
                ctx.clone(),
            )
            .await;
        let ToolExecutionResult::Success { value, .. } = result else {
            panic!("{result:?}")
        };
        let mut args = json!({"path":"中文.xlsx","revision":value["revision"],"operations":[{"sheet":"Sheet1","cell":"A1","type":"set_cell","value":100}]});
        let call = |args| {
            registry.execute(
                "check".into(),
                "excel_preflight".into(),
                args,
                ctx.clone(),
            )
        };
        let result = call(args.clone()).await;
        assert!(
            matches!(&result,ToolExecutionResult::Success{value,..} if value["status"]=="validated"),
            "{result:?}"
        );
        args["operations"][0]["cell"] = json!("XFE1");
        assert!(
            matches!(call(args.clone()).await,ToolExecutionResult::Success{value,..} if value["status"]=="blocked")
        );
        args["revision"] = json!(format!("sha256:{}", "0".repeat(64)));
        assert!(matches!(
            call(args).await,
            ToolExecutionResult::Error { .. }
        ));
        assert_eq!(before, std::fs::read(file).unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
