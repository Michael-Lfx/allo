use super::*;

#[tokio::test]
async fn invalid_past_and_ambiguous_local_times_do_not_create_a_plan() {
    let root = tempfile::tempdir().unwrap();
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(root.path(), OWNER, model, stream).unwrap();
    let mut turn = Turn {
        input: uuid::Uuid::now_v7().to_string(),
        local: "America/New_York".into(),
        selected: None,
    };
    for (at, zone) in [
        ("2100-03-14T02:30", None),
        ("2100-11-07T01:30", None),
        ("2100-02-29T11:00", None),
        ("2000-01-01T01:00", None),
        ("2100-03-12T09:00Z", None),
        ("2100-03-12T09:00", Some("Unknown/Unknown")),
        ("2100-03-12 09:00", None),
        ("2100-03-12T9:00", None),
    ] {
        let reply = turn
            .run(
                &h,
                ReminderRequest::Defer {
                    note: "deliver".into(),
                    at: at.into(),
                    time_zone: zone.map(String::from),
                },
                || false,
            )
            .unwrap();
        assert_eq!(reply["applied"], false, "{at} {zone:?}");
    }
    assert!(schedule::page(&h, None).unwrap().is_empty());
    let create = || ReminderRequest::Defer {
        note: "deliver".into(),
        at: "2100-03-14T03:30".into(),
        time_zone: None,
    };
    let checks = std::cell::Cell::new(0);
    assert!(
        turn.run(&h, create(), || {
            checks.set(checks.get() + 1);
            checks.get() >= 2
        })
        .is_err()
    );
    assert!(schedule::page(&h, None).unwrap().is_empty());
    assert_eq!(turn.run(&h, create(), || false).unwrap()["applied"], true);
    assert_eq!(turn.run(&h, create(), || false).unwrap()["applied"], false);
    let plan = schedule::load(&h, &turn.input).unwrap();
    assert_eq!(plan.plan.time_zone, "America/New_York");
    assert_eq!(plan.revision, 1);
}
