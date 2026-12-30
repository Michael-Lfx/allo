use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_published_once_plan_cannot_be_edited_before_the_receipt_is_restored()
{
    use flowy_pa_client::due::schedule::{self, Mode, Plan, Purpose};
    use flowy_pa_harness::Harness;
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = session(&pa).await["epoch"].clone();
    let id = uuid::Uuid::now_v7().to_string();
    let original = "已在主聊发布";
    {
        let (model, stream) = fixture::sample();
        let h = Harness::open(root.path(), "local-workspace", model, stream)
            .unwrap();
        let plan = Plan {
            id: id.clone(),
            purpose: Purpose::Once {
                text: original.into(),
            },
            mode: Mode::Active,
            start_date: "2100-03-01".into(),
            time: "09:00".into(),
            time_zone: "UTC".into(),
            grace_seconds: 60,
            notify: true,
        };
        schedule::save(&h, plan, 0).unwrap();
        // A previous client committed the notice before updating its plan.
        h.publish_notice(&format!("once/{id}"), original).unwrap();
    }
    let active = login(&pa, &account, &epoch, 7).await;
    let get = || {
        pa.pa_schedules_get(request(
            &active,
            json!({"planId":id,"cursor":null}),
        ))
    };
    let before = success(get().await.unwrap());
    let mut plan = before["items"][0]["plan"].clone();
    assert_eq!(plan["text"], original);
    plan["text"] = json!("不可绑定旧回执");
    plan["time"] = json!("10:30");
    for (rev, code) in [("0", "STALE_REVISION"), ("1", "FORBIDDEN")] {
        let reply = pa
            .pa_schedule_save(request(
                &active,
                json!({
                    "expectedRevision":rev, "plan":plan
                }),
            ))
            .await
            .unwrap();
        rejected(&reply, code);
    }
    assert_eq!(success(get().await.unwrap()), before);
    let messages = success(
        pa.pa_messages_get(request(
            &active,
            json!({"taskId":null, "cursor":null}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(messages["items"].as_array().unwrap().len(), 1);
    assert_eq!(messages["items"][0]["text"], original);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn otp_login_rechecks_a_closing_owner_and_only_delivers_the_fixed_reminder()
 {
    use flowy_pa_client::due::schedule::{self, Mode, Plan, Purpose};
    use flowy_pa_harness::Harness;
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = session(&pa).await["epoch"].clone();
    let (model, stream) = fixture::sample();
    let owner = "local-workspace";
    let old = Harness::open(root.path(), owner, model, stream).unwrap();
    let now = jiff::Timestamp::now().in_tz("UTC").unwrap().datetime();
    for (key, purpose) in [
        (
            "reply",
            Purpose::Once {
                text: "明早核对反馈".into(),
            },
        ),
        ("earlier", Purpose::DailyBrief),
    ] {
        let plan = Plan {
            id: key.into(),
            purpose,
            mode: Mode::Active,
            start_date: now.date().to_string(),
            time: now.time().to_string(),
            time_zone: "UTC".into(),
            grace_seconds: 600,
            notify: false,
        };
        schedule::save(&old, plan, 0).unwrap();
    }
    assert!(
        Harness::has_app_records(root.path(), owner, "due", "plan/").is_err()
    );
    let active = login(&pa, &account, &epoch, 7).await;
    drop(old);
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let view = success(
                pa.pa_messages_get(request(
                    &active,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await
                .unwrap(),
            );
            if let Some(row) = view["items"].as_array().unwrap().first() {
                assert_eq!(row["origin"], "notice");
                assert_eq!(row["text"], "明早核对反馈");
                assert_eq!(view["items"].as_array().unwrap().len(), 1);
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .expect("OTP login did not restore the plan");
    account.0.set_nonblocking(true).unwrap();
    assert_eq!(
        account.0.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    success(pa.pa_logout(request(&active, json!({}))).await.unwrap());
    let (model, stream) = fixture::sample();
    tokio::time::timeout(Duration::from_secs(3), async {
        while Harness::has_app_records(root.path(), owner, "due", "plan/")
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("previous owner still busy");
    let closed = Harness::open(root.path(), owner, model, stream).unwrap();
    assert_eq!(
        schedule::load(&closed, "earlier").unwrap().outcome,
        Some(schedule::Effect::Missed)
    );
    assert!(closed.snapshot().unwrap().tasks.is_empty());
    drop(closed);
    assert!(
        Harness::has_app_records(root.path(), owner, "due", "plan/").unwrap()
    );
    assert!(
        !Harness::has_app_records(root.path(), owner, "other", "plan/")
            .unwrap()
    );
    assert!(
        !Harness::has_app_records(root.path(), owner, "due", "no-such-plan/")
            .unwrap()
    );
}
