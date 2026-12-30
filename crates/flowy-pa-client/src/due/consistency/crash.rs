use super::*;
use schedule::{
    Check, Effect, Mode, Notification, Notifications, Plan, Purpose,
};
use std::{io::Write, process};

const CUT: &str = "FLOWY_PA_TEST_BRIEF_CUT";
const DAY: &str = "2026-12-29";
const PREFIX: &str = "flowy-brief-crash-";

fn stop(cut: &str, work: &Work) -> ! {
    assert_eq!(work.0.load(Ordering::SeqCst), 1);
    println!("cut={cut} work=1");
    std::io::stdout().flush().unwrap();
    process::exit(86)
}

struct Alert<'a>(Option<&'a Work>);
impl Notifications for Alert<'_> {
    fn send(&self, id: &str) -> Result<bool, String> {
        assert!(!id.is_empty());
        stop("notification", self.0.expect("notification replay"))
    }
}

fn operation() -> Operation {
    Operation::Daily {
        schedule_id: "daily".into(),
        day: DAY.into(),
    }
}

fn now() -> Timestamp {
    "2026-12-29T01:15:00Z".parse().unwrap()
}

// A separate process exits without running a single destructor, including
// the transaction guard. Each child is given a new empty test directory.
async fn child(cut: &str) {
    let root = std::env::current_dir().unwrap();
    assert!(
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(PREFIX)
    );
    assert!(root.read_dir().unwrap().next().is_none());
    prepare(&root).await;
    let h = open(&root);
    let plan = Plan {
        id: "daily".into(),
        purpose: Purpose::DailyBrief,
        mode: Mode::Active,
        start_date: DAY.into(),
        time: "09:00".into(),
        time_zone: "Asia/Shanghai".into(),
        grace_seconds: 3600,
        notify: true,
    };
    let saved = schedule::save(&h, plan, 0).unwrap();
    let work = Work::default();
    let grant = work.current().unwrap();
    let op = operation();
    match cut {
        "draft" => {
            let app = h.app_store("morning-brief").unwrap();
            let current = sources(&h).unwrap();
            let Step::Start(input) = app
                .transaction(|tx| run::begin(&Rows(tx), &op, &grant, &current))
                .unwrap()
            else {
                panic!("no initial work")
            };
            let result = work.start(input).await;
            let State::Ready(draft) = app
                .transaction(|tx| {
                    run::finish(&Rows(tx), &op, &grant, &current, result)
                })
                .unwrap()
            else {
                panic!("missing draft")
            };
            app.publish_notice::<()>(
                &op.key().unwrap(),
                &draft.text,
                || Ok(true),
                |tx, id| {
                    let result = run::published(
                        &Rows(tx),
                        &op,
                        &grant,
                        id,
                        &draft.text,
                    )?;
                    assert!(matches!(result, State::Published(_)));
                    stop(cut, &work)
                },
            )
            .unwrap();
        }
        "publication" => {
            let state =
                execute(&h, &work, &grant, &op, || Ok(true)).await.unwrap();
            assert!(matches!(state, State::Published(_)));
            stop(cut, &work);
        }
        "notification" => {
            let since = "2026-12-29T00:00:00Z".parse().unwrap();
            schedule::check(
                &h,
                &work,
                &Alert(Some(&work)),
                &saved,
                now(),
                since,
            )
            .await
            .unwrap();
        }
        _ => panic!("unrecognized test boundary"),
    }
    panic!("missed cut")
}

#[tokio::test]
async fn reopening_at_each_commit_boundary_never_replays_an_effect() {
    if let Ok(cut) = std::env::var(CUT) {
        return child(&cut).await;
    }
    for cut in ["draft", "publication", "notification"] {
        let root = tempfile::Builder::new().prefix(PREFIX).tempdir().unwrap();
        let result = process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "due::consistency::crash::reopening_at_each_commit_boundary_never_replays_an_effect", "--nocapture"])
            .env(CUT, cut)
            .current_dir(root.path())
            .output().unwrap();
        assert_eq!(result.status.code(), Some(86), "{cut} {result:?}");
        assert!(
            String::from_utf8(result.stdout)
                .unwrap()
                .contains(&format!("cut={cut} work=1"))
        );
        let work = Work::default();
        for pass in 0..2 {
            let h = open(root.path());
            let op = operation();
            let plan = schedule::load(&h, "daily").unwrap();
            let state =
                schedule::check(&h, &work, &Alert(None), &plan, now(), now())
                    .await
                    .unwrap();
            let receipt = schedule::load(&h, "daily").unwrap();
            let items = history(&h, &work, None).unwrap().items;
            let snapshot = h.snapshot().unwrap();
            let notices: Vec<_> = snapshot
                .messages
                .iter()
                .filter(|m| m.origin == "notice")
                .collect();
            if cut == "draft" {
                assert_eq!(state, Check::Pending);
                assert_eq!(receipt, plan);
                assert_eq!(receipt.last, None);
                assert!(matches!(
                    inspect_step(&h, &op, &work.current().unwrap()).unwrap(),
                    Some(Step::Known(State::Ready(_)))
                ));
                assert!(items.is_empty() && notices.is_empty());
            } else {
                assert_eq!((items.len(), notices.len()), (1, 1));
                assert_eq!(items[0].message_id, notices[0].id);
                assert_eq!(items[0].text, notices[0].text);
                let effect = Effect::Delivered {
                    message_id: items[0].message_id.clone(),
                    notification: if cut == "publication" {
                        Notification::Skipped
                    } else {
                        Notification::Unknown
                    },
                };
                assert_eq!(receipt.last.as_deref(), Some(DAY));
                assert_eq!(receipt.outcome.as_ref(), Some(&effect));
                assert_eq!(
                    state,
                    if pass == 0 {
                        Check::Recorded(effect)
                    } else {
                        Check::Idle
                    }
                );
            }
            assert_eq!(work.0.load(Ordering::SeqCst), 0);
            eprintln!(
                "cut={cut} reopen={} regenerated=0 resent=0 notices={} receipt={:?}",
                pass + 1,
                notices.len(),
                receipt.outcome
            );
        }
    }
}
