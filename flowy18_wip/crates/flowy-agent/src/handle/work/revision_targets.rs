//! Interpret explicit file changes once, before registration. The resulting
//! scope travels with the correction even if the original receipt is cancelled.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_agent_core::tools::GuardedWriteHook;
use flowy_agent_core::{
    AcceptedMessage, CorrectionRecord, SessionOrigin, SessionRecord,
    WorkContract,
};

use crate::handle::workspace_lock::normalize_target_file_key;
use crate::verify::BriefContract;

fn same_target(a: &str, b: &str) -> bool {
    normalize_target_file_key(a)
        .is_some_and(|key| normalize_target_file_key(b).as_ref() == Some(&key))
}

fn add_path(paths: &mut Vec<String>, path: &str) {
    if !paths.iter().any(|existing| same_target(existing, path)) {
        paths.push(path.to_owned());
    }
}

#[derive(Default)]
struct FileDirectives {
    inputs: Vec<String>,
    writes: Vec<String>,
    deliveries: Vec<String>,
    append: bool,
}

// Only consume a path immediately following an explicit directive. Preserve
// spaces inside quotes and validate paths exactly as the workspace lock does.
fn path_argument(text: &str) -> Option<(String, &str)> {
    let text =
        text.trim_start_matches(|c: char| c.is_whitespace() || c == '：');
    let (name, rest) = match text.chars().next()? {
        start @ ('\'' | '"' | '`' | '“' | '「') => {
            let end = match start {
                '“' => '”',
                '「' => '」',
                _ => start,
            };
            text[start.len_utf8()..].split_once(end)?
        }
        _ => {
            let pos = text.find(char::is_whitespace).unwrap_or(text.len());
            text.split_at(pos)
        }
    };
    let path = name.strip_suffix('.').unwrap_or(name).replace('\\', "/");
    let path = path.trim_start_matches("./");
    if path
        .rsplit_once('.')?
        .1
        .chars()
        .all(|c| c.is_ascii_alphanumeric())
        && normalize_target_file_key(path).is_some()
        && !flowy_agent_core::is_scratch_deliverable_name(path, "")
    {
        Some((path.to_owned(), rest))
    } else {
        None
    }
}

fn file_directives(brief: &str) -> FileDirectives {
    let mut result = FileDirectives::default();
    for clause in brief.split(['。', '，', ',', '；', ';', '\n']) {
        let mut remaining = clause.trim();
        while !remaining.is_empty() {
            let lower = remaining.to_ascii_lowercase();
            let mut strip = |markers: &[&str]| {
                markers
                    .iter()
                    .find(|marker| lower.starts_with(**marker))
                    .map(|marker| {
                        remaining = &remaining[marker.len()..];
                    })
                    .is_some()
            };
            let group = if strip(&[
                "只读",
                "仅读",
                "禁止再写入",
                "禁止再写",
                "禁止写入",
                "禁止写",
                "禁止修改",
                "不得写入",
                "不得写",
                "不要写入",
                "不要写",
                "不再写入",
                "不再写",
                "不再修改",
                "不得修改",
                "不要修改",
                "read only ",
                "read-only ",
                "do not write ",
                "do not modify ",
            ]) {
                &mut result.inputs
            } else if strip(&[
                "另存为",
                "另存到",
                "只写入",
                "只写",
                "只允许写入",
                "只允许写",
                "改为写入",
                "改为写",
                "save as ",
                "only write ",
            ]) {
                &mut result.writes
            } else if strip(&[
                "另存并只交付",
                "另存并仅交付",
                "只交付",
                "仅交付",
                "只交",
                "仅交",
                "改为交付",
                "改交",
                "改为",
                "改成",
                "deliver only ",
                "only deliver ",
                "replace with ",
            ]) {
                &mut result.deliveries
            } else if strip(&[
                "追加交付",
                "追加",
                "额外交付",
                "增加交付",
                "同时交付",
                "also deliver ",
                "append ",
            ]) {
                result.append = true;
                &mut result.deliveries
            } else if strip(&["另存"]) {
                &mut result.writes
            } else {
                break;
            };
            let Some((path, rest)) = path_argument(remaining) else {
                break;
            };
            add_path(group, &path);
            remaining = rest.trim_start();
        }
    }
    result
}

pub(super) fn apply(
    worker: &SessionRecord,
    previous: Option<&AcceptedMessage>,
    correction: &mut CorrectionRecord,
) -> Option<WorkContract> {
    let prior = worker.revision_ledger.last().filter(|record| {
        record.target_version == worker.current_task_version()
    });
    let mut contract = worker.work_contract.clone().unwrap_or_default();
    if contract.required_items.is_empty()
        && let Some(previous) = previous
    {
        contract
            .required_items
            .clone_from(&previous.expected_deliverables);
    }
    let mut paths = prior
        .and_then(|record| record.write_paths.clone())
        .or_else(|| {
            previous
                .filter(|r| !r.cancelled)
                .map(|r| r.expected_write_paths.clone())
        })
        .unwrap_or_default();
    let FileDirectives {
        inputs,
        writes,
        deliveries,
        append,
    } = file_directives(&correction.brief);
    let outputs = if deliveries.is_empty() {
        &writes
    } else {
        &deliveries
    };
    let mut publication = prior
        .map(|record| &record.delivery_paths)
        .filter(|paths| !paths.is_empty())
        .unwrap_or(&paths)
        .clone();
    correction.read_only_inputs =
        prior.map_or_default(|record| record.read_only_inputs.clone());
    for input in &inputs {
        add_path(&mut correction.read_only_inputs, input);
    }
    if !outputs.is_empty() {
        let mut brief_contract = BriefContract::from_work_contract(&contract);
        // These are validated concrete paths. Leading dots in a directory
        // or hidden filename are not extension-only dispatch specifications.
        let required = outputs
            .iter()
            .filter_map(|raw| {
                let path = Path::new(raw);
                Some(flowy_agent_core::RequiredDeliverable {
                    filename: Some(path.file_name()?.to_str()?.to_owned()),
                    extension: path.extension()?.to_str()?.to_ascii_lowercase(),
                })
            })
            .collect::<Vec<_>>();
        if append {
            brief_contract.merge_required(&required);
        } else {
            paths.clear();
            publication.clear();
            brief_contract.replace_required(&required);
        }
        for output in outputs {
            add_path(&mut publication, output);
        }
        for output in if writes.is_empty() { outputs } else { &writes } {
            add_path(&mut paths, output);
        }
        let capability = contract.goal_capability.take();
        contract = brief_contract.to_work_contract();
        contract.goal_capability = capability;
    }
    if !paths.is_empty()
        || !correction.read_only_inputs.is_empty()
        || prior.is_some_and(|entry| entry.write_paths.is_some())
        || previous
            .is_some_and(|r| r.cancelled && !r.expected_write_paths.is_empty())
    {
        paths.retain(|path| {
            !correction
                .read_only_inputs
                .iter()
                .any(|input| same_target(path, input))
        });
        if publication != paths {
            correction.delivery_paths = publication;
        }
        correction.write_paths = Some(paths);
    }
    (worker.work_contract.is_some() || !contract.required_items.is_empty())
        .then_some(contract)
}

#[derive(Clone)]
pub(in crate::handle) struct WriteScope {
    cwd: PathBuf,
    targets: BTreeSet<String>,
    delivery: BTreeSet<String>,
}

impl WriteScope {
    pub(in crate::handle) fn for_turn(
        worker: &SessionRecord,
        cwd: &Path,
        submission: Option<u128>,
    ) -> Option<Self> {
        Self::for_receipt(
            worker,
            cwd,
            submission,
            Some(worker.current_task_version()),
            &[],
        )
    }

    pub(in crate::handle) fn for_receipt(
        worker: &SessionRecord,
        cwd: &Path,
        submission: Option<u128>,
        task_version: Option<u32>,
        declared: &[String],
    ) -> Option<Self> {
        let correction = worker.revision_ledger.last()?;
        let same_revision = task_version == Some(correction.target_version);
        let paths = if same_revision {
            correction.write_paths.as_deref()?
        } else if correction.read_only_inputs.is_empty() {
            // A separate dispatch owns its own grants. Its normal workspace
            // and tool policies apply without the previous positive scope.
            return None;
        } else {
            declared
        };
        let delivery = if !same_revision || correction.delivery_paths.is_empty()
        {
            paths
        } else {
            &correction.delivery_paths
        };
        let keys = |raw: &[String]| {
            let mut keys = BTreeSet::new();
            for path in raw {
                if worker
                    .scoped_target_lock
                    .as_ref()
                    .is_some_and(|lock| !same_target(&lock.rel_path, path))
                {
                    continue;
                }
                if let Some(key) = normalize_target_file_key(path) {
                    if worker.origin == SessionOrigin::Home
                        && let Some(submission) = submission
                    {
                        keys.insert(format!(
                            "outputs/submission-{submission:032x}/{key}"
                        ));
                    }
                    keys.insert(key);
                }
            }
            keys
        };
        let mut targets = keys(paths);
        let mut delivery = keys(delivery);
        for key in keys(&correction.read_only_inputs) {
            targets.remove(&key);
            if !same_revision {
                delivery.remove(&key);
            }
        }
        Some(Self {
            cwd: cwd.to_owned(),
            targets,
            delivery,
        })
    }

    pub(in crate::handle) fn check(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<String> {
        // An immutable revision restriction cannot go through scope expansion
        // or an old one-shot grant. Existing per-turn approvals still apply.
        let targets = if name == "publish_file" {
            &self.delivery
        } else {
            &self.targets
        };
        let name =
            if matches!(name, crate::handle::guards::TRASH | "publish_file") {
                "write_file"
            } else {
                name
            };
        crate::handle::guards::check_target_files_write_scope(
            &self.cwd, targets, name, args,
        )
    }

    pub(in crate::handle) fn tool_guard(self) -> crate::handle::ToolGuard {
        Arc::new(move |call| self.check(&call.name, &call.arguments))
    }

    pub(in crate::handle) fn restrict(
        &self,
        inner: GuardedWriteHook,
    ) -> GuardedWriteHook {
        let scope = self.clone();
        Arc::new(move |path| {
            if path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            {
                return Err("WRITE_SCOPE_RESTRICTED: parent traversal".into());
            }
            if let Some(reason) =
                scope.check("write_file", &serde_json::json!({"path":path}))
            {
                return Err(reason);
            }
            inner(path)
        })
    }
}
