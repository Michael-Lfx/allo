//! The Worker and `skill_run_script` use one live Shell binding. Approval remains in `pre_tool_hook`.
mod environment;
mod outputs;
mod packages;

use environment::Scratch;
use flowy_agent_core::{
    ToolCallArgs, ToolDefinition, ToolExecutionResult, ToolRunContext,
    tools::{managed_powershell::Invocation, pi_shell_definition_for_host},
};
use flowy_core::fs;
use flowy_runtime::{Component, Environment, Programs};
use packages::{Install, Overlay};
use serde_json::json;
use std::{io, path::Path, sync::Arc};

pub fn definition(
    cwd: &Path,
    root: &Path,
    service: &Environment,
) -> Arc<ToolDefinition> {
    let mut def = (*pi_shell_definition_for_host(cwd, root)).clone();
    def.description.push_str(" Requires managed Core (Python, Node.js and Pandoc). If unavailable, do not retry until the user installs it in Settings > Data. Check packages on demand. For document conversion set requires_office. Install only with a separate pinned command: uv pip install name==1.2.3 or npm install name@1.2.3. Use the existing delivery tools to verify and publish files.");
    def.parameters["properties"]["requires_office"] = json!({"type":"boolean","description":"Require managed LibreOffice for this command."});
    let (cwd, root, service) =
        (cwd.to_owned(), root.to_owned(), service.clone());
    def.execute = Arc::new(move |args, ctx| {
        let (cwd, root, service) = (cwd.clone(), root.clone(), service.clone());
        Box::pin(
            async move { execute(&cwd, &root, &service, args, &ctx).await },
        )
    });
    Arc::new(def)
}

pub fn risk(command: &str) -> Result<&'static str, &'static str> {
    Ok(if packages::parse(command)?.is_some() {
        "Downloads pinned project dependencies from PyPI or npm and imports them as your Windows user. Package code can access files and the network. External changes cannot be rolled back."
    } else {
        "Runs code as your Windows user without an OS sandbox. It can read or modify files outside the workspace and access the network. Changes outside managed writes cannot be rolled back."
    })
}

/// Pinned package installs still need one approval. Ordinary commands are not
/// asked just because they can reach files outside the session workspace.
pub fn install_approval_reason(
    command: &str,
) -> Result<Option<&'static str>, &'static str> {
    if packages::parse(command)?.is_some() {
        Ok(Some(risk(command)?))
    } else {
        Ok(None)
    }
}

fn requires_office(args: &serde_json::Value) -> bool {
    if args["requires_office"].as_bool() == Some(true) {
        return true;
    }
    args["command"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .any(|w| {
            matches!(
                w.trim_matches(['\'', '"']).to_ascii_lowercase().as_str(),
                "soffice" | "soffice.com" | "soffice.exe" | "libreoffice"
            )
        })
}

pub(crate) fn required_component(args: &serde_json::Value) -> Component {
    if requires_office(args) {
        Component::Office
    } else {
        Component::Core
    }
}

async fn execute(
    cwd: &Path,
    root: &Path,
    service: &Environment,
    args: ToolCallArgs,
    ctx: &ToolRunContext,
) -> ToolExecutionResult {
    let Some(command) = args.arguments["command"].as_str() else {
        return ToolExecutionResult::error("INVALID_ARGS", "command required");
    };
    let request = match packages::parse(command) {
        Ok(r) => r,
        Err(e) => return ToolExecutionResult::error("INSTALL_DENIED", e),
    };
    if ctx.signal.is_cancelled() {
        return ToolExecutionResult::error("CANCELLED", "command cancelled");
    }
    let programs = match service.programs(required_component(&args.arguments)) {
        Ok(programs) => programs,
        Err(message) => {
            return ToolExecutionResult::error("RUNTIME_UNAVAILABLE", message);
        }
    };
    let timeout = args.arguments["timeout"]
        .as_f64()
        .filter(|v| *v > 0.)
        .unwrap_or(120.);
    let call = Call {
        cwd,
        root,
        programs: &programs,
        ctx,
        timeout,
    };
    match call.run(command, request).await {
        Ok(result) => result,
        Err(e) => ToolExecutionResult::error("RUNTIME_ERROR", e.to_string()),
    }
}

struct Call<'a> {
    cwd: &'a Path,
    root: &'a Path,
    programs: &'a Programs,
    ctx: &'a ToolRunContext,
    timeout: f64,
}

impl Call<'_> {
    async fn run(
        &self,
        command: &str,
        request: Option<packages::Request>,
    ) -> io::Result<ToolExecutionResult> {
        let project = environment::project(self.root, self.cwd)?;
        let scratch = Scratch::create(self.root)?;
        let mut install =
            request.map(|r| Install::stage(&project, r)).transpose()?;
        let overlay = if install.is_some() {
            Overlay::default()
        } else {
            Overlay::load(&project)?
        };
        let (shell, mut variables) = environment::prepare(
            self.programs,
            &scratch.0,
            &project,
            &overlay,
        )?;
        let mut cwd = self.cwd.to_owned();
        let mut body = command.to_owned();
        if let Some(stage) = &install {
            cwd = stage.dir();
            body = stage.command();
            variables.remove("NODE_OPTIONS");
            variables.remove("NODE_PATH");
            variables.insert("PYTHONSAFEPATH".into(), "1".into());
        }
        let script = scratch.0.join("command.ps1");
        let setup = scratch.0.join("bootstrap.ps1");
        // Keep using/param first in the original script; PS 5.1 needs a BOM.
        fs::write(&script, format!("\u{feff}{body}\n"))?;
        fs::write(&setup, concat!("\u{feff}", include_str!("bootstrap.ps1")))?;
        let invocation = Invocation {
            shell,
            variables,
            script: setup,
            timeout: self.timeout,
        };
        let outputs = outputs::Snapshot::new(
            self.cwd,
            self.ctx.output_root.as_deref(),
            install.is_none(),
        );
        let mut result = invocation.run(&cwd, &self.ctx.signal).await;
        if self.ctx.signal.is_cancelled() {
            return Ok(ToolExecutionResult::error(
                "CANCELLED",
                "command cancelled",
            ));
        }
        if !result.is_error() {
            if let Some(stage) = &mut install {
                stage.activate()?;
                return Ok(ToolExecutionResult::success_value(
                    json!({"status":"installed","scope":"project","request":command,"import_checked":true}),
                ));
            }
            outputs.annotate(&mut result);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
