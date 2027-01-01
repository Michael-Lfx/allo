use super::*;

pub(super) const FORMAT: flowy_pa_harness::Skill = flowy_pa_harness::Skill {
    name: "app:format",
    owner_type: "app",
    owner_id: "app",
    description: "layout",
    tools: &[],
    content: "FORMAT_PRIVATE_A14",
};

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stopped_read_is_not_part_of_the_resumed_conversation() {
    check_history(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn withdrawal_during_revision_setup_prevents_stale_skill_dispatch() {
    check_history(false).await;
}

async fn check_history(stop: bool) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = make_stream_fn(
        vec![delegate(
            "方案比较",
            CHAT_GOAL,
            Some(CHAT_QUOTE),
            "standard",
        )],
        vec![
            call("read_skill", json!({"skill_name":FORMAT.name})),
            vec![Content::text("两个方案均可。")],
            vec![Content::text("甲更快。")],
        ],
        vec![],
        &seen,
    );
    let entered = Arc::new(tokio::sync::Notify::new());
    let read = entered.clone();
    let stream = stream_fn(move |m, ctx, opts| {
        if stop
            && matches!(ctx.messages.last(), Some(Message::ToolResult(r)) if r.tool_name=="read_skill" && !r.is_error)
        {
            let (tx, rx) = make_stream();
            let signal = opts.signal.clone();
            read.notify_one();
            tokio::spawn(async move {
                signal.cancelled().await;
                drop(tx);
            });
            return rx;
        }
        base(m, ctx, opts)
    });
    let (_dir, h) = open_harness_with(stream);
    let granted = Arc::new(AtomicBool::new(true));
    let access = granted.clone();
    h.register_skills(Arc::new(move |role| {
        (role == flowy_pa_harness::SkillRole::Work
            && access.load(Ordering::SeqCst))
        .then(|| vec![FORMAT.clone()])
    }))
    .unwrap();
    let revoke = granted.clone();
    h.register_web(Arc::new(move |_, target| {
        if !stop && matches!(target, Some((_, 2))) {
            revoke.store(false, Ordering::SeqCst);
        }
        None
    }))
    .unwrap();
    h.submit(CHAT_GOAL).unwrap();
    if stop {
        tokio::time::timeout(Duration::from_secs(10), entered.notified())
            .await
            .unwrap();
        let control = |kind| {
            let t = &h.snapshot().unwrap().tasks[0];
            h.input_submit(Input {
                input_id: uuid::Uuid::now_v7().to_string(),
                task_id: Some(t.id.clone()),
                expected_revision: Some(t.revision.to_string()),
                kind,
                text: String::new(),
                upload_ids: vec![],
                wait_id: None,
            })
            .unwrap();
        };
        control(InputKind::Stop);
        control(InputKind::Resume);
    } else {
        let first = wait_snap(&h, "first published", |s| {
            s.tasks.first().is_some_and(|t| t.status == "done")
        })
        .await;
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|t| t.all_non_system_text.contains(FORMAT.content))
        );
        amend(&h, &first.tasks[0].id, 1, "简要说哪个更快。");
    }
    let end = wait_snap(&h, "new revision settled", |s| {
        s.tasks[0].revision >= 2
            && matches!(
                s.tasks[0].status.as_str(),
                "done" | "interrupted" | "failed"
            )
    })
    .await;
    assert_eq!(granted.load(Ordering::SeqCst), stop);
    let calls = seen.lock().unwrap();
    let session = format!("work/{}/2", end.tasks[0].id);
    if stop {
        assert!(
            calls.iter().any(|c| c.session == session),
            "resume did not reach Work"
        );
    }
    for call in calls.iter().filter(|c| c.session == session) {
        assert!(
            !call.all_non_system_text.contains(FORMAT.content),
            "dispatched a cancelled or withdrawn skill"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn child_skill_is_checked_between_read_and_dispatch() {
    use sha2::{Digest, Sha256};
    let explore = format!(
        "sa_{:.16}",
        format!("{:x}", Sha256::digest("assistant:explore"))
    );
    let (_dir, h, seen) = open_harness(
        vec![delegate(
            "方案比较",
            CHAT_GOAL,
            Some(CHAT_QUOTE),
            "standard",
        )],
        vec![
            call(&explore, json!({"prompt":"inspect"})),
            call("read_skill", json!({"skill_name":FORMAT.name})),
            vec![Content::text("Done.")],
            vec![Content::text("Done.")],
        ],
        vec![],
    );
    h.register_delegation(Arc::new(|| true)).unwrap();
    let checks = withdraw_after_read(&h, flowy_pa_harness::SkillRole::Explore);
    wait_for_turn(&h, CHAT_GOAL).await;
    wait_snap(&h, "child settled", |s| {
        s.tasks
            .first()
            .is_some_and(|t| t.status != "running" && t.status != "queued")
    })
    .await;
    assert!(checks.load(Ordering::SeqCst) >= 3);
    let calls = seen.lock().unwrap();
    assert!(calls.iter().any(|t| t.session.contains("/child/")));
    assert!(
        !calls
            .iter()
            .any(|t| t.all_non_system_text.contains(FORMAT.content)),
        "child dispatched a withdrawn skill"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn main_skill_is_checked_between_read_and_dispatch() {
    let (_dir, h, seen) = open_harness(
        vec![call("read_skill", json!({"skill_name":FORMAT.name}))],
        vec![],
        vec![],
    );
    let checks = withdraw_after_read(&h, flowy_pa_harness::SkillRole::Main);
    wait_for_turn(&h, "查看可用格式").await;
    assert!(checks.load(Ordering::SeqCst) >= 3);
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.all_non_system_text.contains(FORMAT.content)),
        "Main dispatched a withdrawn skill"
    );
}

async fn wait_for_turn(h: &Harness, text: &str) {
    let id = h.submit(text).unwrap();
    wait_snap(h, "main settled", |s| {
        s.messages.iter().any(|m| {
            m.id == id && matches!(m.status.as_str(), "done" | "interrupted")
        })
    })
    .await;
}

fn withdraw_after_read(
    h: &Harness,
    target: flowy_pa_harness::SkillRole,
) -> Arc<AtomicUsize> {
    let checks = Arc::new(AtomicUsize::new(0));
    let requests = checks.clone();
    h.register_skills(Arc::new(move |role| {
        // Initial catalog, lookup and post-read validation each see the grant.
        (role == target && requests.fetch_add(1, Ordering::SeqCst) < 3)
            .then(|| vec![FORMAT.clone()])
    }))
    .unwrap();
    checks
}
