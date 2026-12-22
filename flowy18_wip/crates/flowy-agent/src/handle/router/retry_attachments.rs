//! Resolve explicit retries from persisted user inputs, never from a path in model text.
use std::path::Path;

use flowy_agent_core::{
    AttachmentReference, Engine, MessageSource, Role, SessionRecord,
};

use super::{ownership_guard::EffectiveDispatchScope, space_state};
use crate::handle::guards::AuthorizedReadAttachments;

const UNAVAILABLE: &str = "RETRY_ATTACHMENT_UNAVAILABLE";

fn retry_request(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let request = lower
        .strip_prefix("请")
        .or_else(|| lower.strip_prefix("帮我"))
        .or_else(|| lower.strip_prefix("please "))
        .unwrap_or(&lower)
        .trim_start();
    request.starts_with("重试")
        || request.starts_with("重試")
        || request.starts_with("重新执行")
        || request.starts_with("重新執行")
        || matches!(request.split_whitespace().next(), Some("retry" | "rerun"))
}

pub(super) fn recover(
    root: &Path,
    engine: &Engine,
    parent: &SessionRecord,
    origin: &str,
    scope: &EffectiveDispatchScope,
    request: &super::DispatchWorkRequest,
) -> Result<Vec<AttachmentReference>, &'static str> {
    let Some(index) = parent.messages.iter().position(|m| m.id == origin)
    else {
        return Ok(Vec::new());
    };
    let current = &parent.messages[index];
    if current.role != Role::User
        || current.source != MessageSource::User
        || !current.submission.as_ref().is_some_and(|s| {
            s.attachments.is_empty()
                && s.references.is_empty()
                && s.quote.is_none()
                && retry_request(&s.text)
        })
    {
        return Ok(Vec::new());
    }
    let target = space_state::outbound_scope_for_origin(
        &scope.origin,
        scope.workspace.as_ref().map(|ws| ws.root.as_path()),
    );
    let mut children = engine.child_sessions(&parent.id);
    if let Some(id) = &request.target_work_id {
        children.retain(|child| &child.id == id);
    }
    select(root, parent, index, &target, &request.brief, &children)
}

// A suffix of another attachment name must not authorize that attachment.
fn names_file(brief: &str, name: &str) -> bool {
    let joins_name =
        |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.');
    !name.trim().is_empty()
        && brief.match_indices(name).any(|(at, _)| {
            !brief[..at].ends_with(joins_name)
                && !brief[at + name.len()..].starts_with(joins_name)
        })
}

fn select(
    root: &Path,
    parent: &SessionRecord,
    index: usize,
    target: &flowy_agent_core::OutboundContextScope,
    brief: &str,
    children: &[SessionRecord],
) -> Result<Vec<AttachmentReference>, &'static str> {
    let mut selected = Vec::new();
    for msg in parent.messages[..index].iter().rev() {
        if msg.role != Role::User || msg.source != MessageSource::User {
            continue;
        }
        let Some(sub) = msg.submission.as_ref() else {
            continue;
        };
        for file in &sub.attachments {
            if !names_file(brief, &file.display_name) {
                continue;
            }
            // Old Router histories can lack a turn scope. Require the original
            // attributed Worker and the same structured attachment in that case too.
            let bound = children.iter().any(|child| {
                space_state::session_record_matches_scope(child, target)
                    && child.messages.iter().any(|m| {
                        child.submission_attributions.get(&m.id).is_some_and(
                            |a| {
                                a.router_session_id.as_deref()
                                    == Some(&parent.id)
                                    && a.origin_message_id.as_deref()
                                        == Some(&msg.id)
                            },
                        ) && m
                            .submission
                            .as_ref()
                            .is_some_and(|s| s.attachments.contains(file))
                    })
            });
            if !bound
                || space_state::message_recorded_scope_mismatch(
                    parent, &msg.id, target,
                )
            {
                continue;
            }
            let input = flowy_agent_core::PromptSubmission {
                attachments: vec![file.clone()],
                ..Default::default()
            };
            let allowed = AuthorizedReadAttachments::from_submission(
                root,
                &parent.id,
                Some(&input),
            );
            if !allowed.permits_normalized_path(&file.path) {
                return Err(UNAVAILABLE);
            }
            add_unique(&mut selected, file)?;
        }
    }
    Ok(selected)
}

fn add_unique(
    selected: &mut Vec<AttachmentReference>,
    file: &AttachmentReference,
) -> Result<(), &'static str> {
    if let Some(previous) = selected
        .iter()
        .find(|f| f.display_name == file.display_name)
    {
        if previous.path != file.path {
            return Err(UNAVAILABLE);
        }
    } else {
        selected.push(file.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{retry_request, select, space_state};
    use flowy_agent_core::{
        Message, MessageSource, PromptSubmission, Role, SessionOrigin,
        SessionRecord, SubmissionAttribution,
    };

    fn message(id: &str, text: &str) -> Message {
        Message {
            id: id.into(),
            role: Role::User,
            source: MessageSource::User,
            content: Vec::new(),
            display_text: None,
            turn_id: None,
            dispatch_receipt_id: None,
            submission: Some(PromptSubmission {
                text: text.into(),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn retry_restores_only_the_bound_file_in_the_same_scope() {
        assert!(retry_request("重试销售报表任务"));
        assert!(!retry_request("不要重试"));
        let dir = tempfile::tempdir().unwrap();
        let name = "2025销售数据分析报表_副本.xlsx";
        let path = dir.path().join(name);
        flowy_core::fs::write(&path, b"data").unwrap();
        let file = super::AttachmentReference {
            path: path.clone(),
            mime: "application/octet-stream".into(),
            display_name: name.into(),
            byte_len: 4,
            staged: false,
        };
        let mut original = message("origin", "读一下");
        original
            .submission
            .as_mut()
            .unwrap()
            .attachments
            .push(file.clone());
        let mut worker = original.clone();
        worker.id = "worker-sub".into();
        let mut parent = SessionRecord {
            id: "router".into(),
            messages: vec![original, message("other", "你好")],
            ..Default::default()
        };
        let mut child = SessionRecord {
            origin: SessionOrigin::Home,
            messages: vec![worker],
            ..Default::default()
        };
        child.submission_attributions.insert(
            "worker-sub".into(),
            SubmissionAttribution {
                router_session_id: Some("router".into()),
                origin_message_id: Some("origin".into()),
                ..Default::default()
            },
        );
        let scope =
            space_state::outbound_scope_for_origin(&SessionOrigin::Home, None);
        let run = |p: &SessionRecord, c: &SessionRecord, brief: &str| {
            select(dir.path(), p, 2, &scope, brief, std::slice::from_ref(c))
        };
        assert_eq!(
            run(&parent, &child, &format!("读取《{name}》")).unwrap(),
            vec![file.clone()]
        );
        assert!(
            run(&parent, &child, &format!("other-{name}"))
                .unwrap()
                .is_empty()
        );
        let mut duplicate = file.clone();
        duplicate.path = dir.path().join("other").join(name);
        assert_eq!(
            super::add_unique(&mut vec![file], &duplicate),
            Err(super::UNAVAILABLE)
        );
        assert!(run(&parent, &child, "unrelated.xlsx").unwrap().is_empty());
        child.origin = SessionOrigin::Project {
            project_id: Some("other".into()),
        };
        assert!(run(&parent, &child, name).unwrap().is_empty());
        child.origin = SessionOrigin::Home;
        parent
            .turn_context_scopes
            .insert("origin".into(), "other".into());
        assert!(run(&parent, &child, name).unwrap().is_empty());
        parent.turn_context_scopes.clear();
        flowy_core::fs::remove_file(&path).unwrap();
        assert_eq!(run(&parent, &child, name), Err(super::UNAVAILABLE));
    }
}
