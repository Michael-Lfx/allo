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

pub(super) fn select(t: &mut Task, mut report: String) -> String {
    if t.chat_reply.is_some() || !report.contains(PREFIX) {
        return report;
    }
    let mut selected = None;
    for file in &t.staged {
        if file.task != t.id || file.revision != t.revision {
            continue;
        }
        let (_, markdown) = link(file);
        if report.contains(&markdown) {
            if selected.is_some() {
                return "Multiple copies selected for one delivery.".into();
            }
            selected = Some(file.id.clone());
            report = report.replace(&markdown, &file.name);
        }
    }
    if selected.is_none() || report.contains(PREFIX) {
        t.staged.clear();
        return "The selected copy does not belong to the current task revision.".into();
    }
    t.needs_selection = false;
    t.staged.retain(|f| Some(&f.id) == selected.as_ref());
    report
}
