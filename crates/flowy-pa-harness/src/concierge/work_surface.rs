use super::surface::{ConnectionState, Connector, connector};
use crate::{Inner, Message, Outcome, Presentation, Task, live, pi};
use rpi_agent::AgentTool;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};

type CreateRoutine = Box<dyn FnOnce(&str) -> Outcome<String> + Send>;
pub enum Proposal {
    Refuse,
    Draft,
    /// The host has verified a current explicit request, both permissions,
    /// the bound accounts and action arguments. The callback must recheck
    /// current authority and idempotently create by the supplied key.
    Authorized(CreateRoutine),
}
pub type ProposalGate =
    Arc<dyn Fn(&str, u64, &Value) -> Proposal + Send + Sync>;
impl crate::Harness {
    pub fn register_proposals(&self, gate: ProposalGate) -> Outcome<()> {
        self.inner
            .proposals
            .set(gate)
            .map_err(|_| "proposal host already installed".into())
    }
}
const NO_SURFACE: &str = "Card unavailable. Nothing was shown. Report this in your task response, without claiming success.";
const UNKNOWN: &str = "Unknown outcome. Never retry or claim success.";
struct Target {
    host: Weak<Inner>,
    key: String,
    rev: u64,
    child: bool,
}
fn service<'a>(
    list: &'a [Connector],
    args: &Value,
) -> Result<&'a Connector, &'static str> {
    let name = args
        .get("kind")
        .or_else(|| args.get("service"))
        .and_then(Value::as_str)
        .ok_or("Missing service.")?;
    connector(list, name).ok_or("Unknown or ambiguous service.")
}
impl Target {
    fn run(
        &self,
        name: &str,
        call: &str,
        a: &Value,
    ) -> Result<Value, &'static str> {
        let host = live(&self.host).map_err(|_| NO_SURFACE)?;
        let port = host.surface.get().ok_or(NO_SURFACE)?;
        let current = || {
            if host.cancel.is_cancelled() || !(port.active)() {
                return Err("Expired chat.");
            }
            let db = host.store().map_err(|_| NO_SURFACE)?;
            let task = crate::work::current_work(&db, &self.key, self.rev)
                .map_err(|_| "Expired task.")?;
            if task.is_application()
                || task.archived
                || db.watches.running(&self.key, Some(self.rev))
            {
                return Err(NO_SURFACE);
            }
            Ok((db, task))
        };
        let task = current()?.1;
        let mut proposal = Proposal::Draft;
        let (text, content) = match name {
            "connect_service" => {
                let list = port.connectors.as_ref().ok_or(NO_SURFACE)?()
                    .map_err(|_| "Check failed.")?;
                drop(current()?);
                let entry = service(&list, a)?;
                if entry.state == ConnectionState::Working {
                    return Ok(
                        json!({"connected":true,"note":"Already connected. No card shown."}),
                    );
                }
                if self.child || port.present.is_none() {
                    return Err(
                        "No card shown. Ask the guardian to connect the service in Settings.",
                    );
                }
                let label = if entry.service == "github_app" {
                    "GitHub"
                } else {
                    entry.label.as_str()
                };
                (
                    format!("Connect {label}"),
                    json!({"type":"connect_card","service":entry.service,"label":label}),
                )
            }
            "show_card" => {
                if self.child || port.present.is_none() {
                    return Err(NO_SURFACE);
                }
                if !super::widget::valid(a) {
                    return Err(
                        "Invalid display card. Check ids, component types and lengths.",
                    );
                }
                (
                    a["text"].as_str().unwrap().to_owned(),
                    json!({"type":"widget","appId":"core","ui":a["ui"],"text":a["text"]}),
                )
            }
            "propose_routine" => {
                if self.child || port.present.is_none() {
                    return Err(NO_SURFACE);
                }
                let gate = host.proposals.get().ok_or(NO_SURFACE)?;
                let draft = super::routine::draft(a)?;
                proposal = gate(&self.key, self.rev, &draft);
                if matches!(proposal, Proposal::Refuse) {
                    return Err(
                        "Action, account, trigger or arguments unavailable. Nothing was created.",
                    );
                }
                if a["activate"] != true
                    || task.is_scheduled_revision()
                    || call.is_empty()
                {
                    proposal = Proposal::Draft
                }
                (
                    draft["sentence"].as_str().unwrap().to_owned(),
                    json!({"type":"routine","draft":draft}),
                )
            }
            _ => return Err(NO_SURFACE),
        };
        let present = port.present.as_ref().ok_or(NO_SURFACE)?;
        if call.is_empty() {
            return Err("Missing tool identity. Nothing shown.");
        }
        let mut msg = Message::reply(task.target(), &text, vec![]);
        msg.origin = "work".into();
        msg.task_id = Some(self.key.clone());
        let key = format!("work/{}/{}", self.key, self.rev);
        let p = Presentation {
            message_id: msg.id.clone(),
            input: task.target().into(),
            turn: key,
            tool_use_id: call.into(),
            content,
        };
        let activation = matches!(&proposal, Proposal::Authorized(_))
            .then_some((self.key.as_str(), &p.content["draft"]));
        current()?
            .0
            .reserve_effect(&p, activation)
            .map_err(|_| UNKNOWN)?;
        if present(&p).as_deref() != Ok(p.message_id.as_str()) {
            return Err(UNKNOWN);
        }
        let mut receipt = json!({"sent":"shown","messageId":p.message_id,"note":"Only a display receipt. Never claim connection, activation or final delivery."});
        if let Proposal::Authorized(create) = proposal {
            drop(current().map_err(|_| UNKNOWN)?);
            let id = create(&p.message_id).map_err(|_| UNKNOWN)?;
            if id.trim().is_empty() {
                return Err(UNKNOWN);
            }
            receipt = json!({"sent":"shown","messageId":p.message_id,"routineId":id,"active":true});
        }
        current()
            .map_err(|_| UNKNOWN)?
            .0
            .post_presentation(&p, &msg)
            .map_err(|_| UNKNOWN)?;
        Ok(receipt)
    }
}
pub(crate) fn tools(
    weak: &Weak<Inner>,
    task: &Task,
    child: bool,
) -> Vec<Arc<dyn AgentTool>> {
    if task.is_application() {
        return vec![];
    }
    let Some(host) = weak.upgrade() else {
        return vec![];
    };
    let port = host.surface.get().filter(|p| (p.active)());
    let mut tools = vec![];
    let mut add = |name: &'static str, description: &str, params: Value| {
        let target = Target {
            host: weak.clone(),
            key: task.id.clone(),
            rev: task.revision,
            child,
        };
        tools.push(pi::identified_tool(
            name,
            description,
            params,
            Arc::new(move |call, a| {
                Ok(match target.run(name, call, &a) {
                    Ok(v) => v,
                    Err(UNKNOWN) => {
                        json!({"status":"unknown","reason":UNKNOWN})
                    }
                    Err(reason) => json!({"applied":false,"reason":reason}),
                }
                .to_string())
            }),
        ))
    };
    add(
        "show_card",
        "Show structured information in the current task, using a flat ui.components array rooted at id root. Use Text, Row, Column, Stat, List, Image, Chart or Progress. Include matching text. A card never delivers the task's final result. Without cards, use the task response instead.",
        json!({"type":"object","required":["ui","text"],"properties":{"ui":{"type":"object","required":["components"],"properties":{"components":{"type":"array","items":{"type":"object"}}}},"text":{"type":"string"}}}),
    );
    if port.is_some_and(|p| p.connectors.is_some()) {
        add(
            "connect_service",
            "Check a service by kind. A card can invite the guardian to connect it. Never treat showing as connecting.",
            json!({"type":"object","required":["kind"],"properties":{"kind":{"type":"string"}}}),
        );
    }
    if !child
        && host.proposals.get().is_some()
        && port.is_some_and(|p| p.present.is_some())
    {
        add(
            "propose_routine",
            "Propose an automation on a registered action. Default to a draft. A schedule needs tzid and localTime, an optional date or rrule. An event needs eventName. For manual, nothing runs automatically. A displayed draft is not active.",
            super::routine::schema(),
        );
    }
    tools
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[tokio::test]
    async fn drafts_belong_to_one_interactive_task_and_an_unknown_creation_never_replays()
     {
        let dir = tempfile::tempdir().unwrap();
        let h = crate::Harness::open(
            dir.path(),
            "local",
            rpi_ai::Model::new(
                "a",
                "a",
                rpi_ai::Api::Other("a".into()),
                "local",
                "",
            ),
            Arc::new(|_, _, _| panic!("unexpected model")),
        )
        .unwrap();
        let input = h.submit("prepare a draft").unwrap();
        let mut t = Task::first(&input, "task", "draft");
        t.status = "running".into();
        t.received = 1;
        let key = t.id.clone();
        {
            let mut db = h.inner.store().unwrap();
            db.save(&t).unwrap();
            db.active.insert(t.id.clone(), Default::default());
        }
        let shown = Arc::new(AtomicUsize::new(0));
        let presentations = shown.clone();
        h.register_chat_surface(crate::ChatSurface {
            active: Arc::new(|| true),
            reactions: true,
            connectors: None,
            present: Some(Arc::new(move |p| {
                assert_eq!(p.turn, format!("work/{key}/1"));
                presentations.fetch_add(1, Ordering::SeqCst);
                Ok(p.message_id.clone())
            })),
        })
        .unwrap();
        let created = Arc::new(AtomicUsize::new(0));
        let creates = created.clone();
        h.register_proposals(Arc::new(move |_, _, draft| {
            if draft["actionName"] != "sample:read" {
                return Proposal::Refuse;
            }
            let n = creates.clone();
            Proposal::Authorized(Box::new(move |id| {
                assert!(!id.is_empty());
                if n.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok("routine-1".into())
                } else {
                    Err("unconfirmed".into())
                }
            }))
        }))
        .unwrap();
        let host = Arc::downgrade(&h.inner);
        let has = |child| {
            tools(&host, &t, child)
                .iter()
                .any(|t| t.schema().name == "propose_routine")
        };
        assert!(has(false));
        assert!(!has(true));
        let mut a = json!({"name":"Review","sentence":"Review on demand","watchLabel":"manual","thenSummary":"read note","kind":"manual","actionName":"sample:read","args":{}});
        let ctx = Target {
            host,
            key: t.id.clone(),
            rev: 1,
            child: false,
        };
        let run =
            |call: &str, args: &Value| ctx.run("propose_routine", call, args);
        let d = run("draft", &a).unwrap();
        assert!(d.get("active").is_none());
        assert_eq!(created.load(Ordering::SeqCst), 0);
        let first = json!({"field":"state","equals":"done"});
        let second = json!({"field":"task.id","equals":"42"});
        a["kind"] = json!("event");
        a["eventName"] = json!("task.changed");
        a["filter"] = json!([second, first]);
        a["activate"] = json!(true);
        assert_eq!(run("save", &a).unwrap()["routineId"], "routine-1");
        assert!(run("save", &a).is_err());
        a["name"] = json!("A different display title");
        assert!(run("fresh-id", &a).is_err());
        assert_eq!(created.load(Ordering::SeqCst), 1);
        assert_eq!(shown.load(Ordering::SeqCst), 2);
        a["filter"] = json!([first, second, first]);
        assert!(run("reordered", &a).is_err());
        assert_eq!(shown.load(Ordering::SeqCst), 2);
        assert_eq!(created.load(Ordering::SeqCst), 1);
        a["args"] = json!({"folder":"other"});
        for id in ["new", "again"] {
            assert_eq!(run(id, &a), Err(UNKNOWN));
        }
        assert_eq!(created.load(Ordering::SeqCst), 2);
        assert_eq!(shown.load(Ordering::SeqCst), 3);
        let snap = h.snapshot().unwrap();
        assert_eq!(snap.tasks[0].status, "running");
        assert_eq!(
            snap.messages
                .iter()
                .filter(|m| m.task_id.as_ref() == Some(&t.id))
                .count(),
            2
        );
        assert_eq!(
            snap.messages
                .iter()
                .filter(|m| m.origin == "report")
                .count(),
            0
        );
        t.advance_revision();
        t.received = t.revision;
        h.inner.store().unwrap().save(&t).unwrap();
        let next = Target {
            rev: t.revision,
            key: t.id.clone(),
            host: Arc::downgrade(&h.inner),
            child: false,
        };
        a["filter"] = json!([second, first]);
        assert!(next.run("propose_routine", "retry", &a).is_err());
        assert_eq!(created.load(Ordering::SeqCst), 2);
        h.inner.store().unwrap().active[&t.id].cancel();
        assert!(run("late", &a).is_err());
        assert_eq!(shown.load(Ordering::SeqCst), 3);
    }
}
