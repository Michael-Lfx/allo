//! Main tool `card_forward` for forwarding an active waiting information
//! question card into main chat as plain text on a no-card channel.

use super::param;
use crate::{
    Outcome,
    chat::{Store, dialogue::CardForwardOutcome},
};
use serde_json::{Value, json};

pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "cardId": {
                "type": "string",
                "description": "Exact wait_id of a currently active information question on one of your own non-archived waiting tasks (from chat_read or chat_list)."
            },
            "replyTo": {
                "type": "string",
                "description": "Optional message id of a valid main-chat user message to reply to. Omit to reply to the task's original commission message."
            }
        },
        "required": ["cardId"],
        "additionalProperties": false
    })
}

/// Background Main event path: shares `Store::forward_card` verbatim dedup so
/// manual `card_forward` and proactive forwarding emit at most one message per wait_id.
pub(super) fn auto_forward(
    db: &mut Store,
    task: &crate::Task,
    wait_id: &str,
) -> Outcome<Option<()>> {
    Ok(match db.forward_card(&task.source, wait_id, None)? {
        CardForwardOutcome::Forwarded { .. } => Some(()),
        CardForwardOutcome::Refused { .. } => None,
    })
}

pub(super) fn forward(
    db: &mut Store,
    parent: &str,
    args: &Value,
) -> Outcome<String> {
    let obj = args
        .as_object()
        .ok_or("card_forward arguments must be an object")?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "cardId" | "replyTo") {
            return Err(format!("unsupported card_forward field: {key}"));
        }
    }
    let card_id = param(args, "cardId")?;
    let reply_to = match obj.get("replyTo") {
        None => None,
        Some(Value::String(raw)) => Some(raw.as_str()),
        Some(_) => return Err("replyTo must be a string".into()),
    };

    match db.forward_card(parent, card_id, reply_to)? {
        CardForwardOutcome::Forwarded { message_id } => Ok(json!({
            "forwarded": "card_text",
            "messageId": message_id,
        })
        .to_string()),
        CardForwardOutcome::Refused {
            error,
            reason,
            next,
            kind,
            task,
            title,
        } => {
            let mut body = json!({
                "applied": false,
                "error": error,
                "reason": reason,
                "next": next,
            });
            if let Some(kind) = kind {
                body["kind"] = json!(kind);
            }
            if let Some(task) = task {
                body["task"] = json!(task);
            }
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            Ok(body.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Effects, main_action};
    use crate::{ApprovedAction, Harness, Input, InputKind, Task, Waiting};
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio_util::sync::CancellationToken;

    fn open_idle(root: &std::path::Path, owner: &str) -> Harness {
        Harness::open(
            root,
            owner,
            rpi_ai::Model::new(
                "local",
                "local",
                rpi_ai::Api::Other("local".into()),
                "local",
                "",
            ),
            Arc::new(|_, _, _| panic!("unexpected model call")),
        )
        .unwrap()
    }

    fn run_main(
        h: &Harness,
        parent: &str,
        name: &str,
        args: Value,
        turn: &Effects,
    ) -> Value {
        let weak = Arc::downgrade(&h.inner);
        let raw = main_action(&weak, parent, name, args, turn).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    fn ask_task(h: &Harness, tid: &str, prompt: &str) -> String {
        let mut db = h.inner.store().unwrap();
        let mut task = db.task(tid).unwrap();
        db.ask(&mut task, prompt).unwrap();
        task.waiting.unwrap().wait_id
    }

    #[tokio::test]
    async fn card_forward_targets_exact_duplicate_title_wait_id_and_never_leaks_private_data()
     {
        const TITLE: &str = "同名核对任务";
        const SECRET_NOTE: &str = "仅供主聊参考-私注绝不泄露-7319";
        const SECRET_DRAFT: &str = "未复核内部答案-绝不泄露-8420";
        const PROMPT_A: &str = "甲任务问题：请确认最终预算上限（万元）？";
        const PROMPT_B: &str = "乙任务问题：请确认目标交付日期？";

        let dir = tempfile::tempdir().unwrap();
        let h = open_idle(dir.path(), "owner-dup");
        let source_a = h.submit("委托甲任务").unwrap();
        let source_b = h.submit("委托乙任务").unwrap();
        let inquiry = h.submit("请把等待中的问题转给我").unwrap();

        let id_a = run_main(
            &h,
            &source_a,
            "chat_start",
            json!({"title": TITLE, "brief": "整理甲预算方案"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let id_b = run_main(
            &h,
            &source_b,
            "chat_start",
            json!({"title": TITLE, "brief": "整理乙排期方案"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(id_a, id_b);

        // Attach private note + unreviewed draft on A and add a sidebar message
        // so A.target() != A.source, proving default replyTo still targets A.source.
        run_main(
            &h,
            &inquiry,
            "chat_update",
            json!({"chatId": id_a, "note": SECRET_NOTE}),
            &Effects::default(),
        );
        h.input_submit(Input {
            input_id: uuid::Uuid::now_v7().to_string(),
            task_id: Some(id_a.clone()),
            expected_revision: Some("1".into()),
            kind: InputKind::Message,
            text: "任务侧栏补充".into(),
            upload_ids: vec![],
            wait_id: None,
        })
        .unwrap();
        {
            let db = h.inner.store().unwrap();
            let mut task_a = db.task(&id_a).unwrap();
            task_a.report = Some(SECRET_DRAFT.into());
            db.save(&task_a).unwrap();
        }

        let wait_a = ask_task(&h, &id_a, PROMPT_A);
        let wait_b = ask_task(&h, &id_b, PROMPT_B);
        assert_ne!(wait_a, wait_b);

        // chat_read exposes exact wait_id as cardId on both waiting and active work message.
        let read_a = run_main(
            &h,
            &inquiry,
            "chat_read",
            json!({"chatId": id_a}),
            &Effects::default(),
        );
        assert_eq!(read_a["waiting"]["wait_id"], json!(wait_a));
        assert_eq!(read_a["waiting"]["cardId"], json!(wait_a));
        assert!(read_a["messages"].as_array().unwrap().iter().any(|m| {
            m["role"] == "work"
                && m["wait_id"] == json!(wait_a)
                && m["cardId"] == json!(wait_a)
                && m["text"] == json!(PROMPT_A)
        }));

        // Default forward replies to original commission source_a and marks spoken.
        let turn_a = Effects::default();
        let fwd_a = run_main(
            &h,
            &inquiry,
            "card_forward",
            json!({"cardId": wait_a}),
            &turn_a,
        );
        assert_eq!(fwd_a.as_object().unwrap().len(), 2);
        assert_eq!(fwd_a["forwarded"], json!("card_text"));
        let msg_a_id = fwd_a["messageId"].as_str().unwrap().to_owned();
        assert!(turn_a.spoken.load(Ordering::Acquire));
        assert!(turn_a.changed.lock().unwrap().is_empty());
        assert!(turn_a.responded());
        // Publishing via card_forward closes new commissions in the same turn, like say.
        let late_start = run_main(
            &h,
            &inquiry,
            "chat_start",
            json!({"title": "迟到任务", "brief": "不应新建"}),
            &turn_a,
        );
        assert_eq!(late_start["applied"], json!(false));
        assert_eq!(late_start["error"], json!("already_answered"));

        // Explicit valid main-chat replyTo targets inquiry for sibling task B.
        let fwd_b = run_main(
            &h,
            &inquiry,
            "card_forward",
            json!({"cardId": wait_b, "replyTo": inquiry}),
            &Effects::default(),
        );
        assert_eq!(fwd_b["forwarded"], json!("card_text"));
        let msg_b_id = fwd_b["messageId"].as_str().unwrap().to_owned();
        assert_ne!(msg_a_id, msg_b_id);

        let snap = h.snapshot().unwrap();
        let msg_a = snap.messages.iter().find(|m| m.id == msg_a_id).unwrap();
        assert_eq!(msg_a.origin, "forward");
        assert_eq!(msg_a.task_id, None);
        assert_eq!(msg_a.reply_to.as_deref(), Some(source_a.as_str()));
        assert_eq!(msg_a.text, PROMPT_A);
        assert_eq!(msg_a.wait_id.as_deref(), Some(wait_a.as_str()));
        assert!(msg_a.assets.is_empty());
        assert_eq!(msg_a.status, "sent");
        assert!(msg_a.created_at.is_some());
        assert!(!msg_a.text.contains(SECRET_NOTE));
        assert!(!msg_a.text.contains(SECRET_DRAFT));
        assert!(!msg_a.text.contains(PROMPT_B));

        let msg_b = snap.messages.iter().find(|m| m.id == msg_b_id).unwrap();
        assert_eq!(msg_b.origin, "forward");
        assert_eq!(msg_b.task_id, None);
        assert_eq!(msg_b.reply_to.as_deref(), Some(inquiry.as_str()));
        assert_eq!(msg_b.text, PROMPT_B);
        assert_eq!(msg_b.wait_id.as_deref(), Some(wait_b.as_str()));

        // Original tasks and waits remain completely unmodified.
        let task_a = snap.tasks.iter().find(|t| t.id == id_a).unwrap();
        assert_eq!(task_a.status, "waiting");
        assert_eq!(task_a.revision, 2);
        assert_eq!(
            task_a.waiting.as_ref().map(|w| w.wait_id.as_str()),
            Some(wait_a.as_str())
        );
        let task_b = snap.tasks.iter().find(|t| t.id == id_b).unwrap();
        assert_eq!(task_b.status, "waiting");
        assert_eq!(task_b.revision, 1);
        assert_eq!(
            task_b.waiting.as_ref().map(|w| w.wait_id.as_str()),
            Some(wait_b.as_str())
        );
    }

    #[tokio::test]
    async fn card_forward_is_idempotent_across_repeat_and_reopen_and_refuses_answered_wait()
     {
        const QUESTION: &str = "请确认本次会议人数？";
        const SECRET_ANSWER: &str = "秘密人数答案-42人";

        let dir = tempfile::tempdir().unwrap();
        let h = open_idle(dir.path(), "owner-idem");
        let source = h.submit("整理会议安排").unwrap();
        let tid = run_main(
            &h,
            &source,
            "chat_start",
            json!({"title": "会议安排", "brief": "整理会议安排"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let wait_1 = ask_task(&h, &tid, QUESTION);

        let first = run_main(
            &h,
            &source,
            "card_forward",
            json!({"cardId": wait_1}),
            &Effects::default(),
        );
        let mid_1 = first["messageId"].as_str().unwrap().to_owned();

        // Same-session repeat returns identical messageId without inserting a duplicate.
        let repeat = run_main(
            &h,
            &source,
            "card_forward",
            json!({"cardId": wait_1}),
            &Effects::default(),
        );
        assert_eq!(repeat, first);
        assert_eq!(
            h.snapshot()
                .unwrap()
                .messages
                .iter()
                .filter(|m| m.origin == "forward")
                .count(),
            1
        );

        // Reopen preserves idempotency by internal wait_id without any second ledger.
        drop(h);
        let h2 = open_idle(dir.path(), "owner-idem");
        let follow = h2.submit("再看一下刚才的问题").unwrap();
        let reopened = run_main(
            &h2,
            &follow,
            "card_forward",
            json!({"cardId": wait_1, "replyTo": follow}),
            &Effects::default(),
        );
        assert_eq!(reopened, first);
        assert_eq!(
            h2.snapshot()
                .unwrap()
                .messages
                .iter()
                .filter(|m| m.origin == "forward")
                .count(),
            1
        );

        // Answering wait_1 invalidates it; historical wait_id must be refused without leaking answer.
        h2.input_submit(Input {
            input_id: uuid::Uuid::now_v7().to_string(),
            task_id: Some(tid.clone()),
            expected_revision: Some("1".into()),
            kind: InputKind::Message,
            text: SECRET_ANSWER.into(),
            upload_ids: vec![],
            wait_id: Some(wait_1.clone()),
        })
        .unwrap();

        let read_after = run_main(
            &h2,
            &follow,
            "chat_read",
            json!({"chatId": tid}),
            &Effects::default(),
        );
        assert!(read_after.get("waiting").is_none());
        assert!(
            read_after["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m.get("cardId").is_none()),
            "answered question must not retain cardId: {read_after}"
        );

        let refused_turn = Effects::default();
        let stale = run_main(
            &h2,
            &follow,
            "card_forward",
            json!({"cardId": wait_1}),
            &refused_turn,
        );
        assert_eq!(stale["applied"], json!(false));
        assert_eq!(stale["error"], json!("card_not_active"));
        assert!(!stale.to_string().contains(SECRET_ANSWER));
        assert!(!refused_turn.spoken.load(Ordering::Acquire));

        // A subsequent fresh question (even with identical prompt text) gets a fresh forward.
        let wait_2 = ask_task(&h2, &tid, QUESTION);
        assert_ne!(wait_2, wait_1);
        let second = run_main(
            &h2,
            &follow,
            "card_forward",
            json!({"cardId": wait_2}),
            &Effects::default(),
        );
        assert_eq!(second["forwarded"], json!("card_text"));
        assert_ne!(second["messageId"].as_str().unwrap(), mid_1);
        assert_eq!(
            h2.snapshot()
                .unwrap()
                .messages
                .iter()
                .filter(|m| m.origin == "forward")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn card_forward_refuses_unsupported_cards_cross_scope_and_wrong_targets_with_zero_side_effects()
     {
        let dir = tempfile::tempdir().unwrap();
        let h = open_idle(dir.path(), "owner-primary");
        let executed = Arc::new(AtomicUsize::new(0));
        let exec_flag = executed.clone();
        h.register_action(ApprovedAction {
            name: "mail:send".into(),
            scope: "mail".into(),
            authorize: Arc::new(|_| true),
            execute: Arc::new(move |_| {
                exec_flag.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        })
        .unwrap();

        let source = h.submit("主聊原始请求").unwrap();
        let source2 = h.submit("主聊补充请求").unwrap();
        let valid_tid = run_main(
            &h,
            &source,
            "chat_start",
            json!({"title": "正常等待任务", "brief": "正常任务"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let sidebar_msg = uuid::Uuid::now_v7().to_string();
        h.input_submit(Input {
            input_id: sidebar_msg.clone(),
            task_id: Some(valid_tid.clone()),
            expected_revision: Some("1".into()),
            kind: InputKind::Message,
            text: "任务侧栏消息".into(),
            upload_ids: vec![],
            wait_id: None,
        })
        .unwrap();
        let valid_wait = ask_task(&h, &valid_tid, "正常信息问题？");

        // 1. Approval card via real grants::propose.
        let approval_tid = run_main(
            &h,
            &source,
            "chat_start",
            json!({"title": "审批任务", "brief": "外发邮件"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        {
            let mut db = h.inner.store().unwrap();
            let mut t = db.task(&approval_tid).unwrap();
            t.status = "running".into();
            t.received = 1;
            db.save(&t).unwrap();
            db.active
                .insert(approval_tid.clone(), CancellationToken::new());
        }
        crate::grants::propose(
            &h.inner,
            &approval_tid,
            1,
            &json!({
                "action_name": "mail:send",
                "json_args": {"target": "a@example.invalid", "content": "hi", "fee": "0"}
            }),
        )
        .unwrap();
        let approval_wait = h
            .inner
            .store()
            .unwrap()
            .task(&approval_tid)
            .unwrap()
            .waiting
            .unwrap()
            .wait_id;

        // 2. Connection card.
        let conn_tid = run_main(
            &h,
            &source,
            "chat_start",
            json!({"title": "连接任务", "brief": "需要外部授权连接"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let conn_wait = crate::id();
        {
            let db = h.inner.store().unwrap();
            let mut t = db.task(&conn_tid).unwrap();
            t.status = "waiting".into();
            t.waiting = Some(Waiting {
                wait_id: conn_wait.clone(),
                kind: "connection".into(),
                prompt: "请连接外部日历服务".into(),
            });
            db.save(&t).unwrap();
        }

        // 3. Archived waiting task.
        let arch_tid = run_main(
            &h,
            &source,
            "chat_start",
            json!({"title": "待归档任务", "brief": "归档测试"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let arch_wait = ask_task(&h, &arch_tid, "归档前的问题？");
        run_main(
            &h,
            &source,
            "chat_update",
            json!({"chatId": arch_tid, "archived": true}),
            &Effects::default(),
        );

        // 4. Non-waiting paused task retaining a stale waiting record.
        let paused_tid = run_main(
            &h,
            &source2,
            "chat_start",
            json!({"title": "已暂停任务", "brief": "暂停测试"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let paused_wait = crate::id();
        {
            let db = h.inner.store().unwrap();
            let mut t = db.task(&paused_tid).unwrap();
            t.status = "paused".into();
            t.waiting = Some(Waiting {
                wait_id: paused_wait.clone(),
                kind: "information".into(),
                prompt: "已暂停残留问题？".into(),
            });
            db.save(&t).unwrap();
        }

        // 5. Another chat origin + app-owned task.
        let other_chat_tid = run_main(
            &h,
            &source2,
            "chat_start",
            json!({"title": "外部对话秘密任务", "brief": "他处任务"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let other_chat_wait = ask_task(&h, &other_chat_tid, "他处问题？");
        let app_wait = crate::id();
        {
            let db = h.inner.store().unwrap();
            let mut t = db.task(&other_chat_tid).unwrap();
            t.origin_chat = Some("other-chat".into());
            db.save(&t).unwrap();

            let mut app_task = Task::first("app/brief", "私有应用", "brief");
            app_task.status = "waiting".into();
            app_task.waiting = Some(Waiting {
                wait_id: app_wait.clone(),
                kind: "information".into(),
                prompt: "应用私有问题？".into(),
            });
            db.save(&app_task).unwrap();
        }

        // 6. Another account / owner on the same root.
        let other_owner = open_idle(dir.path(), "owner-other");
        let other_src = other_owner.submit("另一账号请求").unwrap();
        let other_tid = run_main(
            &other_owner,
            &other_src,
            "chat_start",
            json!({"title": "他账号任务", "brief": "他账号"}),
            &Effects::default(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let other_owner_wait =
            ask_task(&other_owner, &other_tid, "他账号问题？");

        // Prepare invalid replyTo message IDs: main reply, work message, notice (plus sidebar_msg above).
        let main_reply = run_main(
            &h,
            &source,
            "say",
            json!({"text": "主聊回复", "kind": "answer"}),
            &Effects::default(),
        )["posted"]
            .as_str()
            .unwrap()
            .to_owned();
        let notice_id = h.publish_notice("brief/1", "系统通知").unwrap();
        let work_msg_id = h
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .find(|m| {
                m.origin == "work"
                    && m.wait_id.as_deref() == Some(valid_wait.as_str())
            })
            .unwrap()
            .id
            .clone();

        // chat_read omits cardId on non-forwardable cards.
        for tid in [
            &approval_tid,
            &conn_tid,
            &arch_tid,
            &paused_tid,
            &other_chat_tid,
        ] {
            let row = run_main(
                &h,
                &source,
                "chat_read",
                json!({"chatId": tid}),
                &Effects::default(),
            );
            assert!(
                row.get("waiting").is_none_or(|w| w.get("cardId").is_none()),
                "non-forwardable task {tid} must not expose waiting.cardId: {row}"
            );
            assert!(
                row["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|m| m.get("cardId").is_none()),
                "non-forwardable task {tid} must not expose message.cardId: {row}"
            );
        }

        let baseline = serde_json::to_string(&h.snapshot().unwrap()).unwrap();

        let applied_false_cases = [
            (
                "审批卡",
                json!({"cardId": approval_wait}),
                "unsupported_card_kind",
            ),
            (
                "连接卡",
                json!({"cardId": conn_wait}),
                "unsupported_card_kind",
            ),
            (
                "已归档等待",
                json!({"cardId": arch_wait}),
                "card_not_active",
            ),
            (
                "已暂停非waiting",
                json!({"cardId": paused_wait}),
                "card_not_active",
            ),
            (
                "伪造未知卡",
                json!({"cardId": "forged-wait-id"}),
                "card_not_found",
            ),
            (
                "传任务ID冒充卡",
                json!({"cardId": valid_tid}),
                "card_not_found",
            ),
            (
                "其他所有者",
                json!({"cardId": other_owner_wait}),
                "card_not_found",
            ),
            (
                "非本主聊任务",
                json!({"cardId": other_chat_wait}),
                "card_not_found",
            ),
            (
                "应用私有任务",
                json!({"cardId": app_wait}),
                "card_not_found",
            ),
            (
                "错目标-空串",
                json!({"cardId": valid_wait, "replyTo": ""}),
                "invalid_reply_target",
            ),
            (
                "错目标-不存在",
                json!({"cardId": valid_wait, "replyTo": "missing-msg"}),
                "invalid_reply_target",
            ),
            (
                "错目标-任务侧栏消息",
                json!({"cardId": valid_wait, "replyTo": sidebar_msg}),
                "invalid_reply_target",
            ),
            (
                "错目标-主聊助手回复",
                json!({"cardId": valid_wait, "replyTo": main_reply}),
                "invalid_reply_target",
            ),
            (
                "错目标-任务问题消息",
                json!({"cardId": valid_wait, "replyTo": work_msg_id}),
                "invalid_reply_target",
            ),
            (
                "错目标-系统通知",
                json!({"cardId": valid_wait, "replyTo": notice_id}),
                "invalid_reply_target",
            ),
            (
                "错目标-任务ID",
                json!({"cardId": valid_wait, "replyTo": valid_tid}),
                "invalid_reply_target",
            ),
        ];

        for (label, args, want_err) in applied_false_cases {
            let turn = Effects::default();
            let res = run_main(&h, &source, "card_forward", args, &turn);
            assert_eq!(res["applied"], json!(false), "{label}: {res}");
            assert_eq!(res["error"], json!(want_err), "{label}: {res}");
            assert!(
                res["next"].as_str().is_some_and(|s| !s.is_empty()),
                "{label}: missing guidance in next: {res}"
            );
            assert!(!turn.spoken.load(Ordering::Acquire), "{label}");
            assert!(turn.changed.lock().unwrap().is_empty(), "{label}");
            if want_err == "card_not_found" {
                assert!(
                    res.get("task").is_none()
                        && res.get("title").is_none()
                        && res.get("kind").is_none(),
                    "{label}: card_not_found must not leak metadata: {res}"
                );
            }
        }

        // Schema violations return Err with zero side effects.
        let weak = Arc::downgrade(&h.inner);
        for bad_args in [
            json!({}),
            json!({"cardId": ""}),
            json!({"cardId": valid_wait, "text": "擅自传正文"}),
            json!({"cardId": valid_wait, "decision": "approve"}),
            json!({"cardId": valid_wait, "approve": true}),
            json!({"cardId": valid_wait, "replyTo": null}),
        ] {
            let turn = Effects::default();
            assert!(
                main_action(
                    &weak,
                    &source,
                    "card_forward",
                    bad_args.clone(),
                    &turn
                )
                .is_err(),
                "must reject invalid args {bad_args}"
            );
            assert!(!turn.spoken.load(Ordering::Acquire));
        }

        // Snapshot is byte-for-byte identical after every refusal and schema rejection.
        let after = serde_json::to_string(&h.snapshot().unwrap()).unwrap();
        assert_eq!(after, baseline);
        assert_eq!(executed.load(Ordering::SeqCst), 0);

        // Original approval flow remains valid after refusal (Decline synchronously stops task).
        h.input_submit(Input {
            input_id: uuid::Uuid::now_v7().to_string(),
            task_id: Some(approval_tid.clone()),
            expected_revision: Some("1".into()),
            kind: InputKind::Decline,
            text: String::new(),
            upload_ids: vec![],
            wait_id: Some(approval_wait),
        })
        .unwrap();
        assert_eq!(
            h.inner.store().unwrap().task(&approval_tid).unwrap().status,
            "stopped"
        );
    }
}
