use super::{Arc, Inner, Task, Weak, live, pi, tools};
use crate::chat::turn::Landing;
use std::sync::Mutex;

// Only the immutable input prefix and the accepted revision are needed to
// decide whether another input can join this invocation of the Pi loop.
pub(super) struct WorkTurn {
    pub id: String,
    accepted: Mutex<Prefix>,
    pub skills: crate::skills::SkillReads,
}

struct Prefix {
    revision: u64,
    chat_only: bool,
    keys: Vec<(String, Option<u64>)>,
}

impl Prefix {
    fn new(task: &Task) -> Self {
        Self {
            revision: task.revision,
            chat_only: task.chat_reply.is_some(),
            keys: task
                .requests
                .iter()
                .map(|r| (r.parent.clone(), r.revision))
                .collect(),
        }
    }
    fn accepts(&self, next: &Task) -> bool {
        next.received == self.revision
            && self.chat_only == next.chat_reply.is_some()
            && next.revision.checked_sub(1) == Some(self.revision)
            && next.requests.len() == self.keys.len() + 1
            && next.requests.iter().zip(&self.keys).all(
                |(request, (key, rev))| {
                    request.revision == *rev && request.parent == *key
                },
            )
            && next.requests.last().is_some_and(|r| {
                r.revision == Some(next.revision)
                    && r.upload_ids.is_empty()
                    && !r.brief.trim().is_empty()
            })
    }
}

impl WorkTurn {
    pub fn new(task: &Task) -> Arc<Self> {
        Arc::new(Self {
            id: crate::id(),
            accepted: Mutex::new(Prefix::new(task)),
            skills: crate::skills::SkillReads::new(crate::SkillRole::Work),
        })
    }
    pub fn revision(&self) -> u64 {
        self.accepted.lock().unwrap().revision
    }

    pub fn prepare(
        self: &Arc<Self>,
        inner: &Weak<Inner>,
        key: &str,
        depth: crate::Depth,
        original: &rpi_ai::Model,
    ) -> Option<pi::Update> {
        let host = live(inner).ok()?;
        let next = host.store().ok()?.task(key).ok()?;
        if next.status != "queued"
            || next.depth != depth
            || next.private_action.is_some()
            || next.location.is_some()
            || next.revision_base.is_some()
            || !next.feedback.is_empty()
            || !self.accepted.lock().ok()?.accepts(&next)
            || host
                .web
                .get()
                .and_then(|resolve| {
                    resolve(next.target(), Some((key, next.revision)))
                })
                .is_some()
        {
            return None;
        }
        if !matches!(crate::skills::work_input(&host, &next), Ok(None)) {
            return None;
        }
        let exact = next.exact_model();
        if exact.is_some_and(|id| id != original.id.as_str()) {
            return None;
        }
        let stream = if let Some(routing) = host.resolve_work.get() {
            let (model, stream) =
                (routing.resolve)(key, next.revision, depth, exact).ok()?;
            if model != *original {
                return None;
            }
            stream
        } else if exact.is_some() {
            return None;
        } else {
            host.stream.clone()
        };
        let turn = self.clone();
        let owner = inner.clone();
        let mut next_tools = tools(inner, &next, false, None, &self.skills);
        crate::skills::install(
            inner,
            &self.skills,
            Some((key, next.revision)),
            &mut next_tools,
        );
        if !next.is_scheduled_revision() {
            crate::commands::install(
                inner,
                key,
                Some(next.revision),
                None,
                &mut next_tools,
            );
        }
        crate::wake::work_tools(inner, &next, &mut next_tools);
        let reads = crate::actions::work::bind(inner, &next, &mut next_tools);
        crate::children::install(
            reads,
            inner,
            &next,
            &self.id,
            original,
            &stream,
            &mut next_tools,
        );
        Some(pi::Update {
            text: next.requests.last()?.brief.clone(),
            stream: self.skills.guard(inner, stream),
            session: format!("work/{key}/{}", next.revision),
            tools: next_tools,
            take: Box::new(move || {
                let host = live(&owner)?;
                let mut db = host.store()?;
                let mut prefix =
                    turn.accepted.lock().map_err(|_| "turn unavailable")?;
                if !prefix.accepts(&next) {
                    return Err("input superseded".into());
                }
                db.take_turn(&next, &turn.id, Landing::Steering)?;
                *prefix = Prefix::new(&next);
                Ok(())
            }),
        })
    }
}
