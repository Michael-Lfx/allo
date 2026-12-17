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

fn is_real_dir(dir: &Path) -> bool {
    flowy_core::fs::symlink_metadata(dir).is_ok_and(|meta| {
        meta.is_dir()
            && !meta.file_type().is_symlink()
            && !crate::handle::guards::is_windows_reparse_point(&meta)
    })
}

/// Fail-closed normalized equality reusing `mutation_guard`'s deepest-existing-
/// ancestor canonicalizer so Windows 8.3 short paths, casing, slash variants,
/// and `\\?\` drive-letter prefixes match even after the leaf file is deleted.
/// Lexically unsafe paths (relative, `..`, UNC/device prefixes, `NUL`, reserved
/// device names) always return `false` before issuing any filesystem syscall.
/// `cwd` is passed through because both inputs are already verified absolute;
/// reusing `normalize_irreversible_bypass_key` avoids touching protocol-covered
/// `mutation_guard.rs`.
fn same_normalized_path(cwd: &Path, a: &Path, b: &Path) -> bool {
    if crate::local_path::is_lexical_unsafe_path(a)
        || crate::local_path::is_lexical_unsafe_path(b)
    {
        return false;
    }
    matches!(
        (
            crate::handle::work::normalize_irreversible_bypass_key(cwd, a),
            crate::handle::work::normalize_irreversible_bypass_key(cwd, b),
        ),
        (Ok(ka), Ok(kb)) if ka == kb
    )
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
        || !same_normalized_path(
            &ws.root,
            turn.output,
            &ws.root.join("outputs").join(turn.sub),
        )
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
        if crate::local_path::is_lexical_unsafe_path(path) {
            return false;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        if !same_normalized_path(cwd, parent, self.output)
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
        let mut writes = self.entries.iter().filter(|row| {
            same_normalized_path(cwd, Path::new(&row.target_path), path)
        });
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
        let mut matched_creator: Option<PathBuf> = None;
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
            if same_normalized_path(cwd, &resolved, path) {
                if matched_creator.is_some()
                    || !crate::office_write::is_office_creator(entry.tool)
                {
                    return false;
                }
                matched_creator = Some(resolved);
            }
        }
        let Some(creator_path) = matched_creator else {
            return false;
        };
        // Keep symlink rejection on the matched retirement paths rather than
        // inside `same_normalized_path`, so duplicate WAL rows or non-creator
        // writes routed through a junction still block retirement.
        if !crate::handle::guards::confined_to(cwd, &path.to_string_lossy())
            || ![cwd, &cwd.join("outputs"), self.output, parent]
                .iter()
                .all(|dir| is_real_dir(dir))
            || ![
                cwd,
                self.output,
                path,
                Path::new(&write.target_path),
                creator_path.as_path(),
            ]
            .iter()
            .all(|candidate| {
                flowy_core::persistence::ensure_no_symlink_components(candidate)
                    .is_ok()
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

    #[test]
    fn windows_normalized_staging_paths_retire_and_reject_unsafe_aliases() {
        let root =
            crate::handle::router_tests::common::temp_dir("retirement-norm");
        let sub = "submission-00000000000000000000000000000002";
        let output = root.join("outputs").join(sub);
        std::fs::create_dir_all(&output).unwrap();
        let name = "probe_time.xlsx";
        let raw_path = output.join(name);
        let canon_output = flowy_core::fs::canonicalize(&output).unwrap();
        let canon_str = canon_output.to_string_lossy().into_owned();
        let canon_stripped = PathBuf::from(
            canon_str.strip_prefix(r"\\?\").unwrap_or(&canon_str),
        );
        let canon_path = canon_stripped.join(name);
        let record = SessionRecord {
            origin: SessionOrigin::Home,
            workspace: Some(SessionWorkspace {
                root: root.to_path_buf(),
            }),
            ..SessionRecord::default()
        };
        let tools = [
            MutatedToolPath {
                tool: "create_xlsx",
                path: PathBuf::from(name),
            },
            MutatedToolPath {
                tool: "publish_file",
                path: PathBuf::from("formal.xlsx"),
            },
        ];
        let mk_row = |target_path: String| MutationWalEntry {
            task_id: TaskId::new("own-task").unwrap(),
            wal_seq: WalSeq::new(1),
            target_path,
            before_sha256: None,
            after_sha256: Some(ContentDigest::from_bytes(b"staged")),
            intent_state: WalIntentState::Committed,
            volume_file_id: None,
            recorded_at_ms: 1,
        };

        // Canonical WAL path (e.g. expanded 8.3 runneradmin on Windows) must
        // retire both raw short-path and canonical duplicate entries.
        let mut both = vec![raw_path.clone(), canon_path.clone()];
        let canon_row = mk_row(canon_path.display().to_string());
        retire_cleaned_intermediates(
            &mut both,
            &TurnStaging {
                record: &record,
                output: &output,
                sub,
                entries: std::slice::from_ref(&canon_row),
                tools: &tools,
                expected: &[],
            },
        );
        assert!(both.is_empty(), "expected both aliases retired: {both:?}");

        // Redundant `.` segment in WAL path also retires cleanly.
        let mut dot_paths = vec![raw_path.clone()];
        let dot_row = mk_row(output.join(".").join(name).display().to_string());
        retire_cleaned_intermediates(
            &mut dot_paths,
            &TurnStaging {
                record: &record,
                output: &output,
                sub,
                entries: std::slice::from_ref(&dot_row),
                tools: &tools,
                expected: &[],
            },
        );
        assert!(
            dot_paths.is_empty(),
            "expected dot-segment alias retired: {dot_paths:?}"
        );

        #[cfg(windows)]
        {
            for variant in [
                canon_path.display().to_string().to_uppercase(),
                format!(r"\\?\{}", canon_path.display()),
            ] {
                let mut paths = vec![raw_path.clone()];
                let row = mk_row(variant);
                retire_cleaned_intermediates(
                    &mut paths,
                    &TurnStaging {
                        record: &record,
                        output: &output,
                        sub,
                        entries: std::slice::from_ref(&row),
                        tools: &tools,
                        expected: &[],
                    },
                );
                assert!(
                    paths.is_empty(),
                    "expected Windows alias retired: {paths:?}"
                );
            }
            // Verbatim drive-letter path inside `paths` itself also retires.
            let mut verbatim_paths =
                vec![PathBuf::from(format!(r"\\?\{}", canon_path.display()))];
            retire_cleaned_intermediates(
                &mut verbatim_paths,
                &TurnStaging {
                    record: &record,
                    output: &output,
                    sub,
                    entries: std::slice::from_ref(&canon_row),
                    tools: &tools,
                    expected: &[],
                },
            );
            assert!(
                verbatim_paths.is_empty(),
                "expected verbatim candidate retired: {verbatim_paths:?}"
            );
            // Two WAL rows targeting the same file via raw + uppercase alias
            // must both match `writes` and stay retained.
            let mut dup_paths = vec![raw_path.clone()];
            let dup_rows = [
                mk_row(raw_path.display().to_string()),
                mk_row(canon_path.display().to_string().to_uppercase()),
            ];
            retire_cleaned_intermediates(
                &mut dup_paths,
                &TurnStaging {
                    record: &record,
                    output: &output,
                    sub,
                    entries: &dup_rows,
                    tools: &tools,
                    expected: &[],
                },
            );
            assert_eq!(dup_paths.len(), 1);
        }

        // Lexically unsafe / relative / UNC / device-prefix WAL targets must
        // fail closed before any filesystem syscall (remain retained).
        for unsafe_target in [
            String::new(),
            format!("outputs/{sub}/{name}"),
            format!("C:{name}"),
            format!(r"\\?\outputs\{sub}\{name}"),
            format!(r"\\?\C:outputs\{sub}\{name}"),
            format!(r"\\.\{}", canon_path.display()),
            format!(
                "//?/{}",
                canon_path.display().to_string().replace('\\', "/")
            ),
            format!(r"\\?\\\?\{}", canon_path.display()),
            format!(r"\\attacker\share\{name}"),
            output
                .join("nested")
                .join("..")
                .join(name)
                .display()
                .to_string(),
            root.join(name).display().to_string(),
        ] {
            assert!(
                !same_normalized_path(
                    &root,
                    Path::new(&unsafe_target),
                    &raw_path,
                ),
                "unsafe path must fail closed: {unsafe_target}"
            );
            let mut paths = vec![raw_path.clone()];
            let row = mk_row(unsafe_target);
            retire_cleaned_intermediates(
                &mut paths,
                &TurnStaging {
                    record: &record,
                    output: &output,
                    sub,
                    entries: std::slice::from_ref(&row),
                    tools: &tools,
                    expected: &[],
                },
            );
            assert_eq!(paths.len(), 1);
        }

        // Symlink / NTFS junction aliases (including 4-hop ancestor loops and
        // `turn.output` intermediate links) must fail closed.
        let make_link = |link: &Path, target: &Path| -> bool {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target, link).is_ok()
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(link)
                    .arg(target)
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                    .is_ok_and(|o| o.status.success())
            }
        };
        let outer =
            crate::handle::router_tests::common::temp_dir("retirement-junc");
        let ws = outer.join("ws");
        let ws_out = ws.join("outputs").join(sub);
        std::fs::create_dir_all(&ws_out).unwrap();
        let junc_sub = ws.join("outputs").join("junc_sub");
        let junc_outputs = ws.join("link_outputs");
        let junc_outer = ws.join("junc_outer");
        let ws_rec = SessionRecord {
            origin: SessionOrigin::Home,
            workspace: Some(SessionWorkspace { root: ws.clone() }),
            ..SessionRecord::default()
        };
        let ws_real = ws_out.join(name);
        let ws_row = mk_row(ws_real.display().to_string());
        let linked = make_link(&junc_sub, &ws_out)
            && make_link(&junc_outputs, &ws.join("outputs"))
            && make_link(&junc_outer, &outer);
        if linked {
            let link_out_sub = junc_outputs.join(sub);
            for (cand, out_override) in [
                (junc_sub.join(name), &ws_out),
                (link_out_sub.join(name), &ws_out),
                (
                    junc_outer.join("ws").join("outputs").join(sub).join(name),
                    &ws_out,
                ),
                (ws_real.clone(), &link_out_sub),
            ] {
                let mut paths = vec![cand];
                retire_cleaned_intermediates(
                    &mut paths,
                    &TurnStaging {
                        record: &ws_rec,
                        output: out_override,
                        sub,
                        entries: std::slice::from_ref(&ws_row),
                        tools: &tools,
                        expected: &[],
                    },
                );
                assert_eq!(paths.len(), 1);
            }
            // Junction-routed WAL row must also be rejected (and if paired
            // with the real row, must block as duplicate writes).
            for rows in [
                vec![mk_row(junc_sub.join(name).display().to_string())],
                vec![ws_row, mk_row(junc_sub.join(name).display().to_string())],
            ] {
                let mut paths = vec![ws_real.clone()];
                retire_cleaned_intermediates(
                    &mut paths,
                    &TurnStaging {
                        record: &ws_rec,
                        output: &ws_out,
                        sub,
                        entries: &rows,
                        tools: &tools,
                        expected: &[],
                    },
                );
                assert_eq!(paths.len(), 1);
            }
        }
        #[cfg(windows)]
        {
            let _ = std::fs::remove_dir(&junc_outer);
            let _ = std::fs::remove_dir(&junc_outputs);
            let _ = std::fs::remove_dir(&junc_sub);
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&junc_outer);
            let _ = std::fs::remove_file(&junc_outputs);
            let _ = std::fs::remove_file(&junc_sub);
        }
    }
}
