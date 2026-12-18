//! Mutated file-tool path resolution, tool call/result pairing, and WAL union for terminal verification.

use std::path::{Path, PathBuf};

use flowy_agent_core::types::Role;

pub(super) struct MutatedToolPath {
    pub(super) tool: &'static str,
    pub(super) path: PathBuf,
}

pub(super) fn resolve_mutated_tool_path(
    tool: &str,
    raw: &Path,
    cwd: &Path,
    output_root: Option<&Path>,
    submission_id: Option<&str>,
) -> PathBuf {
    match tool {
        "write_file" | "edit_file" => {
            if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                cwd.join(raw)
            }
        }
        name if crate::office::tracked_writer(name).is_some() => {
            crate::office_write::resolve_turn_path(
                cwd.to_str(),
                output_root,
                &raw.to_string_lossy(),
            )
        }
        "publish_file" => {
            let raw_str = raw.to_string_lossy();
            if let Some(out_root) = output_root
                && let Ok(rel) =
                    crate::publish_tool::normalize_publish_relative_path(
                        &raw_str,
                        out_root,
                        submission_id.unwrap_or(""),
                    )
            {
                out_root.join(rel)
            } else {
                crate::office_write::resolve_turn_path(
                    cwd.to_str(),
                    output_root,
                    &raw_str,
                )
            }
        }
        _ => raw.to_path_buf(),
    }
}

fn parse_mutated_tool_call(
    name: &str,
    arguments: &str,
) -> Option<MutatedToolPath> {
    mutated_tool_path(name, || serde_json::from_str(arguments).ok())
}

fn mutated_tool_path(
    name: &str,
    parse: impl FnOnce() -> Option<serde_json::Value>,
) -> Option<MutatedToolPath> {
    // Only Excel needs arguments before path extraction. Share that parse.
    let parsed = std::cell::LazyCell::new(parse);
    let static_tool = match name {
        "write_file" => "write_file",
        "edit_file" => "edit_file",
        "bash" => {
            return Some(MutatedToolPath {
                tool: "bash",
                path: PathBuf::from("<shell:bash>"),
            });
        }
        "powershell" => {
            return Some(MutatedToolPath {
                tool: "powershell",
                path: PathBuf::from("<shell:powershell>"),
            });
        }
        _ => crate::office::mutation_name(name, || parsed.as_ref())?,
    };
    let path = parsed
        .as_ref()
        .and_then(|parsed| {
            parsed
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from(format!("<{static_tool}>")));
    Some(MutatedToolPath {
        tool: static_tool,
        path,
    })
}

pub(super) fn submission_mutated_files(
    messages: &[flowy_agent_core::Message],
    submission_id: Option<&str>,
) -> Vec<MutatedToolPath> {
    struct PendingToolCall<'a> {
        call_id: &'a str,
        mutated: Option<MutatedToolPath>,
        settled_is_error: Option<bool>,
    }

    let slice = match submission_id {
        Some(sub) => messages
            .iter()
            .rposition(|msg| msg.role == Role::User && msg.id == sub)
            .map_or(&[][..], |idx| &messages[idx..]),
        None => messages,
    };
    let mut calls: Vec<PendingToolCall<'_>> = Vec::new();
    for msg in slice {
        for block in &msg.content {
            match block {
                flowy_agent_core::types::ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    calls.push(PendingToolCall {
                        call_id: id.as_str(),
                        mutated: parse_mutated_tool_call(
                            name.as_str(),
                            arguments.as_str(),
                        ),
                        settled_is_error: None,
                    });
                }
                flowy_agent_core::types::ContentBlock::ToolResult {
                    tool_call_id,
                    is_error,
                    ..
                } => {
                    if let Some(pending) = calls.iter_mut().find(|entry| {
                        entry.settled_is_error.is_none()
                            && entry.call_id == tool_call_id.as_str()
                    }) {
                        pending.settled_is_error =
                            Some(is_error.unwrap_or(false));
                    }
                }
                _ => {}
            }
        }
    }
    calls
        .into_iter()
        .filter(|entry| entry.settled_is_error != Some(true))
        .filter_map(|entry| entry.mutated)
        .collect()
}

pub(super) fn submission_invoked_mutating_file_tool(
    messages: &[flowy_agent_core::Message],
    submission_id: Option<&str>,
) -> bool {
    let slice = match submission_id {
        Some(sub) => messages
            .iter()
            .rposition(|msg| msg.role == Role::User && msg.id == sub)
            .map_or(&[][..], |idx| &messages[idx..]),
        None => messages,
    };
    slice.iter().any(|msg| {
        msg.content.iter().any(|block| {
            matches!(block,flowy_agent_core::types::ContentBlock::ToolCall { name,arguments,.. }
                    if parse_mutated_tool_call(name,arguments).is_some())
        })
    })
}

/// A missing store, an unreadable WAL and an empty WAL are distinct evidence.
pub(super) fn read_turn_wal(
    store: Option<&flowy_agent_store::RuntimeStore>,
    task_id: &str,
) -> flowy_agent_store::StoreResult<
    Option<Vec<flowy_agent_store::MutationWalEntry>>,
> {
    store
        .map(|store| {
            let tid = flowy_agent_store::TaskId::new(task_id)?;
            store.list_mutation_wal(&tid)
        })
        .transpose()
}

/// Unions authoritative host WAL `Committed` and unsettled `Prepared`
/// mutations for `task_id` into the terminal verification gate so no disk write
/// (especially Office artifacts) can bypass deterministic verification.
pub(super) fn union_terminal_gate_wal_mutations(
    wal_entries: &[flowy_agent_store::MutationWalEntry],
    task_id: &str,
    office_paths: &mut Vec<PathBuf>,
    mutated: &mut Vec<PathBuf>,
) {
    for wal in wal_entries {
        if !matches!(
            wal.intent_state,
            flowy_agent_store::WalIntentState::Committed
                | flowy_agent_store::WalIntentState::Prepared
        ) {
            continue;
        }
        let wal_path = PathBuf::from(&wal.target_path);
        crate::handle::gate_trace::path(task_id, &wal_path, "wal");
        if crate::handle::work::is_deterministic_office_extension(&wal_path)
            && !office_paths.iter().any(|existing| {
                crate::verify::report_binding::paths_match_normalized(
                    existing, &wal_path,
                ) || existing == &wal_path
            })
        {
            office_paths.push(wal_path.clone());
        }
        if !mutated.iter().any(|existing| {
            crate::verify::report_binding::paths_match_normalized(
                existing, &wal_path,
            ) || existing == &wal_path
        }) {
            mutated.push(wal_path);
        }
    }
}

#[cfg(test)]
mod mutated_path_tests {
    #[test]
    fn non_path_calls_skip_argument_parsing() {
        for name in [
            "read_file",
            "grep",
            "inspect_office",
            "verify_deck",
            "verify_artifact",
            "external_tool",
            "bash",
            "powershell",
        ] {
            let entry =
                super::mutated_tool_path(name, || panic!("parsed {name}"));
            if matches!(name, "bash" | "powershell") {
                let entry = entry.unwrap();
                assert_eq!(entry.tool, name);
                assert_eq!(
                    entry.path,
                    std::path::PathBuf::from(format!("<shell:{name}>"))
                );
            } else {
                assert!(entry.is_none());
            }
        }
    }

    #[test]
    fn validation_exemption_requires_excel_and_literal_true() {
        for name in [
            "create_docx",
            "create_deck",
            "edit_docx",
            "edit_deck",
            "publish_file",
        ] {
            assert!(
                super::parse_mutated_tool_call(
                    name,
                    r#"{"validate_only":true}"#
                )
                .is_some()
            );
        }
        for name in ["create_xlsx", "edit_xlsx"] {
            for args in [
                "{}",
                "{",
                r#"{"validate_only":"true"}"#,
                r#"{"validate_only":1}"#,
            ] {
                assert!(super::parse_mutated_tool_call(name, args).is_some());
            }
        }
    }

    #[test]
    fn xlsx_validation_is_not_a_mutation() {
        for name in ["create_xlsx", "edit_xlsx"] {
            assert!(
                super::parse_mutated_tool_call(
                    name,
                    r#"{"validate_only":true,"path":"a.xlsx"}"#
                )
                .is_none()
            );
            assert!(
                super::parse_mutated_tool_call(
                    name,
                    r#"{"validate_only":false,"path":"a.xlsx"}"#
                )
                .is_some()
            );
        }
        assert!(
            super::parse_mutated_tool_call(
                "write_file",
                r#"{"validate_only":true,"path":"a.xlsx"}"#
            )
            .is_some()
        );
    }

    use std::path::{Path, PathBuf};

    use super::{resolve_mutated_tool_path, submission_mutated_files};

    #[test]
    fn resolves_mutated_office_paths_per_tool_semantics_in_home_mode() {
        let cwd = PathBuf::from("/home-ws");
        let sub_id = "submission-0001";
        let output_root = cwd.join("outputs").join(sub_id);

        // write_file / edit_file always resolve relative paths against cwd.
        assert_eq!(
            resolve_mutated_tool_path(
                "write_file",
                Path::new("report.pptx"),
                &cwd,
                Some(&output_root),
                Some(sub_id),
            ),
            cwd.join("report.pptx")
        );
        assert_eq!(
            resolve_mutated_tool_path(
                "edit_file",
                Path::new("budget.xlsx"),
                &cwd,
                Some(&output_root),
                Some(sub_id),
            ),
            cwd.join("budget.xlsx")
        );

        // create_deck resolves relative paths against output_root.
        assert_eq!(
            resolve_mutated_tool_path(
                "create_deck",
                Path::new("report.pptx"),
                &cwd,
                Some(&output_root),
                Some(sub_id),
            ),
            output_root.join("report.pptx")
        );

        // publish_file normalizes backslashes, leading `./`, `outputs/<sub>/`,
        // and in-scope absolute paths via the single-source helper.
        assert_eq!(
            resolve_mutated_tool_path(
                "publish_file",
                Path::new("./report.pptx"),
                &cwd,
                Some(&output_root),
                Some(sub_id),
            ),
            output_root.join("report.pptx")
        );
        assert_eq!(
            resolve_mutated_tool_path(
                "publish_file",
                Path::new(r".\outputs\submission-0001\report.pptx"),
                &cwd,
                Some(&output_root),
                Some(sub_id),
            ),
            output_root.join("report.pptx")
        );
        let abs_ws = std::env::temp_dir().join("flowy-submit-abs-ws");
        let abs_out = abs_ws.join("outputs").join(sub_id);
        let abs_report = abs_out.join("report.pptx");
        assert_eq!(
            resolve_mutated_tool_path(
                "publish_file",
                &abs_report,
                &abs_ws,
                Some(&abs_out),
                Some(sub_id),
            ),
            abs_out.join("report.pptx")
        );
    }

    #[test]
    fn submission_mutated_files_pairs_reused_tool_call_ids_in_order() {
        use flowy_agent_core::types::{ContentBlock, MessageSource, Role};

        let sub = "submission-reuse-0001";
        let make_msg = |id: &str,
                        role: Role,
                        source: MessageSource,
                        content: Vec<ContentBlock>| {
            flowy_agent_core::Message {
                id: id.to_owned(),
                role,
                content,
                source,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            }
        };
        let messages = vec![
            make_msg(
                sub,
                Role::User,
                MessageSource::User,
                vec![ContentBlock::text("make deck")],
            ),
            // Step 1: failed create_deck with call_0 -> excluded.
            make_msg(
                "a1",
                Role::Assistant,
                MessageSource::Model {
                    provider: "mock".into(),
                    model: "mock".into(),
                },
                vec![ContentBlock::ToolCall {
                    id: "call_0".to_owned(),
                    name: "create_deck".to_owned(),
                    arguments: r#"{"path":"failed.pptx"}"#.to_owned(),
                }],
            ),
            make_msg(
                "t1",
                Role::User,
                MessageSource::Tool {
                    tool: "create_deck".into(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "call_0".to_owned(),
                    content: vec![ContentBlock::text("err")],
                    is_error: Some(true),
                    artifact: None,
                }],
            ),
            // Step 2: succeeded create_deck reusing call_0 -> MUST be kept.
            make_msg(
                "a2",
                Role::Assistant,
                MessageSource::Model {
                    provider: "mock".into(),
                    model: "mock".into(),
                },
                vec![ContentBlock::ToolCall {
                    id: "call_0".to_owned(),
                    name: "create_deck".to_owned(),
                    arguments: r#"{"path":"report.pptx"}"#.to_owned(),
                }],
            ),
            make_msg(
                "t2",
                Role::User,
                MessageSource::Tool {
                    tool: "create_deck".into(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "call_0".to_owned(),
                    content: vec![ContentBlock::text("ok")],
                    is_error: Some(false),
                    artifact: None,
                }],
            ),
            // Step 3: later verify_artifact reusing call_0 fails -> MUST NOT erase Step 2!
            make_msg(
                "a3",
                Role::Assistant,
                MessageSource::Model {
                    provider: "mock".into(),
                    model: "mock".into(),
                },
                vec![ContentBlock::ToolCall {
                    id: "call_0".to_owned(),
                    name: "verify_artifact".to_owned(),
                    arguments: r#"{"path":"report.pptx"}"#.to_owned(),
                }],
            ),
            make_msg(
                "t3",
                Role::User,
                MessageSource::Tool {
                    tool: "verify_artifact".into(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "call_0".to_owned(),
                    content: vec![ContentBlock::text("invalid args")],
                    is_error: Some(true),
                    artifact: None,
                }],
            ),
        ];

        let mutated = submission_mutated_files(&messages, Some(sub));
        assert_eq!(mutated.len(), 1);
        assert_eq!(mutated[0].tool, "create_deck");
        assert_eq!(mutated[0].path, PathBuf::from("report.pptx"));
    }

    #[test]
    fn concurrent_session_removal_during_submit_returns_error_without_panicking()
     {
        use std::sync::Arc;
        use std::time::{SystemTime, UNIX_EPOCH};

        use flowy_agent_core::{
            ToolProvider, ToolProviderContext, tools::ToolRegistry,
        };

        use crate::handle::{AgentHandle, HostState, lock};

        struct DropLiveSessionProvider {
            state: Arc<HostState>,
            target_session: String,
        }

        impl ToolProvider for DropLiveSessionProvider {
            fn id(&self) -> &'static str {
                "test-drop-live-session"
            }

            fn register_tools(
                &self,
                ctx: &ToolProviderContext<'_>,
                _registry: &ToolRegistry,
            ) {
                if ctx.session_id == self.target_session {
                    lock(&self.state.live).remove(ctx.session_id);
                }
            }
        }

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-submit-missing-live-{}-{stamp}",
            std::process::id()
        ));
        flowy_core::fs::create_dir_all(&root).expect("create test root");

        let handle = AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..crate::LlmConfig::default()
            },
        );
        let sid = handle.create_session().expect("create session");
        handle.register_tool_provider(Arc::new(DropLiveSessionProvider {
            state: Arc::clone(&handle.inner.state),
            target_session: sid.clone(),
        }));
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");

        let dispatch = lock(&handle.inner.state.dispatch);
        let result = handle.inner.submit_message_targeted_locked(
            Some(&sid),
            "trigger concurrent session removal",
            None,
            None,
            None,
            None,
        );
        drop(dispatch);

        assert_eq!(result, Err("notice.agent_failed"));
        assert!(!engine.is_active(&sid));
        drop(handle);
        let _ = flowy_core::fs::remove_dir_all(&root);
    }

    #[test]
    fn terminal_gate_wal_union_includes_prepared_and_committed_office_only() {
        let store = flowy_agent_store::RuntimeStore::open_in_memory(
            flowy_agent_store::BootId::generate(),
            flowy_agent_store::HostImmutableConfig::default(),
        )
        .expect("in-memory store");
        let tid = flowy_agent_store::TaskId::new("task-office-wal-union")
            .expect("tid");
        store
            .with_short_write_tx(|tx| {
                for (seq, path, state) in [
                    (
                        1_u32,
                        "/ws/prepared.xlsx",
                        flowy_agent_store::WalIntentState::Prepared,
                    ),
                    (
                        2_u32,
                        "/ws/committed.pptx",
                        flowy_agent_store::WalIntentState::Committed,
                    ),
                    (
                        3_u32,
                        "/ws/aborted.docx",
                        flowy_agent_store::WalIntentState::Failed,
                    ),
                    (
                        4_u32,
                        "/ws/rolled_back.xlsx",
                        flowy_agent_store::WalIntentState::RolledBack,
                    ),
                ] {
                    tx.append_mutation_wal(
                        &flowy_agent_store::MutationWalEntry {
                            task_id: tid.clone(),
                            wal_seq: flowy_agent_store::WalSeq::new(u64::from(
                                seq,
                            )),
                            target_path: path.to_owned(),
                            before_sha256: None,
                            after_sha256: None,
                            intent_state: state,
                            volume_file_id: None,
                            recorded_at_ms: 100 + i64::from(seq),
                        },
                    )?;
                }
                Ok(())
            })
            .expect("seed wal");

        let mut office_paths = Vec::new();
        let mut mutated = Vec::new();
        let rows = super::read_turn_wal(Some(&store), tid.as_str())
            .unwrap()
            .unwrap();
        super::union_terminal_gate_wal_mutations(
            &rows,
            tid.as_str(),
            &mut office_paths,
            &mut mutated,
        );
        let got: Vec<&str> =
            office_paths.iter().filter_map(|p| p.to_str()).collect();
        assert_eq!(got, vec!["/ws/prepared.xlsx", "/ws/committed.pptx"]);
        assert_eq!(mutated.len(), 2);
    }
}
