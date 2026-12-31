use super::{Effects, Inner, Message, Ordering, Outcome, Weak, live, pi};
use rpi_agent::AgentTool;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Available,
    Broken,
    Working,
}
pub struct Connector {
    pub service: String,
    pub label: String,
    pub native: bool,
    pub state: ConnectionState,
}
#[derive(Debug, Clone)]
pub struct Presentation {
    pub message_id: String,
    pub input: String,
    pub turn: String,
    pub tool_use_id: String,
    pub content: Value,
}
type Display = Arc<dyn Fn(&Presentation) -> Outcome<String> + Send + Sync>;
pub struct ChatSurface {
    pub active: Arc<dyn Fn() -> bool + Send + Sync>,
    pub reactions: bool,
    pub connectors:
        Option<Arc<dyn Fn() -> Outcome<Vec<Connector>> + Send + Sync>>,
    /// The live renderer returns the displayed message id. A dispatch,
    /// a closed window, and an unknown result are never a display receipt.
    pub present: Option<Display>,
}
impl crate::Harness {
    pub fn register_chat_surface(&self, port: ChatSurface) -> Outcome<()> {
        self.inner
            .surface
            .set(port)
            .map_err(|_| "surface already installed".into())
    }
    pub fn message_presentation(
        &self,
        message_id: &str,
    ) -> Outcome<Option<Value>> {
        let active = || {
            !self.inner.cancel.is_cancelled()
                && self.inner.surface.get().is_some_and(|p| (p.active)())
        };
        if !active() {
            return Err("inactive chat host".into());
        }
        let decoration = self.inner.store()?.decoration(message_id)?;
        if !active() {
            return Err("inactive chat host".into());
        }
        Ok(decoration)
    }
}

const EMOJI: [&str; 8] = ["👍", "✅", "❤️", "🙏", "😂", "🎉", "🤔", "👌"];
pub(super) fn connector<'a>(
    list: &'a [Connector],
    name: &str,
) -> Option<&'a Connector> {
    use ConnectionState::*;
    let key = name.trim().to_lowercase();
    if key.is_empty() {
        return None;
    }
    let alias = match key.as_str() {
        "gmail" => "google",
        "outlook" => "microsoft",
        other => other,
    };
    let selected = list.iter().filter(|c| {
        c.service == key || c.service == alias || c.service == name
    });
    let c = selected
        .clone()
        .find(|c| c.native && c.state != Working)
        .or_else(|| selected.clone().find(|c| c.state != Working))
        .or_else(|| selected.clone().next())
        .or_else(|| {
            let mut labels =
                list.iter().filter(|c| c.label.to_lowercase() == key);
            let first = labels.next()?;
            labels.next().is_none().then_some(first)
        })?;
    if c.service == "github"
        && let Some(app) = list.iter().find(|x| x.service == "github_app")
        && (c.state == Available || app.state == Broken)
    {
        return Some(app);
    }
    Some(c)
}

pub(super) fn tools(
    weak: &Weak<Inner>,
    source: &Message,
    effects: &Arc<Effects>,
) -> Vec<Arc<dyn AgentTool>> {
    let mut tools = Vec::new();
    if !source.is_input() || source.task_id.is_some() {
        return tools;
    }
    let Some(turn) = source.turn_id.as_ref() else {
        return tools;
    };
    let Some(h) = weak.upgrade() else {
        return tools;
    };
    let port = h.surface.get().filter(|p| (p.active)());
    let mut add = |name: &'static str, description: &str, schema: Value| {
        let weak = weak.clone();
        let input = source.id.clone();
        let turn = turn.clone();
        let e = effects.clone();
        tools.push(pi::identified_tool(
            name,
            description,
            schema,
            Arc::new(move |call, args| {
                // An expected refusal must reach the next model turn. A transport
                // failure would abort the loop before a text reply was possible.
                Ok(
                    match handle(&weak, &e, (&input, &turn), name, call, &args)
                    {
                        Ok(v) => v.to_string(),
                        Err(UNKNOWN) => {
                            json!({"status":"unknown","reason":UNKNOWN})
                                .to_string()
                        }
                        Err(why) => {
                            json!({"applied":false,"reason":why}).to_string()
                        }
                    },
                )
            }),
        ));
    };
    if port.is_some_and(|p| p.reactions) {
        let mut emoji = json!(EMOJI);
        emoji.as_array_mut().unwrap().push(Value::Null);
        add(
            "react",
            "React to a guardian message in this conversation or clear its reaction with null. Use message_id from recent chat data, defaulting to this message. A reaction does not answer a question.",
            json!({"type":"object","additionalProperties":false,"required":["emoji"],"properties":{"emoji":{"type":["string","null"],"enum":emoji},"message_id":{"type":"string"}}}),
        );
    }
    if port.is_some_and(|p| p.connectors.is_some()) {
        add(
            "connect_service",
            "Show the guardian a connection card for a service by kind. Only the guardian connects it. A displayed card is not confirmation of connection.",
            json!({"type":"object","required":["kind"],"properties":{"kind":{"type":"string"}}}),
        );
    }
    add(
        "show_card",
        "Present structured facts as a display-only card with matching plain text. ui.components is a flat array of unique ids starting at root. Use Text(text), Row, Column or List(children by id), Stat(label,value), Chart(kind bar, points), Image(url https) or Progress(value). No binding, input controls or events. If unavailable use say. Do not repeat a shown card.",
        json!({"type":"object","required":["ui","text"],"additionalProperties":false,"properties":{"ui":{"type":"object","required":["components"],"properties":{"components":{"type":"array","items":{"type":"object"}}}},"text":{"type":"string"}}}),
    );
    tools
}
const NO_CARD: &str = "This chat cannot show cards. Nothing was shown. Use say for the content instead.";
const UNKNOWN: &str = "Display unconfirmed. Do not retry or claim delivery.";
fn handle(
    weak: &Weak<Inner>,
    effects: &Effects,
    (input, turn): (&str, &str),
    name: &str,
    call: &str,
    a: &Value,
) -> Result<Value, &'static str> {
    let h = live(weak).map_err(|_| UNKNOWN)?;
    let port = h.surface.get().filter(|p| (p.active)()).ok_or(NO_CARD)?;
    let state = effects.main.lock().map_err(|_| UNKNOWN)?;
    if matches!(state.selection, super::Selection::Required { .. })
        || matches!(state.limit, super::LimitNotice::Published)
        || effects.lookup_failed.load(Ordering::Acquire)
        || call.is_empty()
    {
        return Err("Finish the outstanding request first.");
    }
    let current = || {
        if h.cancel.is_cancelled() || !(port.active)() {
            return Err(UNKNOWN);
        }
        let db = h.store().map_err(|_| UNKNOWN)?;
        db.active_attempt(input).map_err(|_| UNKNOWN)?;
        if db.watches.running(input, None)
            || db
                .message(input)
                .ok()
                .flatten()
                .and_then(|m| m.turn_id)
                .as_deref()
                != Some(turn)
        {
            return Err(UNKNOWN);
        }
        Ok(db)
    };
    if name == "react" && port.reactions {
        let target = match a.get("message_id") {
            Some(Value::String(s)) => s.as_str(),
            None => input,
            _ => return Err("Invalid message id."),
        };
        let emoji = match a.get("emoji") {
            Some(Value::String(s)) if EMOJI.contains(&s.as_str()) => {
                Some(s.as_str())
            }
            Some(Value::Null) => None,
            _ => return Err("Unsupported reaction."),
        };
        let db = current()?;
        db.react(input,target,emoji).map_err(|_|"No matching guardian message here, or a task already follows it.")?;
        if target == input {
            effects.reacted.store(emoji.is_some(), Ordering::Release);
        }
        return Ok(json!({"message_id":target,"emoji":emoji}));
    }
    if effects.spoken.load(Ordering::Acquire) {
        return Err("Already answered.");
    }
    if effects.web.lock().map_err(|_| UNKNOWN)?.used {
        return Err("Use say with the verified sources for this lookup.");
    }
    drop(current()?);
    let (text, content) = match name {
        "connect_service" => {
            let kind = a
                .get("kind")
                .or_else(|| a.get("service"))
                .and_then(Value::as_str)
                .ok_or("Missing kind.")?;
            let list = port.connectors.as_ref().ok_or(NO_CARD)?()
                .map_err(|_| "Could not check connections.")?;
            drop(current()?);
            let c = connector(&list, kind)
                .ok_or("Unknown or ambiguous service. Use the service id.")?;
            if c.state == ConnectionState::Working {
                return Ok(
                    json!({"connected":true,"note":"Already connected; no card shown."}),
                );
            }
            let label = if c.service == "github_app" {
                "GitHub"
            } else {
                c.label.as_str()
            };
            (
                format!("Connect {label}"),
                json!({"type":"connect_card","service":c.service,"label":label}),
            )
        }
        "show_card" => {
            if port.present.is_none() {
                return Err(NO_CARD);
            }
            if !super::widget::valid(a) {
                return Err(
                    "Invalid display card. Check ids, content and lengths, or use say.",
                );
            }
            (
                a["text"].as_str().unwrap().to_owned(),
                json!({"type":"widget","appId":"core","ui":a["ui"],"text":a["text"]}),
            )
        }
        _ => return Err("Unsupported tool."),
    };
    let show = port.present.as_ref().ok_or(NO_CARD)?;
    let mut reply = Message::reply(input, &text, vec![]);
    reply.turn_id = Some(turn.into());
    let item = Presentation {
        message_id: reply.id.clone(),
        input: input.into(),
        turn: turn.into(),
        tool_use_id: call.into(),
        content,
    };
    current()?
        .reserve_presentation(&item)
        .map_err(|_| UNKNOWN)?;
    if show(&item).as_deref() != Ok(item.message_id.as_str()) {
        return Err(UNKNOWN);
    }
    current()?
        .post_presentation(&item, &reply)
        .map_err(|_| UNKNOWN)?;
    *effects.displayed.lock().map_err(|_| UNKNOWN)? =
        Some(text.trim().to_owned());
    effects.spoken.store(true, Ordering::Release);
    Ok(
        json!({"sent":"Shown. Do not repeat the card or assume a service connected.","messageId":reply.id}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatSurface, ConnectionState::*, Connector, Harness};
    use std::sync::atomic::AtomicUsize;
    #[test]
    fn reaction_alone_cannot_close_a_web_lookup() {
        let e = Effects::default();
        e.reacted.store(true, Ordering::Release);
        e.web.lock().unwrap().used = true;
        assert!(!e.responded());
    }
    fn fixture(path: &std::path::Path) -> Harness {
        Harness::open(
            path,
            "local",
            rpi_ai::Model::new(
                "a",
                "a",
                rpi_ai::Api::Other("local".into()),
                "local",
                "",
            ),
            Arc::new(|_, _, _| panic!("unexpected inference")),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn visible_cards_require_correlated_receipts_and_never_imply_connection()
     {
        let root = tempfile::tempdir().unwrap();
        let h = fixture(root.path());
        let key = h.submit("比较").unwrap();
        let mut input =
            h.inner.store().unwrap().message(&key).unwrap().unwrap();
        h.inner.store().unwrap().start_main(&mut input).unwrap();
        let turn = input.turn_id.unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let n = count.clone();
        let reads = Arc::new(AtomicUsize::new(0));
        h.register_chat_surface(ChatSurface {
            active: Arc::new(|| true),
            reactions: true,
            connectors: Some(Arc::new(move || {
                Ok(vec![Connector {
                    service: "google".into(),
                    label: "Mail".into(),
                    native: true,
                    state: if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                        Working
                    } else {
                        Available
                    },
                }])
            })),
            present: Some(Arc::new(move |p| {
                n.fetch_add(1, Ordering::SeqCst);
                Ok(if p.tool_use_id == "stale" {
                    "other".into()
                } else {
                    p.message_id.clone()
                })
            })),
        })
        .unwrap();
        let weak = Arc::downgrade(&h.inner);
        let e = Effects::default();
        let call = |name, id, args: Value| {
            handle(&weak, &e, (&key, &turn), name, id, &args)
        };
        assert!(call("react", "r", json!({"emoji":"🥶"})).is_err());
        call("react", "r", json!({"emoji":"🤔"})).unwrap();
        assert!(e.responded());
        assert_eq!(
            h.message_presentation(&key).unwrap().unwrap()["reaction"],
            "🤔"
        );
        call("react", "u", json!({"emoji":null})).unwrap();
        assert!(!e.responded());
        assert!(h.message_presentation(&key).unwrap().is_none());
        let mut first_task = crate::Task::first(&key, "first", "inspect");
        let mut second_task = crate::Task::first(&key, "second", "inspect");
        first_task.status = "done".into();
        second_task.status = "pending_report".into();
        {
            let db = h.inner.store().unwrap();
            db.save(&first_task).unwrap();
            db.save(&second_task).unwrap();
        }
        assert!(call("react", "pending", json!({"emoji":"🤔"})).is_err());
        let first = h.submit("展示另一张").unwrap();
        let mut revised = second_task.requests[0].clone();
        revised.parent = first.clone();
        second_task.requests.push(revised);
        {
            let db = h.inner.store().unwrap();
            db.save(&second_task).unwrap();
            db.react(&key, &key, Some("🤔")).unwrap();
            assert!(db.react(&key, &first, Some("🤔")).is_err());
            first_task.status = "running".into();
            db.save(&first_task).unwrap();
            assert!(db.react(&key, &key, Some("🤔")).is_err());
            first_task.status = "done".into();
            db.save(&first_task).unwrap();
        }
        second_task.status = "done".into();
        h.inner.store().unwrap().save(&second_task).unwrap();
        call("react", "settled", json!({"emoji":"🤔"})).unwrap();
        call("react", "clear", json!({"emoji":null})).unwrap();
        let card = json!({"ui":{"components":[{"component":"Stat","id":"root","label":"items","value":3}]},"text":"items 3"});
        let mut m = h.inner.store().unwrap().message(&first).unwrap().unwrap();
        h.inner.store().unwrap().start_main(&mut m).unwrap();
        for id in ["stale", "stale", "different"] {
            assert_eq!(
                handle(
                    &weak,
                    &Effects::default(),
                    (&first, m.turn_id.as_deref().unwrap()),
                    "show_card",
                    id,
                    &card
                ),
                Err(UNKNOWN)
            )
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(h.snapshot().unwrap().messages.len(), 2);
        assert!(!e.responded());
        let kind = json!({"kind":"Gmail"});
        assert_eq!(
            call("connect_service", "connected", kind.clone()).unwrap()["connected"],
            true
        );
        assert!(!e.responded());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let sent = call("connect_service", "display", kind).unwrap();
        assert!(sent.get("connected").is_none());
        assert!(e.responded());
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.message_presentation(sent["messageId"].as_str().unwrap())
                .unwrap()
                .unwrap()["service"],
            "google"
        );
        let duplicate = super::super::main_action(
            &weak,
            &key,
            "say",
            json!({"text":"Connect Mail"}),
            &e,
        )
        .unwrap();
        assert!(duplicate.contains("already_displayed"));
        let ok = handle(
            &weak,
            &Effects::default(),
            (&key, &turn),
            "show_card",
            "details",
            &card,
        )
        .unwrap();
        let msg = ok["messageId"].as_str().unwrap();
        let part = h.message_presentation(msg).unwrap().unwrap();
        assert_eq!(part["toolUseId"], "details");
        assert_eq!(part["ui"], card["ui"]);
        assert!(
            call("react", "late", json!({"message_id":msg,"emoji":"👍"}))
                .is_err()
        );
        assert_eq!(h.snapshot().unwrap().messages.len(), 4);
    }
}
