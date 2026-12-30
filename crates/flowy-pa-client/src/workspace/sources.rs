//! Parameterized public web tools scoped to each accepted input and login generation.
use super::*;
use crate::web_tools::{
    WebAccess, WebTools, explicit_urls, is_only_url_like, web_opted_out,
};
use flowy_pa_harness::{Receipt, WebResolver};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Sources(Mutex<HashMap<String, WebResolver>>);

impl Sources {
    pub(super) fn retain_active(&self, view: &Snapshot) {
        if let Ok(mut entries) = self.0.lock() {
            entries.retain(|id, _| {
                let Some(message) = view.messages.iter().find(|m| m.id == *id)
                else {
                    // This snapshot may predate admission.
                    return true;
                };
                (message.task_id.is_none()
                    && matches!(message.status.as_str(), "queued" | "running"))
                    || view.tasks.iter().any(|task| {
                        matches!(
                            task.status.as_str(),
                            "running" | "queued" | "pending_report"
                        ) && task
                            .requests
                            .last()
                            .is_some_and(|r| r.parent == *id)
                    })
            });
        }
    }

    #[cfg(test)]
    pub(super) fn retained(&self, id: &str) -> bool {
        self.0.lock().is_ok_and(|entries| entries.contains_key(id))
    }
}

pub(super) fn resolve_web(
    gate: &Arc<SessionGate>,
    running: &Arc<Running>,
    id: &str,
    target: Option<(&str, u64)>,
) -> Option<flowy_pa_harness::WebCapabilities> {
    let source = gate.workspace.sources.0.lock().ok()?.get(id)?.clone();
    // Each caller uses only its own candidate allowlist. A Work turn must
    // still be actively driven by this input's latest user request, either
    // directly or via proven internal review send-backs; Main and siblings
    // never lend discovered URLs.
    if let Some((task, revision)) = target
        && (task.is_empty()
            || !running.harness.input_work_scope(id, task, revision))
    {
        return None;
    }
    source(id, target)
}

impl Workspace {
    pub(crate) fn clear_sources(&self) {
        if let Ok(mut entries) = self.sources.0.lock() {
            entries.clear()
        }
    }

    pub(crate) fn wire_sources(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        let session = Arc::downgrade(gate);
        let current = Arc::downgrade(running);
        running
            .harness
            .register_web(Arc::new(move |id, target| {
                let gate = session.upgrade()?;
                let running = current.upgrade()?;
                resolve_web(&gate, &running, id, target)
            }))
            .map_err(|_| Failure::Unavailable)
    }

    pub(super) fn accept(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        running: &Arc<Running>,
        input: Input,
    ) -> Result<Receipt, InputError> {
        let eligible = match input.kind {
            InputKind::Message
                if input.wait_id.is_none() && !web_opted_out(&input.text) =>
            {
                let has_explicit = !explicit_urls(&input.text).is_empty();
                let allow_search = self.web_search.is_some()
                    && input.upload_ids.is_empty()
                    && !is_only_url_like(&input.text);
                (has_explicit || allow_search).then_some(allow_search)
            }
            _ => None,
        };
        let Some(allow_search) = eligible else {
            return self.files.submit(&running.harness, input, true);
        };
        let session = Arc::downgrade(gate);
        let current = Arc::downgrade(running);
        let generation = epoch.to_owned();
        let tools = WebTools::new(
            self.web_http.clone(),
            Arc::new(move || {
                let gate = session.upgrade()?;
                gate.authorized(&generation).ok()?;
                current.upgrade()?.gateway.has_route().then_some(WebAccess {
                    fetch: true,
                    search: allow_search,
                })
            }),
            allow_search.then(|| self.web_search.clone()).flatten(),
        );
        let key = input.input_id.clone();
        let bound = tools.bind_input(key.clone(), input.text.clone());
        // Admission and publication are indivisible to the resolver. This
        // lock covers local work only and is never held during a web request.
        let mut entries =
            self.sources.0.lock().map_err(|_| InputError::Unconfirmed)?;
        let fresh = running.harness.input_get(&key)?.intake != "accepted";
        let receipt = self.files.submit(&running.harness, input, true)?;
        if fresh && receipt.intake == "accepted" {
            entries.insert(key, bound);
        }
        Ok(receipt)
    }
}
