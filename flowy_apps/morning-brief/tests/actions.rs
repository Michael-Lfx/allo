use serde_json::Value;

#[test]
fn the_application_offers_history_before_any_generation() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../app.yaml");
    let contents =
        std::fs::read_to_string(path).expect("history action missing");
    let app: Value = serde_json::from_str(&contents).unwrap();
    assert_eq!(app["id"], "morning-brief");
    let actions = app["actions"].as_array().unwrap();
    assert!(
        actions
            .iter()
            .any(|a| a["name"] == "morning-brief:history"
                && a["effect"] == "read")
    );
}

use flowy_morning_brief::{Records, actions, history};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default)]
struct Rows(RefCell<BTreeMap<String, String>>);

impl Records for Rows {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.0.borrow().get(key).cloned())
    }
    fn put(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.borrow_mut().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn list(
        &self,
        prefix: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, String)>, String> {
        Ok(self
            .0
            .borrow()
            .iter()
            .rev()
            .filter(|(k, _)| {
                k.starts_with(prefix) && before.is_none_or(|v| k.as_str() < v)
            })
            .take(limit)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }
}

#[test]
fn manifest_and_installed_actions_match_and_disabled_views_cannot_read() {
    let declared: Value =
        serde_json::from_str(include_str!("../app.yaml")).unwrap();
    assert_eq!(declared["actions"], serde_json::json!(actions(true)));
    let rows = Rows::default();
    for _ in 0..2 {
        let page = history(&rows, true, None).unwrap();
        assert!(page.items.is_empty() && page.next_cursor.is_none());
    }
    assert!(rows.0.borrow().is_empty());
    assert!(actions(false).is_empty());
    assert!(history(&rows, false, None).is_err());
    rows.put("schema", "2").unwrap();
    assert!(history(&rows, true, None).is_err());
    assert_eq!(rows.get("schema").unwrap().as_deref(), Some("2"));
}

#[test]
fn authorized_callers_can_discover_the_real_generation_action() {
    assert!(
        actions(true)
            .iter()
            .any(|a| a.name == "morning-brief:generate" && a.effect == "write")
    );
    assert!(actions(false).is_empty());
}

#[test]
fn a_history_record_without_sources_is_never_a_success() {
    let rows = Rows::default();
    rows.put("schema", "1").unwrap();
    rows.put("history/item",&serde_json::json!({
        "period":"2026-12-20","text":"untrusted","sources":[],"messageId":"notice"
    }).to_string()).unwrap();
    assert!(history(&rows, true, None).is_err());
}

fn source(task: &str, prompt: &str) -> flowy_morning_brief::Source {
    flowy_morning_brief::Source {
        task_id: task.to_owned(),
        revision: 2,
        wait_id: format!("question-{task}"),
        prompt: prompt.to_owned(),
    }
}

#[test]
fn the_generated_summary_requires_visible_open_questions_and_a_complete_order()
{
    use flowy_morning_brief::generate;
    let a = source("one", "确认会议日期");
    let b = source("two", "补充报价单");
    let visible = [a.clone(), b.clone()];
    let order = ["two".to_owned(), "one".to_owned()];
    let brief = generate(true, &visible, &order).unwrap();
    assert_eq!(brief.sources, [b, a]);
    assert_eq!(
        brief.text,
        "今天有 2 项需要你处理\n1. 补充报价单\n2. 确认会议日期"
    );
    assert!(generate(false, &visible, &order).is_err());
    assert!(generate(true, &visible, &["two".into(), "other".into()]).is_err());
    assert!(generate(true, &visible, &["one".into(), "one".into()]).is_err());
    assert!(generate(true, &visible[..1], &order).is_err());
    assert!(generate(true, &[], &[]).is_err());
}

#[test]
fn a_lost_reply_does_not_start_a_second_work_for_the_same_operation() {
    let rows = Rows::default();
    let visible = [source("one", "选择开会时间")];
    let grant = owner("first");
    let mut starts = 0;
    let mut invoke = |id: &str| {
        let op = manual(id);
        match begin(&rows, &op, &grant, &visible).unwrap() {
            Step::Start(input) => {
                assert_eq!(input.operation, format!("manual/{id}"));
                starts += 1;
                finish(&rows, &op, &grant, &visible, complete()).unwrap()
            }
            Step::Known(saved) => saved,
            Step::Lookup(_) => panic!("completed work should not be running"),
        }
    };
    let original = invoke("first");
    assert!(matches!(original, State::Ready(_)));
    assert_eq!(invoke("first"), original);
    assert_eq!(invoke("second"), original);
    assert_eq!(starts, 2);
    assert!(history(&rows, true, None).unwrap().items.is_empty());
}

use flowy_morning_brief::run::{
    Grant, Operation, Silence, State, Step, WorkResult, before_publish, begin,
    finish, published,
};

fn manual(id: &str) -> Operation {
    Operation::Manual {
        input_id: id.into(),
        day: "2026-12-20".into(),
    }
}
fn daily(day: &str) -> Operation {
    Operation::Daily {
        schedule_id: "plan".into(),
        day: day.into(),
    }
}
fn owner(id: &str) -> Grant {
    Grant {
        owner: id.into(),
        generation: "g".into(),
    }
}
fn complete() -> WorkResult {
    WorkResult::Complete {
        task_id: "work".into(),
        revision: 1,
        order: vec!["one".into()],
    }
}

#[test]
fn an_unknown_dispatch_never_moves_to_a_new_account_or_generation() {
    let rows = Rows::default();
    let visible = [source("one", "确认日期")];
    let first = owner("alice");
    let other = owner("bob");
    let previous = daily("2026-12-20");
    let launch = begin(&rows, &previous, &first, &visible).unwrap();
    let Step::Start(original) = launch else {
        panic!()
    };
    assert_eq!(
        begin(&rows, &previous, &first, &visible).unwrap(),
        Step::Lookup(original)
    );
    for grant in [
        &other,
        &Grant {
            generation: "reopened".into(),
            ..first.clone()
        },
    ] {
        assert_eq!(
            begin(&rows, &previous, grant, &visible).unwrap(),
            Step::Known(State::Pending)
        );
        assert_eq!(
            finish(&rows, &previous, grant, &visible, complete()).unwrap(),
            State::Pending
        );
    }
    assert!(
        matches!(begin(&rows,&daily("2026-12-21"),&other,&visible).unwrap(),Step::Start(input) if input.grant==other)
    );
    assert!(history(&rows, true, None).unwrap().items.is_empty());
}

#[test]
fn handled_and_already_told_questions_do_not_generate_another_notice() {
    let rows = Rows::default();
    let who = owner("alice");
    let visible = [source("one", "确认日期")];
    let op = daily("2026-12-20");
    assert!(matches!(
        begin(&rows, &op, &who, &visible).unwrap(),
        Step::Start(_)
    ));
    assert_eq!(
        finish(&rows, &op, &who, &[], complete()).unwrap(),
        State::Silent(Silence::SourcesChanged)
    );
    let later = daily("2026-12-21");
    begin(&rows, &later, &who, &visible).unwrap();
    finish(&rows, &later, &who, &visible, complete()).unwrap();

    let manual = manual("manual");
    begin(&rows, &manual, &who, &visible).unwrap();
    let State::Ready(draft) =
        finish(&rows, &manual, &who, &visible, complete()).unwrap()
    else {
        panic!()
    };
    assert!(published(&rows, &manual, &who, "notice", "unrelated").is_err());
    for _ in 0..2 {
        assert!(matches!(
            published(&rows, &manual, &who, "notice", &draft.text).unwrap(),
            State::Published(_)
        ));
    }
    assert_eq!(
        before_publish(&rows, &later, &who, &visible).unwrap(),
        State::Silent(Silence::SourcesChanged)
    );
    assert_eq!(
        begin(&rows, &daily("2026-12-22"), &who, &visible).unwrap(),
        Step::Known(State::Silent(Silence::NoNewSources))
    );
    let page = history(&rows, true, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].sources, visible);
    assert_eq!(page.items[0].message_id, "notice");
}

#[test]
fn a_failed_generation_never_becomes_a_silent_success() {
    let rows = Rows::default();
    let who = owner("alice");
    let visible = [source("one", "确认日期")];
    let op = manual("manual");
    begin(&rows, &op, &who, &visible).unwrap();
    assert_eq!(
        finish(&rows, &op, &who, &visible, WorkResult::Failed).unwrap(),
        State::Failed
    );
    assert_eq!(
        begin(&rows, &op, &who, &visible).unwrap(),
        Step::Known(State::Failed)
    );
    assert!(history(&rows, true, None).unwrap().items.is_empty());
}

#[test]
fn only_the_paying_owner_can_recover_a_published_work_from_the_original_operation()
 {
    let rows = Rows::default();
    let grant = owner("alice");
    let op = daily("2026-12-20");
    let original = [source("one", "确认日期")];
    let lookup = |op: &Operation, who: &str| {
        flowy_morning_brief::run::published_work(&rows, op, who).unwrap()
    };
    assert_eq!(lookup(&op, "alice"), None);
    begin(&rows, &op, &grant, &original).unwrap();
    assert_eq!(lookup(&op, "alice"), None);
    let State::Ready(brief) =
        finish(&rows, &op, &grant, &original, complete()).unwrap()
    else {
        panic!()
    };
    let unposted = lookup(&op, "alice");
    published(&rows, &op, &grant, "notice", &brief.text).unwrap();
    let saved = rows.0.borrow().clone();
    let actual = lookup(&op, "alice");
    let wrong = lookup(&op, "bob");
    assert_eq!(rows.0.borrow().clone(), saved);
    assert_eq!(lookup(&daily("2026-12-21"), "alice"), None);
    assert_eq!(actual, Some(("work".into(), 1)));
    assert_eq!((unposted, wrong), (None, None));
    let page = history(&rows, true, None).unwrap();
    assert!(!serde_json::to_string(&page).unwrap().contains("work"));
    rows.0.borrow_mut().remove("history/notice");
    assert_eq!(lookup(&op, "alice"), None);
}
