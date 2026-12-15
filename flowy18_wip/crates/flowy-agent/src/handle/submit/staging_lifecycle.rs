//! Classify retired, single-use staging files without deleting anything or
//! modifying the audit/rollback log. Any uncertainty keeps the normal gate.
use super::mutated_paths::{MutatedToolPath, resolve_mutated_tool_path};
use flowy_agent_core::{SessionOrigin, SessionRecord};
use flowy_agent_store::{MutationWalEntry, WalIntentState};
use std::path::{Path, PathBuf};

pub(super) struct TurnStaging<'a> {
    pub record: &'a SessionRecord,
    pub output: &'a Path,
    pub sub: &'a str,
    pub entries: &'a [MutationWalEntry],
    pub tools: &'a [MutatedToolPath],
    pub expected: &'a [String],
}

pub(super) fn retire_cleaned_intermediates(
    paths: &mut Vec<PathBuf>,
    turn: &TurnStaging<'_>,
) {
    let Some(ws) = turn.record.workspace.as_ref() else {
        return;
    };
    if turn.record.origin != SessionOrigin::Home
        || !turn.sub.starts_with("submission-")
        || Path::new(turn.sub).file_name().and_then(|s| s.to_str())
            != Some(turn.sub)
        || turn.output != ws.root.join("outputs").join(turn.sub)
        || !turn.tools.iter().any(|entry| entry.tool == "publish_file")
    {
        return;
    }
    paths.retain(|path| !turn.retired(&ws.root, path));
}

impl TurnStaging<'_> {
    fn retired(&self, cwd: &Path, path: &Path) -> bool {
        // Never infer ownership from a filename prefix, absence alone, or
        // an unsuccessful write. Limit retirement to direct staging children.
        if path.parent() != Some(self.output)
            || !matches!(flowy_core::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return false;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        let reserved = |raw: &str| {
            let leaf = raw
                .trim()
                .trim_matches(['"', '\'', '`'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default();
            leaf.trim_end_matches(['.', ' ']).to_lowercase()
                == name.to_lowercase()
        };
        if self.expected.iter().any(|raw| reserved(raw))
            || self.record.work_contract.as_ref().is_some_and(|wc| {
                wc.required_items
                    .iter()
                    .any(|item| item.filename.as_deref().is_none_or(reserved))
            })
        {
            return false;
        }
        let mut writes = self
            .entries
            .iter()
            .filter(|row| Path::new(&row.target_path) == path);
        let Some(write) = writes.next() else {
            return false;
        };
        if writes.next().is_some()
            || write.intent_state != WalIntentState::Committed
            || write.before_sha256.is_some()
            || write.after_sha256.is_none()
            || write.volume_file_id.is_some()
        {
            return false;
        }
        let mut created = false;
        for entry in self.tools {
            let resolved = resolve_mutated_tool_path(
                entry.tool,
                &entry.path,
                cwd,
                Some(self.output),
                Some(self.sub),
            );
            if entry.tool == "publish_file"
                && reserved(&entry.path.to_string_lossy())
            {
                return false;
            }
            if resolved == path {
                if created
                    || !matches!(
                        entry.tool,
                        "create_xlsx" | "create_docx" | "create_deck"
                    )
                {
                    return false;
                }
                created = true;
            }
        }
        if !created
            || !crate::handle::guards::confined_to(cwd, &path.to_string_lossy())
            || [cwd, &cwd.join("outputs"), self.output].iter().any(|dir| {
                !flowy_core::fs::symlink_metadata(dir).is_ok_and(|m| {
                    m.is_dir()
                        && !m.file_type().is_symlink()
                        && !crate::handle::guards::is_windows_reparse_point(&m)
                })
            })
        {
            return false;
        }
        crate::handle::gate_trace::path(
            write.task_id.as_str(),
            path,
            "retired_staging_file",
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::{
        RequiredDeliverable, SessionWorkspace, WorkContract,
    };
    use flowy_agent_store::{ContentDigest, TaskId, WalSeq};

    #[test]
    fn retirement_requires_isolation_native_creation_and_complete_wal_evidence()
    {
        let root = crate::handle::router_tests::common::temp_dir("retirement");
        let sub = "submission-00000000000000000000000000000001";
        let output = root.join("outputs").join(sub);
        std::fs::create_dir_all(&output).unwrap();
        for (ext, tool) in [
            ("docx", "create_docx"),
            ("xlsx", "create_xlsx"),
            ("pptx", "create_deck"),
        ] {
            let name = format!("intermediate.{ext}");
            let path = output.join(&name);
            let mut record = SessionRecord {
                origin: SessionOrigin::Home,
                workspace: Some(SessionWorkspace {
                    root: root.to_path_buf(),
                }),
                ..SessionRecord::default()
            };
            let row = MutationWalEntry {
                task_id: TaskId::new("own-task").unwrap(),
                wal_seq: WalSeq::new(1),
                target_path: path.display().to_string(),
                before_sha256: None,
                after_sha256: Some(ContentDigest::from_bytes(b"staged")),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 1,
            };
            let retained = |rec: &SessionRecord,
                            rows: &[MutationWalEntry],
                            expected: &[String],
                            creator,
                            publish: &str| {
                let mut paths = vec![path.clone()];
                let tools = [
                    MutatedToolPath {
                        tool: creator,
                        path: PathBuf::from(&name),
                    },
                    MutatedToolPath {
                        tool: "publish_file",
                        path: PathBuf::from(publish),
                    },
                ];
                retire_cleaned_intermediates(
                    &mut paths,
                    &TurnStaging {
                        record: rec,
                        output: &output,
                        sub,
                        tools: &tools,
                        entries: rows,
                        expected,
                    },
                );
                paths.len() == 1
            };
            let rows = std::slice::from_ref(&row);
            let other = "formal.xlsx";
            assert!(!retained(&record, rows, &[], tool, other));
            assert!(retained(&record, &[], &[], tool, other));
            assert!(retained(
                &record,
                rows,
                &[name.to_uppercase()],
                tool,
                other
            ));
            assert!(retained(&record, rows, &[], tool, &name));
            assert!(retained(&record, rows, &[], "edit_xlsx", other));
            assert!(retained(
                &record,
                &[row.clone(), row.clone()],
                &[],
                tool,
                other
            ));
            for suspect in [
                MutationWalEntry {
                    before_sha256: row.after_sha256,
                    ..row.clone()
                },
                MutationWalEntry {
                    after_sha256: None,
                    ..row.clone()
                },
                MutationWalEntry {
                    intent_state: WalIntentState::Prepared,
                    ..row.clone()
                },
                MutationWalEntry {
                    target_path: root.join(&name).display().to_string(),
                    ..row.clone()
                },
            ] {
                assert!(retained(&record, &[suspect], &[], tool, other));
            }
            record.origin = SessionOrigin::Project { project_id: None };
            assert!(retained(&record, rows, &[], tool, other));
            record.origin = SessionOrigin::Home;
            record.work_contract = Some(WorkContract {
                required_items: vec![RequiredDeliverable {
                    filename: Some(name.clone()),
                    extension: ext.into(),
                }],
                ..Default::default()
            });
            assert!(retained(&record, rows, &[], tool, other));
        }
    }
}
