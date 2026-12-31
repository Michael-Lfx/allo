//! Native host bindings. The v1 desktop transport grants no card, topic,
//! connector or routine permissions by itself.
use super::*;
use crate::ipc::{ChatHost, PaIpc};
use flowy_pa_harness::{ChatSurface, Proposal, TopicHost};
impl PaIpc {
    // Native callers use this API directly. No command or additional field
    // is accepted by the v1 transport.
    fn host_actor(&self, epoch: &str) -> Result<Arc<Running>, InputError> {
        self.gate
            .authorized(epoch)
            .map_err(|_| InputError::Unavailable)?;
        self.gate
            .running(epoch)
            .ok()
            .flatten()
            .filter(|r| {
                !r.gateway.is_revoked()
                    && self.gate.workspace.chat_host.get().is_some()
            })
            .ok_or(InputError::Unavailable)
    }
    fn host_read<T>(
        &self,
        epoch: &str,
        read: impl FnOnce(&Harness) -> Result<T, String>,
    ) -> Result<T, InputError> {
        let actor = self.host_actor(epoch)?;
        let result =
            read(&actor.harness).map_err(|_| InputError::Unavailable)?;
        if !Arc::ptr_eq(&actor, &self.host_actor(epoch)?) {
            return Err(InputError::Unavailable);
        }
        Ok(result)
    }
    pub fn host_topics(
        &self,
        epoch: &str,
    ) -> Result<Vec<flowy_pa_harness::Topic>, InputError> {
        self.host_read(epoch, Harness::chats)
    }
    pub fn host_topic_snapshot(
        &self,
        epoch: &str,
        topic: &str,
    ) -> Result<Snapshot, InputError> {
        self.host_read(epoch, |h| h.topic_snapshot(topic))
    }
    pub fn host_archive_topic(
        &self,
        epoch: &str,
        topic: &str,
        version: u64,
        archive: bool,
    ) -> Result<(), InputError> {
        let actor = self.host_actor(epoch)?;
        actor
            .harness
            .archive_topic(topic, version, archive)
            .map_err(|_| InputError::Unconfirmed)?;
        if !self
            .host_actor(epoch)
            .is_ok_and(|now| Arc::ptr_eq(&now, &actor))
        {
            return Err(InputError::Unconfirmed);
        }
        Ok(())
    }
    /// Trusted native display data. Action arguments and tool identities
    /// are private even when a display is restored from local history.
    pub fn host_decoration(
        &self,
        epoch: &str,
        topic: &str,
        message: &str,
    ) -> Result<Option<Value>, InputError> {
        self.host_read(epoch, |h| {
            let view = if topic == "main" {
                h.snapshot()?
            } else {
                h.topic_snapshot(topic)?
            };
            if !view.messages.iter().any(|m| m.id == message) {
                return Err("unknown message".into());
            }
            let Some(mut v) = h.message_presentation(message)? else {
                return Ok(None);
            };
            if v["type"] == "routine" {
                return Ok(Some(
                    json!({"type":"routine","text":v["draft"]["sentence"]}),
                ));
            }
            if let Some(o) = v.as_object_mut() {
                o.remove("toolUseId");
            }
            Ok(Some(v))
        })
    }
    /// Blocking, like Workspace::submit. Replays are local and scoped by
    /// topic, new submissions require a fresh authorized route.
    pub fn host_topic_submit(
        &self,
        epoch: &str,
        topic: &str,
        input: Input,
    ) -> Result<flowy_pa_harness::Receipt, InputError> {
        if topic == "main"
            || input.task_id.is_some()
            || !input.upload_ids.is_empty()
            || input.kind != InputKind::Message
        {
            return Err(InputError::InvalidInput);
        }
        let actor = self.host_actor(epoch)?;
        let view = self.host_topic_snapshot(epoch, topic)?;
        if let Some(prior) = view.replay(&input)? {
            return Ok(prior);
        }
        if !self
            .host_topics(epoch)?
            .iter()
            .any(|t| t.chat_id == topic && !t.archived)
        {
            return Err(InputError::NotFound);
        }
        if !self.gate.workspace.dispatch_allowed(&self.gate, &actor)
            || !Arc::ptr_eq(&actor, &self.host_actor(epoch)?)
        {
            return Err(InputError::Unavailable);
        }
        let receipt = actor.harness.topic_submit(topic, input)?;
        if !self
            .host_actor(epoch)
            .is_ok_and(|now| Arc::ptr_eq(&now, &actor))
        {
            return Err(InputError::Unconfirmed);
        }
        Ok(receipt)
    }
    /// Install before opening the workspace. All callbacks receive the epoch
    /// they must verify before any display or action takes effect.
    pub fn on_chat_host(&self, host: ChatHost) -> bool {
        self.gate.workspace.chat_host.set(Arc::new(host)).is_ok()
    }
}
impl Workspace {
    pub(crate) fn wire_chat_host(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        let Some(host) = self.chat_host.get() else {
            return Ok(());
        };
        let session = Arc::downgrade(gate);
        let actor = Arc::downgrade(running);
        let current = Arc::new(move || {
            let gate = session.upgrade()?;
            let running = actor.upgrade()?;
            let epoch = gate.visible_epoch()?;
            gate.authorized(&epoch).ok()?;
            if running.gateway.is_revoked()
                || !Arc::ptr_eq(&gate.running(&epoch).ok()??, &running)
            {
                return None;
            }
            Some(epoch)
        });
        let active = current.clone();
        let mut port = ChatSurface {
            active: Arc::new(move || active().is_some()),
            reactions: host.reactions,
            connectors: None,
            present: None,
        };
        if let Some(list) = host.connectors.clone() {
            let current = current.clone();
            port.connectors = Some(Arc::new(move || {
                let epoch = current().ok_or("inactive account")?;
                let visible = list(&epoch)?;
                if current() != Some(epoch) {
                    return Err("inactive account".into());
                }
                Ok(visible)
            }));
        }
        if let Some(show) = host.present.clone() {
            let current = current.clone();
            port.present = Some(Arc::new(move |item| {
                let epoch = current().ok_or("inactive account")?;
                let result = show(&epoch, item)?;
                if current() != Some(epoch) {
                    return Err("inactive account".into());
                }
                Ok(result)
            }));
        }
        running
            .harness
            .register_chat_surface(port)
            .map_err(|_| Failure::Unavailable)?;
        if let Some(available) = host.topic_folder.clone() {
            let active = current.clone();
            let current = current.clone();
            running
                .harness
                .register_topic_host(TopicHost {
                    active: Arc::new(move || active().is_some()),
                    available: Arc::new(move |target| {
                        current().is_some_and(|epoch| {
                            available(&epoch, target)
                                && current() == Some(epoch)
                        })
                    }),
                })
                .map_err(|_| Failure::Unavailable)?;
        }
        if let Some(check) = host.proposal.clone() {
            running
                .harness
                .register_proposals(Arc::new(move |task, rev, draft| {
                    let Some(epoch) = current() else {
                        return Proposal::Refuse;
                    };
                    let decision = check(&epoch, task, rev, draft);
                    if current().as_ref() != Some(&epoch) {
                        return Proposal::Refuse;
                    }
                    match decision {
                        Proposal::Authorized(create) => {
                            let now = current.clone();
                            Proposal::Authorized(Box::new(move |id| {
                                if now().as_ref() != Some(&epoch) {
                                    return Err("expired login".into());
                                }
                                let result = create(id)?;
                                if now().as_ref() != Some(&epoch) {
                                    return Err("unconfirmed operation".into());
                                }
                                Ok(result)
                            }))
                        }
                        other => other,
                    }
                }))
                .map_err(|_| Failure::Unavailable)?;
        }
        Ok(())
    }
}
