//! Evidence from the task's own immutable outputs, never a path supplied by a model.
use super::{Inner, Outcome, Task, Value, json, review_file};
use crate::Asset;

pub(super) struct Review {
    base: Option<(Asset, &'static str)>,
}

impl Review {
    pub(super) fn capture(
        db: &crate::chat::Store,
        task: &Task,
    ) -> Outcome<Option<Self>> {
        if task.chat_reply.is_some() {
            return Ok(None);
        }
        let delivered = db.delivered(task)?;
        let base =
            crate::work::editing_base(task, delivered.as_ref())?.map(|asset| {
                let kind = if Some(asset) == delivered.as_ref() {
                    "last_delivery"
                } else {
                    "private_draft"
                };
                (asset.clone(), kind)
            });
        Ok(Some(Self { base }))
    }

    // Read after releasing Store. Publication reopens the selected bytes and
    // checks the revision and pending user inputs again under the store lock.
    pub(super) fn attach(
        self,
        host: &Inner,
        task: &Task,
        facts: &mut Value,
    ) -> Outcome<()> {
        let base = self
            .base
            .as_ref()
            .map(|(a, kind)| json!({"kind":kind,"revision":a.revision}));
        let editing_base = self
            .base
            .map(|(asset, kind)| {
                let mut data = evidence(host, &asset)?;
                data["kind"] = json!(kind);
                Ok::<_, String>(data)
            })
            .transpose()?;
        let output = match review_file(task) {
            Ok(Some(file)) => Some(evidence(host, file)?),
            _ => None,
        };
        let review = if task.private_first_pass {
            "private_draft"
        } else if task.feedback.is_empty() {
            "initial"
        } else {
            "revision"
        };
        facts["document"] = json!({
            "review": review,
            "revision": task.revision,
            "selected": output.is_some(),
            "editing_base": base,
        });
        let last_return = task
            .feedback
            .last()
            .map(|text| json!({"from":"reviewer", "to":"author", "text":text}));
        facts["evidence"] = json!({
            "output": output, "editing_base": editing_base, "last_return": last_return
        });
        Ok(())
    }
}

fn evidence(host: &Inner, copy: &Asset) -> Outcome<Value> {
    let mut data = json!({"name":copy.name, "revision":copy.revision, "sha256":copy.sha256});
    match host.document_reference(copy)? {
        Some(text) => data["content"] = json!(text),
        None => data["unavailable"] = json!("over the 64 KiB reading limit"),
    }
    Ok(data)
}
