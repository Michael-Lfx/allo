//! A chat link names one immutable copy. It is resolved here into an IPC
//! attachment, never used as a host path or sent as a desktop HTTP URL.
use super::{Asset, Task};
const PREFIX: &str = "/api/assets/";

pub(super) fn link(asset: &Asset) -> (String, String) {
    let url = format!("{PREFIX}{}", asset.id);
    let mut label = String::new();
    for ch in asset.name.chars() {
        if matches!(ch, '\\' | '[' | ']') {
            label.push('\\');
        }
        label.push(ch);
    }
    let markdown = format!("[{label}]({url})");
    (url, markdown)
}

// A tool receipt authorizes a copy. The prose can name it more than once,
// with any caption, but cannot create a new capability or redirect one.
fn resolve<'a>(
    task: &'a Task,
    report: &str,
) -> Result<(&'a Asset, String), &'static str> {
    use regex::Regex;
    use std::sync::LazyLock;

    static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:!?\[(?:\\.|[^\[\]\\\r\n])*\]\(\s*(?:<(/api/assets/[a-zA-Z0-9-]+)>|(/api/assets/[a-zA-Z0-9-]+))\s*\)",
            r"|<(/api/assets/[a-zA-Z0-9-]+)>|(/api/assets/[a-zA-Z0-9-]+))"
        )).expect("static output link pattern")
    });
    const UNKNOWN: &str =
        "Use the link returned by show_file for a file in this task revision.";
    const MULTIPLE: &str = "Select a single final file, not several copies.";
    let mut selected: Option<&Asset> = None;
    let mut summary = String::new();
    let mut end = 0;
    for captures in REFERENCE.captures_iter(report) {
        let span = captures.get(0).ok_or(UNKNOWN)?;
        let before = &report[end..span.start()];
        if before.contains(PREFIX) {
            return Err(UNKNOWN);
        }
        let target = captures.iter().skip(1).flatten().next().ok_or(UNKNOWN)?;
        // A caption containing a second address is not an unambiguous reference.
        if report[span.start()..target.start()].contains(PREFIX) {
            return Err(MULTIPLE);
        }
        if captures.get(4).is_some() {
            let left = report[..span.start()].chars().next_back();
            let right = report[span.end()..].chars().next();
            if left.is_some_and(|c| {
                !c.is_whitespace() && !"(`：，。“「【".contains(c)
            }) || right.is_some_and(|c| {
                !c.is_whitespace() && !")`。，、；！？”」】".contains(c)
            }) {
                return Err(UNKNOWN);
            }
        }
        let id = target.as_str().strip_prefix(PREFIX).ok_or(UNKNOWN)?;
        let file = task
            .staged
            .iter()
            .find(|a| {
                a.id == id && a.task == task.id && a.revision == task.revision
            })
            .ok_or(UNKNOWN)?;
        if selected.is_some_and(|prior| prior != file) {
            return Err(MULTIPLE);
        }
        selected = Some(file);
        summary.push_str(before);
        let prefix = &report[span.start()..target.start()];
        if let Some((label, _)) = prefix.rsplit_once("](") {
            let caption = label.trim_start_matches('!').trim_start_matches('[');
            if !caption.is_empty() && span.as_str() != link(file).1 {
                summary.push_str(caption);
                summary.push_str(" — ");
            }
        }
        summary.push_str(&file.name);
        end = span.end();
    }
    if report[end..].contains(PREFIX) {
        return Err(UNKNOWN);
    }
    summary.push_str(&report[end..]);
    Ok((selected.ok_or(UNKNOWN)?, summary))
}

pub(super) fn select(t: &mut Task, report: String) -> String {
    t.repair_sources.clear();
    if t.chat_reply.is_some() || !report.contains(PREFIX) {
        return report;
    }
    match resolve(t, &report) {
        Ok((file, summary)) => {
            let copy = file.clone();
            t.staged = vec![copy];
            t.needs_selection = false;
            summary
        }
        Err(reason) => {
            t.repair_sources = std::mem::take(&mut t.staged);
            t.needs_selection = true;
            reason.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Task {
        let mut t = Task::first("commission", "output", "prepare report");
        t.staged.push(Asset {
            id: uuid::Uuid::now_v7().to_string(),
            task: t.id.clone(),
            revision: t.revision,
            name: "data[1].md".into(),
            sha256: String::new(),
        });
        t
    }

    #[test]
    fn delivery_uses_the_output_identity_not_the_caption() {
        let t = fixture();
        let (url, original) = link(&t.staged[0]);
        for text in [
            original.clone(),
            format!("[下载]({url})"),
            format!("[下载](<{url}>)"),
            format!("完成：{url}。"),
            format!("{original} {url}"),
            format!("![]({url})"),
        ] {
            let mut task = t.clone();
            let summary = select(&mut task, text.clone());
            assert_eq!(task.staged, t.staged, "{text}");
            assert!(!task.needs_selection && summary.contains("data[1].md"));
            assert!(!summary.contains(PREFIX));
        }
    }

    #[test]
    fn rejected_reference_keeps_private_work_only_for_same_task_repair() {
        let mut t = fixture();
        let id = t.staged[0].id.clone();
        let caption = "the date still needs confirmation";
        let summary = select(&mut t, format!("[{caption}]({PREFIX}{id})"));
        assert!(summary.contains(caption));
        select(&mut t, format!("stale {PREFIX}not-current"));
        assert!(t.staged.is_empty() && t.needs_selection);
        t.advance_review();
        assert!(t.staged.is_empty() && t.revision_base.is_none());
        assert_eq!(t.repair_sources[0].id, id);
        assert!(!serde_json::to_string(&t).unwrap().contains(&id));
        t.advance_revision();
        assert!(t.repair_sources.is_empty());
    }

    #[test]
    fn delivery_never_rebinds_mixed_stale_or_unscoped_links() {
        let t = fixture();
        let (url, md) = link(&t.staged[0]);
        for bad in [
            format!("https://elsewhere.example{url}"),
            format!("{md} /api/assets/other"),
            format!("{url}/x"),
            format!("{url}?other"),
            format!("{url}.old"),
            format!("{url}#frag"),
        ] {
            let mut task = t.clone();
            select(&mut task, bad.clone());
            assert!(task.staged.is_empty(), "{bad}");
        }
        for change_task in [false, true] {
            let mut task = t.clone();
            if change_task {
                task.id.push('x')
            } else {
                task.revision += 1
            }
            select(&mut task, md.clone());
            assert!(task.staged.is_empty());
        }
        let mut task = t.clone();
        let mut other = t.staged[0].clone();
        other.id = uuid::Uuid::now_v7().to_string();
        let other_url = link(&other).0;
        task.staged.push(other);
        task.needs_selection = true;
        let mut ambiguous = task.clone();
        select(&mut ambiguous, format!("{md} {other_url}"));
        assert_ne!(ambiguous.staged.len(), 1);
        select(&mut task, format!("[chosen]({url})"));
        assert_eq!(task.staged, t.staged);
        assert!(!task.needs_selection);
    }
}
