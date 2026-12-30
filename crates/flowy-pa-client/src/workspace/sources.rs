//! One explicit public address or topic, scoped to its accepted input and login.
use super::*;
use crate::web_tools::{WebAccess, WebTools, explicit_url, topic};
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
                        matches!(task.status.as_str(), "running" | "queued")
                            && task
                                .requests
                                .last()
                                .is_some_and(|r| r.parent == *id)
                    })
            });
        }
    }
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
                let source =
                    gate.workspace.sources.0.lock().ok()?.get(id)?.clone();
                // The grant follows a user request only to the revision which
                // received it. Main and Work share the very same read outcome.
                if let Some((task, revision)) = target {
                    let receipt =
                        current.upgrade()?.harness.input_get(id).ok()?;
                    if !receipt.links.iter().any(|link| {
                        link.task_id == task
                            && link.revision == revision.to_string()
                    }) {
                        return None;
                    }
                }
                source(id, None)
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
        let public = match input.kind {
            InputKind::Message if input.wait_id.is_none() => {
                explicit_url(&input.text).map(String::from).or_else(|| {
                    if self.web_search.is_none() || !input.upload_ids.is_empty()
                    {
                        return None;
                    }
                    topic(&input.text).map(str::to_owned)
                })
            }
            _ => None,
        };
        let Some(request) = public else {
            return self.files.submit(&running.harness, input, true);
        };
        let session = Arc::downgrade(gate);
        let current = Arc::downgrade(running);
        let generation = epoch.to_owned();
        let search = self.web_search.is_some();
        let tools = WebTools::new(
            self.web_http.clone(),
            Arc::new(move || {
                let gate = session.upgrade()?;
                gate.authorized(&generation).ok()?;
                current.upgrade()?.gateway.has_route().then_some(WebAccess {
                    fetch: true,
                    search,
                })
            }),
            self.web_search.clone(),
        );
        let key = input.input_id.clone();
        let bound = tools.bind(key.clone(), None, request);
        // Admission and publication are indivisible to the resolver. This
        // lock covers local work only and is never held during a web read.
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
