use super::*;

fn call(id: &str, name: &str, target: &str) -> ChatLine {
    ChatLine::ToolCall {
        name: name.into(),
        target: target.into(),
        call_id: id.into(),
        running: true,
    }
}
fn result(id: &str, text: &str, is_error: bool) -> ChatLine {
    ChatLine::ToolResult {
        call_id: id.into(),
        text: text.into(),
        is_error,
    }
}

#[test]
fn file_counts_use_distinct_targets_not_receipts() {
    let mut rows = Vec::new();
    for (id, path) in [
        ("a", "private/x.csv"),
        ("b", "private/x.csv"),
        ("c", "private/x.csv"),
        ("d", "private/y.csv"),
    ] {
        rows.push(call(id, "read_file", path));
        rows.push(result(id, "private", false));
    }
    rows.push(result("b", "duplicate", false));
    rows.push(call("b", "read_file", "z.csv"));
    let p = Progress::project(&rows, true);
    assert_eq!(p.groups.len(), 1);
    assert_eq!(p.groups[0].calls, 4);
    assert_eq!(p.groups[0].files, ["x.csv", "y.csv"]);
    assert!(!p.owns_action());
}

#[test]
fn parallel_receipts_and_boundaries_keep_their_identity() {
    let rows = [
        call("a", "read_file", "a.csv"),
        call("b", "read_file", "b.csv"),
        result("b", "failure", true),
        result("a", "ok", false),
        call("c", "read_file", "c.csv"),
        result("c", "ok", false),
        ChatLine::Assistant {
            text: "separator".into(),
            message_id: None,
        },
        result("d", "ok", false),
        call("d", "read_file", "d.csv"),
        call("e", "read_file", "e.csv"),
        result("e", "chat.status_waiting_for_user", false),
        call("f", "bash", "private command"),
        call("g", "web_fetch", "private query"),
    ];
    let p = Progress::project(&rows, true);
    assert_eq!(
        p.groups.iter().map(|g| g.state).collect::<Vec<_>>(),
        [
            State::Done,
            State::Failed,
            State::Done,
            State::Done,
            State::Waiting,
            State::Active,
            State::Active
        ]
    );
    assert!(!format!("{p:?}").contains("private"));
    let settled = Progress::project(&rows, false);
    assert!(!settled.owns_action());
    assert_eq!(settled.groups.last().unwrap().state, State::Unknown);
}

#[test]
fn sources_are_structured_deduplicated_and_never_inferred_from_text() {
    let rows = [
        call("a", "web_search", "private"),
        result(
            "a",
            r#"{"status":"parsed","results":[{"url":"https://example.org/a#1","title":"Rail"},{"url":"https://example.org/b"},{"url":"https://example.org/a#2"},{"url":"file:///x"},{"url":"https://example.org/?token=123"},{"url":"https://guest:pass@example.org/"},{"url":"http://127.0.0.1/"}]}"#,
            false,
        ),
        call("b", "web_fetch", ""),
        result(
            "b",
            r#"{"status":"ok","final_url":"https://example.org/a"}"#,
            false,
        ),
        call("c", "web_fetch", ""),
        result(
            "c",
            r#"{"status":"blocked","final_url":"https://example.org/c"}"#,
            false,
        ),
        call("d", "read_file", "x.txt"),
        result("d", "https://example.org/d", false),
    ];
    let p = Progress::project(&rows, false);
    assert_eq!(p.sources.len(), 2);
    assert_eq!(p.sources[0].title.as_deref(), Some("Rail"));
    assert!(p.sources[0].opened);
    assert!(!p.sources[1].opened);
    assert_eq!(p.sources[1].title, None);
    assert_eq!(p.groups[2].state, State::Failed);
}
