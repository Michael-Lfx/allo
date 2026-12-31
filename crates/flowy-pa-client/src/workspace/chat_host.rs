//! Native host bindings. The v1 desktop transport grants no card, topic,
//! connector or routine permissions by itself.
use super::*;
use crate::ipc::{ChatHost, PaIpc};
use flowy_pa_harness::{ChatSurface, Proposal, TopicHost};
impl PaIpc {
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
