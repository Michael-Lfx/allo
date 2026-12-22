//! Resolve explicit retries from persisted user inputs, never from a path in model text.
use std::path::Path;

use flowy_agent_core::{
    AttachmentReference, Engine, MessageSource, Role, SessionRecord,
    SubmissionOutcome,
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
    select(
        root,
        parent,
        index,
        &target,
        request,
        &engine.child_sessions(&parent.id),
    )
}

// A model-written brief is neither an attachment identifier nor a retry grant.
// Without an explicit Worker, only the immediately preceding user turn qualifies.
fn select(
    root: &Path,
    parent: &SessionRecord,
    index: usize,
    target: &flowy_agent_core::OutboundContextScope,
    request: &super::DispatchWorkRequest,
    children: &[SessionRecord],
) -> Result<Vec<AttachmentReference>, &'static str> {
    let worker_id = request.target_work_id.as_deref();
    let history = parent.messages[..index]
        .iter()
        .rev()
        .filter(|m| m.role == Role::User && m.source == MessageSource::User);
    let previous = history.clone().next();
    let mut candidates = children.iter().filter_map(|child| {
        if worker_id.is_some_and(|id| id != child.id)
            || !space_state::session_record_matches_scope(child, target)
        {
            return None;
        }
        let id = crate::handle::work::latest_session_submission_id(child)?;
        if !matches!(
            child.submission_outcomes.get(&id),
            Some(SubmissionOutcome::Failed { .. })
        ) {
            return None;
        }
        let attr = child.submission_attributions.get(&id)?;
        let origin = attr.origin_message_id.as_deref()?;
        if attr.router_session_id.as_deref() != Some(&parent.id) {
            return None;
        }
        let source = if worker_id.is_some() {
            history.clone().find(|m| m.id == origin)?
        } else {
            previous.filter(|m| m.id == origin)?
        };
        if space_state::message_recorded_scope_mismatch(parent, origin, target)
        {
            return None;
        }
        let submission = child
            .messages
            .iter()
            .find(|m| m.id == id)?
            .submission
            .as_ref()?;
        Some((source, submission))
    });
    let Some((source, submission)) = candidates.next() else {
        return Ok(Vec::new());
    };
    if candidates.any(|(_, other)| {
        !submission.attachments.is_empty() || !other.attachments.is_empty()
    }) {
        return Err("RETRY_TARGET_AMBIGUOUS");
    }
    if submission.attachments.is_empty() {
        return Ok(Vec::new());
    }
    let original = source.submission.as_ref().ok_or(UNAVAILABLE)?;
    let mut selected = Vec::new();
    for file in &submission.attachments {
        if !names_file(&request.brief, &file.display_name) {
            continue;
        }
        if !original.attachments.contains(file) {
            return Err(UNAVAILABLE);
        }
        add_unique(&mut selected, file)?;
    }
    if selected.is_empty() {
        return Err(UNAVAILABLE);
    }
    let input = flowy_agent_core::PromptSubmission {
        attachments: selected,
        ..Default::default()
    };
    let allowed = AuthorizedReadAttachments::from_submission(
        root,
        &parent.id,
        Some(&input),
    );
    if input
        .attachments
        .iter()
        .any(|file| !allowed.permits_normalized_path(&file.path))
    {
        return Err(UNAVAILABLE);
    }
    Ok(input.attachments)
}

// Only narrow an already bound set. Han text commonly touches the filename,
// while an ASCII suffix or another extension continues the filename.
fn names_file(brief: &str, name: &str) -> bool {
    let joins = |ch: char| {
        (ch.is_alphanumeric() && !matches!(ch, '\u{3400}'..='\u{9fff}'))
            || matches!(ch, '_' | '-')
    };
    !name.trim().is_empty()
        && brief.match_indices(name).any(|(at, _)| {
            let before = &brief[..at];
            let after = &brief[at + name.len()..];
            !before.ends_with(joins)
                && !before.ends_with('.')
                && !after.starts_with(joins)
                && !after
                    .strip_prefix('.')
                    .is_some_and(|rest| rest.starts_with(joins))
        })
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
        // Persisted attachments use long paths even when Windows TEMP is an 8.3 alias.
        let root = crate::local_path::strip_verbatim_prefix(
            &flowy_core::fs::canonicalize(dir.path()).unwrap(),
        );
        let name = "2025销售数据分析报表_副本.xlsx";
        let path = root.join(name);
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
        let other_file = super::AttachmentReference {
            path: root.join("other.xlsx"),
            display_name: "other.xlsx".into(),
            ..file.clone()
        };
        flowy_core::fs::write(&other_file.path, b"data").unwrap();
        let mut prior = message("other", "你好");
        prior
            .submission
            .as_mut()
            .unwrap()
            .attachments
            .push(other_file.clone());
        let mut worker = original.clone();
        worker.id = "worker-sub".into();
        let mut parent = SessionRecord {
            id: "router".into(),
            messages: vec![prior, original],
            ..Default::default()
        };
        let mut child = SessionRecord {
            id: "worker".into(),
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
        child.submission_outcomes.insert(
            "worker-sub".into(),
            super::SubmissionOutcome::Failed {
                message: "failed".into(),
            },
        );
        let request =
            |brief: String, target_work_id| super::super::DispatchWorkRequest {
                brief,
                target_work_id,
                ..Default::default()
            };
        let run = |p: &SessionRecord, c: &SessionRecord, brief: String| {
            select(
                &root,
                p,
                2,
                &scope,
                &request(brief, None),
                std::slice::from_ref(c),
            )
        };
        for text in [
            format!("读取{name}并汇总"),
            format!("Read {name}."),
            format!("读取《{name}》"),
        ] {
            assert_eq!(run(&parent, &child, text).unwrap(), vec![file.clone()]);
        }
        for text in [
            format!("other-{name}"),
            format!("{name}.bak"),
            "unrelated.xlsx".into(),
        ] {
            assert_eq!(run(&parent, &child, text), Err(super::UNAVAILABLE));
        }
        let mut multiple = child.clone();
        let mut multiple_parent = parent.clone();
        for msg in [&mut multiple.messages[0], &mut multiple_parent.messages[1]]
        {
            msg.submission
                .as_mut()
                .unwrap()
                .attachments
                .push(other_file.clone());
        }
        assert_eq!(
            run(&multiple_parent, &multiple, "读取other.xlsx并汇总".into())
                .unwrap(),
            vec![other_file.clone()]
        );
        assert_eq!(
            run(&parent, &multiple, "Read other.xlsx.".into()),
            Err(super::UNAVAILABLE)
        );
        let mut other = child.clone();
        other.id = "other-worker".into();
        let both = |other: &SessionRecord, id: Option<&str>| {
            select(
                &root,
                &parent,
                2,
                &scope,
                &request(format!("{name} other.xlsx"), id.map(str::to_owned)),
                &[other.clone(), child.clone()],
            )
        };
        assert_eq!(both(&other, None), Err("RETRY_TARGET_AMBIGUOUS"));
        assert_eq!(both(&other, Some("worker")).unwrap(), vec![file.clone()]);
        other
            .submission_attributions
            .get_mut("worker-sub")
            .unwrap()
            .origin_message_id = Some("other".into());
        other.messages[0].submission.as_mut().unwrap().attachments =
            vec![other_file.clone()];
        assert_eq!(
            both(&other, Some("other-worker")).unwrap(),
            vec![other_file]
        );
        assert_eq!(both(&other, None).unwrap(), vec![file.clone()]);
        assert_eq!(run(&parent, &other, name.into()), Ok(Vec::new()));
        other.messages.push(message("submission-new", "new"));
        other.submission_outcomes.insert(
            "submission-new".into(),
            super::SubmissionOutcome::Completed,
        );
        assert_eq!(both(&other, Some("other-worker")), Ok(Vec::new()));
        let mut duplicate = file.clone();
        duplicate.path = root.join("other").join(name);
        assert_eq!(
            super::add_unique(&mut vec![file], &duplicate),
            Err(super::UNAVAILABLE)
        );
        child.origin = SessionOrigin::Project {
            project_id: Some("other".into()),
        };
        assert_eq!(run(&parent, &child, name.into()), Ok(Vec::new()));
        child.origin = SessionOrigin::Home;
        parent
            .turn_context_scopes
            .insert("origin".into(), "other".into());
        assert_eq!(run(&parent, &child, name.into()), Ok(Vec::new()));
        parent.turn_context_scopes.clear();
        flowy_core::fs::remove_file(&path).unwrap();
        assert_eq!(run(&parent, &child, name.into()), Err(super::UNAVAILABLE));
    }
}
