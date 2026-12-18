//! Mounts the six opus tools onto a full-permission Worker.
//!
//! `register_tools` only inserts definitions. Disk work happens when a tool runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_agent_core::{
    PreToolDecision, ToolCallArgs, ToolDefinition, ToolExecutionResult,
    ToolPolicyContext, ToolProvider, ToolProviderContext, ToolRegistry,
    ToolRunContext,
};
use serde_json::{Value, json};

use crate::bible_write::bible_upsert;
use crate::opus_create::opus_create;
use crate::policy::is_project;
use crate::production::run_production;
use crate::script_read::{
    opus_overview, script_estimate_duration, script_outline, script_validate,
};

const PROVIDER_ID: &str = "creation";

#[derive(Clone, Debug)]
pub struct CreationToolProvider {
    catalog_path: PathBuf,
}

impl CreationToolProvider {
    #[must_use]
    pub const fn new(catalog_path: PathBuf) -> Self {
        Self { catalog_path }
    }

    #[must_use]
    pub fn catalog_path(&self) -> &Path {
        &self.catalog_path
    }
}

impl ToolProvider for CreationToolProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    fn version(&self) -> Option<&str> {
        Some("creation-tools-v1")
    }

    fn register_tools(
        &self,
        _ctx: &ToolProviderContext<'_>,
        registry: &ToolRegistry,
    ) {
        let catalog = Arc::new(self.catalog_path.clone());
        registry.register(Arc::new(tool(
            "opus_create",
            "Create an opus folder and index it. Does not publish files and does not switch the session.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "parent": { "type": "string", "description": "Absolute directory outside the conversation sandbox." },
                    "logline": { "type": "string" }
                },
                "required": ["title", "parent"],
                "additionalProperties": false
            }),
            false,
            {
                let catalog = Arc::clone(&catalog);
                move |args, run| {
                    opus_create(
                        &catalog,
                        run.bound_session_id(),
                        &run.session_origin,
                        run.cwd.as_deref().map(Path::new),
                        &args.arguments,
                    )
                }
            },
        )));
        registry.register(Arc::new(tool(
            "opus_overview",
            "Read the bound opus brief, including a truncation marker when the brief was shortened.",
            empty_object(),
            true,
            {
                let catalog = Arc::clone(&catalog);
                move |_args, run| {
                    opus_overview(&catalog, run.bound_session_id())
                }
            },
        )));
        registry.register(Arc::new(tool(
            "bible_upsert",
            "Write or delete one character, place, prop, or style card in the bound opus. Delete waits for approval.",
            json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["character", "place", "prop", "style"] },
                    "name": { "type": "string" },
                    "body": { "type": "string" },
                    "delete": { "type": "boolean" }
                },
                "required": ["kind"],
                "additionalProperties": false
            }),
            false,
            {
                let catalog = Arc::clone(&catalog);
                move |args, run| {
                    bible_upsert(
                        &catalog,
                        run.bound_session_id(),
                        &run.session_origin,
                        &args.arguments,
                    )
                }
            },
        )));
        registry.register(Arc::new(tool(
            "script_validate",
            "Validate one episode inside the bound opus. The text is stable for the same file.",
            path_object(),
            true,
            {
                let catalog = Arc::clone(&catalog);
                move |args, run| {
                    script_validate(
                        &catalog,
                        run.bound_session_id(),
                        &args.arguments,
                    )
                }
            },
        )));
        registry.register(Arc::new(tool(
            "script_outline",
            "List scene anchors and titles for one episode.",
            path_object(),
            true,
            {
                let catalog = Arc::clone(&catalog);
                move |args, run| {
                    script_outline(
                        &catalog,
                        run.bound_session_id(),
                        &args.arguments,
                    )
                }
            },
        )));
        registry.register(Arc::new(tool(
            "script_estimate_duration",
            "Estimate dialogue duration for one episode. Action paragraphs stay untimed.",
            path_object(),
            true,
            {
                let catalog = Arc::clone(&catalog);
                move |args, run| {
                    script_estimate_duration(
                        &catalog,
                        run.bound_session_id(),
                        &args.arguments,
                    )
                }
            },
        )));
        for (name, description, read_only) in PRODUCTION_TOOLS {
            let catalog = Arc::clone(&catalog);
            registry.register(Arc::new(tool(
                name,
                description,
                crate::production::parameters(name),
                *read_only,
                move |args, run| {
                    run_production(
                        &catalog,
                        &run.session_origin,
                        run.bound_session_id(),
                        name,
                        &args.arguments,
                    )
                },
            )));
        }
    }

    fn evaluate_pre_tool(
        &self,
        tool_name: &str,
        args: &Value,
        ctx: &ToolPolicyContext<'_>,
    ) -> Option<PreToolDecision> {
        if matches!(
            tool_name,
            "image_submit" | "video_submit" | "export_submit"
        ) {
            if !is_project(ctx.origin) {
                return Some(PreToolDecision::Deny {
                    reason: "production writes belong to the project session"
                        .into(),
                });
            }
            return Some(PreToolDecision::Ask {
                target_summary: tool_name.to_string(),
                args_hash: String::new(),
                risk_reason:
                    "spending or adopting a clip waits for confirmation".into(),
                command_preview: tool_name.to_string(),
            });
        }
        if matches!(
            tool_name,
            "episode_upsert" | "asset_extract" | "segment_save" | "take_adopt"
        ) && !is_project(ctx.origin)
        {
            return Some(PreToolDecision::Deny {
                reason: "production writes belong to the project session"
                    .into(),
            });
        }
        if tool_name != "bible_upsert" {
            return None;
        }
        if !is_project(ctx.origin) {
            return Some(PreToolDecision::Deny {
                reason: "creation writes belong to the project session".into(),
            });
        }
        if args.get("delete").and_then(Value::as_bool) == Some(true) {
            let kind =
                args.get("kind").and_then(Value::as_str).unwrap_or("card");
            let name = args.get("name").and_then(Value::as_str).unwrap_or("");
            return Some(PreToolDecision::Ask {
                target_summary: format!("delete {kind} {name}"),
                args_hash: String::new(),
                risk_reason:
                    "deleting a bible card removes it from the opus folder"
                        .into(),
                command_preview: format!("bible_upsert delete {kind} {name}"),
            });
        }
        None
    }

    fn router_capability_hint(&self) -> Option<String> {
        Some(
            "goal_capability finishes the task: opus_create bible_upsert script_validate episode_upsert asset_extract segment_save video_submit export_submit"
                .into(),
        )
    }

    fn worker_prompt_hint(
        &self,
        _ctx: &ToolProviderContext<'_>,
    ) -> Option<String> {
        Some(
            "Opus markdown stays in the project workspace. studio_status reads the creation store and does not include prompts. image_submit, video_submit, and export_submit wait for the user. Do not invent bible ids. The host builds ffmpeg arguments."
                .into(),
        )
    }
}

fn tool(
    name: &'static str,
    description: &'static str,
    parameters: Value,
    read_only: bool,
    body: impl Fn(ToolCallArgs, ToolRunContext) -> ToolExecutionResult
    + Send
    + Sync
    + 'static,
) -> ToolDefinition {
    ToolDefinition::new(name, description, parameters, move |args, run| {
        let outcome = body(args, run);
        Box::pin(async move { outcome })
    })
    .with_read_only(read_only)
}

const PRODUCTION_TOOLS: &[(&str, &str, bool)] = &[
    (
        "studio_status",
        "List episodes and open tasks for the bound opus. Prompts are omitted.",
        true,
    ),
    (
        "episode_upsert",
        "Bind an episode number to a script file that already exists.",
        false,
    ),
    (
        "asset_extract",
        "Save this episode's characters, scenes, and props. Pass appearance, the default styling, extra stylings, scene time and light, and at most three plot-critical props. Do not invent ids.",
        false,
    ),
    (
        "segment_save",
        "Save one 8-15s storyboard segment, including atmosphere, video_prompt, scene, characters, and props.",
        false,
    ),
    (
        "image_submit",
        "Queue a reference image. A stored picture prompt is used when the card has one. Approval is required first.",
        false,
    ),
    (
        "video_submit",
        "Queue one segment video. Approval is required first.",
        false,
    ),
    (
        "take_adopt",
        "Mark one downloaded take as the primary video.",
        false,
    ),
    (
        "export_submit",
        "Queue a concat of the primary takes. Approval is required first.",
        false,
    ),
];

fn empty_object() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

fn path_object() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Episode path relative to the opus folder." }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}
