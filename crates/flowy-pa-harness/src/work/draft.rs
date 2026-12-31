use super::{
    EditError, Inner, Outcome, Task, Value, assets, replace_within_typed,
};
use sha2::{Digest, Sha256};

/// One Work invocation owns this state. The immutable file on disk remains
/// the source of truth until the corrected snapshot is sealed for review.
#[derive(Default)]
pub(super) struct FirstDraft {
    file: Option<Written>,
    ambiguous: bool,
}

struct Written {
    task: String,
    revision: u64,
    name: String,
    digest: [u8; 32],
    correction: Option<String>,
    last_edit: Option<Value>,
}

impl FirstDraft {
    pub fn corrected(&self) -> bool {
        self.file.as_ref().is_some_and(|f| f.correction.is_some())
    }

    pub fn remember(&mut self, t: &Task, name: &str, text: &str) -> bool {
        if self.file.is_some() || text.len() > assets::EDIT_BYTES {
            self.ambiguous = true;
        }
        if self.ambiguous {
            return false;
        }
        self.file = Some(Written {
            task: t.id.clone(),
            revision: t.revision,
            name: name.into(),
            digest: Sha256::digest(text.as_bytes()).into(),
            correction: None,
            last_edit: None,
        });
        true
    }

    pub fn read(&self, host: &Inner, t: &Task, name: &str) -> Outcome<String> {
        let raw = assets::read(&host.root, &t.id, t.revision, name)?;
        let Some(file) = self.file.as_ref().filter(|f| f.name == name) else {
            if self.corrected() {
                return Err("use the exact path of the corrected draft".into());
            }
            return Ok(raw);
        };
        if file.task != t.id
            || file.revision != t.revision
            || file.digest != <[u8; 32]>::from(Sha256::digest(raw.as_bytes()))
        {
            return Err("draft changed since creation".into());
        }
        Ok(file.correction.clone().unwrap_or(raw))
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
            .filter(|_| !self.ambiguous)
            .ok_or("edit requires one draft written in this turn")?;
        // An insertion may still contain the original quote. Such a change
        // cannot be repeated safely even if its quote still matches.
        let mut edit = args.clone();
        if let Some(items) = edit.get_mut("edits").and_then(Value::as_array_mut)
        {
            // Two accepted changes cannot share an old_string: they would overlap.
            items.sort_unstable_by(|a, b| {
                a["old_string"].as_str().cmp(&b["old_string"].as_str())
            });
            for item in items {
                if item["replace_all"] == false
                    && let Some(fields) = item.as_object_mut()
                {
                    fields.remove("replace_all");
                }
            }
        }
        if file.last_edit.as_ref() == Some(&edit) {
            return Err("duplicate draft edit".into());
        }
        let check_current = || -> Result<(), EditError> {
            let db = host.store()?;
            let current = super::current_work(&db, &t.id, t.revision)?;
            if !current.staged.is_empty()
                || current.revision_base.is_some()
                || db.delivered(&current)?.is_some()
            {
                return Err("this edit is no longer current".into());
            }
            Ok(())
        };
        check_current()?;
        let name = &file.name;
        let base = self.read(host, t, name)?;
        let content =
            match replace_within_typed(base, args, assets::EDIT_BYTES as u64) {
                Ok(content) => content,
                Err(EditError::Recoverable(mismatch)) => {
                    check_current()?;
                    return Err(EditError::Recoverable(mismatch));
                }
                Err(err) => return Err(err),
            };
        if !assets::valid_text(&content) {
            return Err("invalid corrected document".into());
        }
        check_current()?;
        let file = self.file.as_mut().ok_or("missing draft")?;
        file.correction = Some(content);
        file.last_edit = Some(edit);
        Ok(file.name.clone())
    }
}
