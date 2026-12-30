use super::*;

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
