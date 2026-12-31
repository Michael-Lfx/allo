use super::{
    EditError, Inner, Outcome, Task, Value, assets, replace_within_typed,
};
use flowy_platform::fs;
use sha2::{Digest, Sha256};
use std::ffi::OsStr;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DuplicateWrite {
    #[default]
    None,
    PendingInspectOrEdit,
    Resolved,
}

/// One Work invocation owns this state. The immutable file on disk remains
/// the source of truth until the corrected snapshot is sealed for review.
#[derive(Default)]
pub(super) struct TurnDrafts {
    file: Option<Written>,
    revision_mode: bool,
    writes: std::collections::HashMap<(String, u64, String), [u8; 32]>,
    duplicate_write: DuplicateWrite,
}

struct Written {
    task: String,
    revision: u64,
    name: String,
    correction: Option<String>,
    edits: std::collections::HashSet<[u8; 32]>,
}

fn check_current_unsealed(
    host: &Inner,
    task_id: &str,
    revision: u64,
    message: &'static str,
) -> Result<(), EditError> {
    let db = host.store()?;
    let current = super::current_work(&db, task_id, revision)?;
    if current.archived
        || current.chat_reply.is_some()
        || !current.staged.is_empty()
        || current.revision_base.is_some()
        || db.delivered(&current)?.is_some()
    {
        return Err(message.into());
    }
    if current.is_scheduled_revision() {
        let checked = current;
        drop(db);
        if !crate::schedules::is_run_authorized(host, &checked) {
            return Err("schedule authorization unavailable".into());
        }
        let db = host.store()?;
        let latest = super::current_work(&db, task_id, revision)?;
        if latest.archived
            || latest.chat_reply.is_some()
            || !latest.staged.is_empty()
            || latest.revision_base.is_some()
            || db.delivered(&latest)?.is_some()
            || !latest.same_scheduled_binding(&checked)
        {
            return Err("schedule authorization unavailable".into());
        }
    }
    Ok(())
}

fn verify_unique_work_entry(host: &Inner, t: &Task, name: &str) -> Outcome<()> {
    let dir = host
        .root
        .join("work")
        .join(&t.id)
        .join(t.revision.to_string());
    let mut entries =
        fs::read_dir(&dir).map_err(|_| "cannot inspect working directory")?;
    let first = entries
        .next()
        .ok_or("missing working draft")?
        .map_err(|_| "cannot inspect working directory")?;
    if first.file_name().as_os_str() != OsStr::new(name) {
        return Err("working draft is ambiguous".into());
    }
    if entries.next().is_some() {
        return Err("working draft is no longer unique".into());
    }
    Ok(())
}

impl TurnDrafts {
    pub fn for_revision() -> Self {
        Self {
            revision_mode: true,
            ..Self::default()
        }
    }

    pub fn is_initial(&self) -> bool {
        !self.revision_mode
    }

    fn unique(&self) -> bool {
        self.writes.len() == 1
    }

    pub fn corrected(&self) -> bool {
        self.file.as_ref().is_some_and(|f| f.correction.is_some())
    }

    pub fn is_tracked_name(&self, name: &str) -> bool {
        self.file.as_ref().is_some_and(|f| f.name == name)
    }

    pub fn remember(&mut self, t: &Task, name: &str, text: &str) -> bool {
        self.writes.insert(
            (t.id.clone(), t.revision, name.into()),
            Sha256::digest(text.as_bytes()).into(),
        );
        if !self.is_initial()
            || !self.unique()
            || text.len() > assets::EDIT_BYTES
        {
            return false;
        }
        self.file = Some(Written {
            task: t.id.clone(),
            revision: t.revision,
            name: name.into(),
            correction: None,
            edits: Default::default(),
        });
        true
    }

    fn read(&self, host: &Inner, t: &Task, name: &str) -> Outcome<String> {
        let raw = assets::read(&host.root, &t.id, t.revision, name)?;
        let expected = self
            .writes
            .get(&(t.id.clone(), t.revision, name.into()))
            .ok_or("file was not written in this turn")?;
        if *expected != <[u8; 32]>::from(Sha256::digest(raw.as_bytes())) {
            return Err("draft changed since creation".into());
        }
        let Some(file) = self.file.as_ref().filter(|f| f.name == name) else {
            if self.corrected() {
                return Err("use the exact path of the corrected draft".into());
            }
            return Ok(raw);
        };
        Ok(file.correction.clone().unwrap_or(raw))
    }

    pub fn inspect(
        &mut self,
        host: &Inner,
        t: &Task,
        name: &str,
    ) -> Outcome<String> {
        let text = self.read(host, t, name)?;
        if self.duplicate_write == DuplicateWrite::PendingInspectOrEdit
            && self.is_tracked_name(name)
        {
            self.duplicate_write = DuplicateWrite::Resolved;
        }
        Ok(text)
    }

    pub fn stage_read(
        &self,
        host: &Inner,
        t: &Task,
        name: &str,
    ) -> Outcome<String> {
        if self.duplicate_write == DuplicateWrite::PendingInspectOrEdit
            && self.is_tracked_name(name)
        {
            return Err(
                "read or edit the original draft after a rejected duplicate write before staging"
                    .into(),
            );
        }
        self.read(host, t, name)
    }

    pub fn reject_duplicate_write(
        &mut self,
        host: &Inner,
        t: &Task,
        name: &str,
        content: &str,
    ) -> Result<(), EditError> {
        let matches = self.file.as_ref().is_some_and(|f| {
            f.task == t.id
                && f.revision == t.revision
                && f.name == name
                && f.correction.is_none()
                && f.edits.is_empty()
        });
        if !self.unique()
            || self.duplicate_write != DuplicateWrite::None
            || !matches
        {
            return Err("draft already exists in this revision".into());
        }
        if !assets::valid_text(content) || content.len() > assets::EDIT_BYTES {
            return Err(
                "expected a nonempty text document within the editable limit"
                    .into(),
            );
        }
        check_current_unsealed(
            host,
            &t.id,
            t.revision,
            "draft already exists in this revision",
        )?;
        let raw = self.read(host, t, name)?;
        if raw.len() > assets::EDIT_BYTES {
            return Err("draft exceeds editable limit".into());
        }
        verify_unique_work_entry(host, t, name)?;
        check_current_unsealed(
            host,
            &t.id,
            t.revision,
            "draft already exists in this revision",
        )?;
        self.duplicate_write = DuplicateWrite::PendingInspectOrEdit;
        Ok(())
    }

    pub fn correct(
        &mut self,
        host: &Inner,
        t: &Task,
        args: &Value,
    ) -> Result<String, EditError> {
        let file = self
            .file
            .as_ref()
            .filter(|_| self.unique())
            .ok_or("edit requires one draft written in this turn")?;
        // An insertion may still contain the original quote. Such a change
        // cannot be repeated safely even if its quote still matches.
        // Bind individual replacements across the whole turn, including
        // re-ordered batches. Do not retain prior drafts or rejected edits.
        let mut applied = Vec::new();
        if let Some(items) = args.get("edits").and_then(Value::as_array) {
            for item in items {
                let pair = (&item["old_string"], &item["new_string"]);
                let bytes =
                    serde_json::to_vec(&pair).map_err(|_| "invalid edit")?;
                let key: [u8; 32] = Sha256::digest(bytes).into();
                if file.edits.contains(&key) {
                    return Err("duplicate draft edit".into());
                }
                applied.push(key);
            }
        }
        check_current_unsealed(
            host,
            &t.id,
            t.revision,
            "this edit is no longer current",
        )?;
        let name = &file.name;
        let base = self.read(host, t, name)?;
        let content =
            match replace_within_typed(base, args, assets::EDIT_BYTES as u64) {
                Ok(content) => content,
                Err(EditError::Recoverable(mismatch)) => {
                    check_current_unsealed(
                        host,
                        &t.id,
                        t.revision,
                        "this edit is no longer current",
                    )?;
                    return Err(EditError::Recoverable(mismatch));
                }
                Err(err) => return Err(err),
            };
        if !assets::valid_text(&content) {
            return Err("invalid corrected document".into());
        }
        check_current_unsealed(
            host,
            &t.id,
            t.revision,
            "this edit is no longer current",
        )?;
        let file = self.file.as_mut().ok_or("missing draft")?;
        file.correction = Some(content);
        file.edits.extend(applied);
        let name = file.name.clone();
        if self.duplicate_write == DuplicateWrite::PendingInspectOrEdit {
            self.duplicate_write = DuplicateWrite::Resolved;
        }
        Ok(name)
    }
}
