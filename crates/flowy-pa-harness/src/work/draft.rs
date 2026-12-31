//! One Pi work session owns the current contents of its working files.
//! Published copies are immutable assets, never targets for later writes.
use super::{
    EditError, Inner, Outcome, Task, Value, assets, current_work,
    draft_for_edit, replace_within_typed,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct TurnDrafts {
    owner: Option<(String, u64)>,
    pub(super) project: crate::projects::Access,
    files: BTreeMap<String, WorkingFile>,
    rejected_bases: BTreeMap<String, [u8; 32]>,
    attempts: std::collections::HashSet<String>,
    // None is a started copy with no verified receipt. A successful
    // binding allows reads of that same immutable copy, never a re-copy.
    displays: BTreeMap<String, Option<String>>,
    revision_mode: bool,
}

struct WorkingFile {
    digest: [u8; 32],
    state: State,
}

#[derive(PartialEq)]
enum State {
    Written,
    Inspected,
    NeedsInspection,
}

fn check(host: &Inner, t: &Task) -> Outcome<()> {
    if host.cancel.is_cancelled() || t.archived || t.chat_reply.is_some() {
        return Err("work session is no longer available".into());
    }
    if t.is_scheduled_revision()
        && !crate::schedules::is_run_authorized(host, t)
    {
        return Err("schedule authorization unavailable".into());
    }
    let live = current_work(&*host.store()?, &t.id, t.revision)?;
    if live.archived
        || live.chat_reply.is_some()
        || live.revision_base != t.revision_base
        || live.staged != t.staged
        || (t.is_scheduled_revision() && !live.same_scheduled_binding(t))
    {
        return Err("work session changed".into());
    }
    Ok(())
}

impl TurnDrafts {
    // A tool use, not a text fragment, identifies an attempted mutation.
    // Do not retry an uncertain effect. A later intentional change with a
    // new id may reapply an edit, for example after an undo.
    pub fn begin(&mut self, id: &str) -> Outcome<()> {
        if id.trim().is_empty() || !self.attempts.insert(id.to_owned()) {
            return Err("missing or repeated working file operation".into());
        }
        Ok(())
    }

    pub(super) fn begin_display(
        &mut self,
        id: &str,
        t: &Task,
        source: &str,
    ) -> Outcome<()> {
        if id.trim().is_empty() || !self.owns(t) {
            return Err("invalid display call".into());
        }
        if let Some(bound) = self.displays.get(id) {
            if bound.as_ref().is_some_and(|asset| {
                t.staged.iter().any(|a| {
                    &a.id == asset
                        && a.name == source
                        && a.revision == t.revision
                        && a.task == t.id
                })
            }) {
                return Ok(());
            }
            return Err(
                "display call no longer identifies the same copy".into()
            );
        }
        self.displays.insert(id.to_owned(), None);
        Ok(())
    }

    pub(super) fn confirm_display(
        &mut self,
        id: &str,
        receipt: &str,
    ) -> Outcome<()> {
        let data: Value = serde_json::from_str(receipt)
            .map_err(|_| "invalid copy receipt")?;
        if data["status"] == "ok" {
            let asset = data["data"]["asset"]
                .as_str()
                .ok_or("missing asset receipt")?;
            self.displays.insert(id.to_owned(), Some(asset.to_owned()));
        }
        Ok(())
    }

    pub(super) fn has_copy(&self, args: &Value) -> bool {
        match args["name"].as_str() {
            Some(name) => self.files.contains_key(name),
            None => self.files.len() == 1,
        }
    }

    pub fn for_revision() -> Self {
        Self {
            revision_mode: true,
            ..Self::default()
        }
    }

    fn owns(&self, t: &Task) -> bool {
        self.owner
            .as_ref()
            .is_none_or(|(id, rev)| id == &t.id && *rev == t.revision)
    }

    pub(super) fn names(
        &self,
        t: &Task,
    ) -> Outcome<impl Iterator<Item = &str>> {
        if !self.owns(t) {
            return Err("different task or revision".into());
        }
        Ok(self.files.keys().map(String::as_str))
    }

    pub fn remember(&mut self, t: &Task, name: &str, text: &str) {
        self.owner.get_or_insert_with(|| (t.id.clone(), t.revision));
        let digest = Sha256::digest(text.as_bytes()).into();
        if self
            .rejected_bases
            .get(name)
            .is_some_and(|old| *old != digest)
        {
            self.rejected_bases.remove(name);
        }
        self.files.insert(
            name.into(),
            WorkingFile {
                digest,
                state: State::Written,
            },
        );
    }

    pub fn read(&self, host: &Inner, t: &Task, name: &str) -> Outcome<String> {
        let file = self
            .files
            .get(name)
            .filter(|_| self.owns(t))
            .ok_or("no such working file in this turn")?;
        let text = assets::read(&host.root, &t.id, t.revision, name)?;
        if file.digest != <[u8; 32]>::from(Sha256::digest(text.as_bytes())) {
            return Err("working file changed outside this turn".into());
        }
        Ok(text)
    }

    pub fn inspect(
        &mut self,
        host: &Inner,
        t: &Task,
        name: &str,
    ) -> Outcome<String> {
        let text = self.read(host, t, name)?;
        self.files
            .get_mut(name)
            .ok_or("missing working file")?
            .state = State::Inspected;
        Ok(text)
    }

    pub fn write(
        &mut self,
        host: &Inner,
        t: &Task,
        name: &str,
        text: &str,
    ) -> Outcome<bool> {
        if !assets::valid_text(text) {
            return Err(
                "expected a nonempty text document up to 100 MiB".into()
            );
        }
        check(host, t)?;
        if let Some(file) = self.files.get(name) {
            self.read(host, t, name)?;
            if file.state != State::Inspected {
                self.files
                    .get_mut(name)
                    .ok_or("missing working file")?
                    .state = State::NeedsInspection;
                Self::invalidate(host, t, name)?;
                return Ok(false);
            }
        }
        self.store(host, t, name, text)?;
        Ok(true)
    }

    fn store(
        &mut self,
        host: &Inner,
        t: &Task,
        name: &str,
        text: &str,
    ) -> Outcome<()> {
        if !self.owns(t) {
            return Err("different task or revision".into());
        }
        check(host, t)?;
        if let Some(file) = self.files.get(name) {
            assets::replace_working(
                &host.root,
                &t.id,
                t.revision,
                name,
                &file.digest,
                text,
            )?;
        } else {
            assets::write(&host.root, &t.id, t.revision, name, text)?;
        }
        self.remember(t, name, text);
        Self::invalidate(host, t, name)
    }

    pub(super) fn source(
        &self,
        host: &Inner,
        t: &Task,
        name: &str,
    ) -> Outcome<String> {
        if self.rejected_bases.contains_key(name) {
            return Err("a rejected edit has not been corrected".into());
        }
        if self
            .files
            .get(name)
            .is_some_and(|f| f.state == State::NeedsInspection)
        {
            return Err(
                "inspect the working file after a rejected change".into()
            );
        }
        self.read(host, t, name)
    }

    fn invalidate(host: &Inner, t: &Task, name: &str) -> Outcome<()> {
        let db = host.store()?;
        let mut live = current_work(&db, &t.id, t.revision)?;
        if live.staged.iter().any(|a| a.name == name) {
            live.staged.retain(|a| a.name != name);
            db.save(&live)?;
        }
        Ok(())
    }

    pub fn edit(
        &mut self,
        host: &Inner,
        t: &Task,
        args: &Value,
    ) -> Result<(String, bool), EditError> {
        check(host, t)?;
        let requested = match args.get("name") {
            None => None,
            Some(Value::String(name)) if !name.trim().is_empty() => {
                Some(name.as_str())
            }
            _ => return Err("invalid working file name".into()),
        };
        let current = match requested {
            Some(name) => self.files.get_key_value(name),
            None if self.files.len() <= 1 => self.files.first_key_value(),
            None => return Err("specify the exact working file name".into()),
        };
        let (name, base, working) = if let Some((name, _)) = current {
            (name.clone(), self.read(host, t, name)?, true)
        } else {
            if !self.revision_mode {
                return Err("no working document to edit".into());
            }
            let delivered = host.store()?.delivered(t)?;
            let base = draft_for_edit(t, delivered.as_ref())?
                .or(delivered.as_ref())
                .filter(|a| {
                    a.task == t.id
                        && (1..t.revision).contains(&a.revision)
                        && requested.is_none_or(|n| n == a.name)
                })
                .ok_or("no earlier document for this task")?;
            if assets::exists(&host.root, &t.id, t.revision, &base.name)? {
                return Err("unexpected file in working directory".into());
            }
            (base.name.clone(), host.document(base)?, false)
        };
        let mut batch = args.clone();
        if let Some(map) = batch.as_object_mut() {
            map.remove("name");
        }
        let digest = self.files.get(&name).map_or_else(
            || Sha256::digest(base.as_bytes()).into(),
            |file| file.digest,
        );
        let changed = replace_within_typed(base, &batch, assets::MAX_BYTES);
        check(host, t)?;
        if let Err(EditError::Recoverable(mismatch)) = &changed {
            if let Some(file) = self.files.get_mut(&name) {
                file.state = State::NeedsInspection;
            }
            let redundant =
                matches!(mismatch, super::EditMismatch::NoChange { .. })
                    && batch["edits"].as_array().is_some_and(|edits| {
                        edits.iter().all(|e| e["old_string"] == e["new_string"])
                    });
            if !redundant {
                self.rejected_bases.insert(name.clone(), digest);
            }
            Self::invalidate(host, t, &name)?;
        }
        let text = changed?;
        if !assets::valid_text(&text) {
            return Err("invalid corrected document".into());
        }
        self.store(host, t, &name, &text)?;
        Ok((name, working))
    }
}
