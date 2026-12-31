//! One durable run per user operation or scheduled local date. Every
//! transition runs in a short transaction supplied by the workspace owner.
use super::{Brief, Draft, Records, Source, generate, schema};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub owner: String,
    pub generation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Manual { input_id: String, day: String },
    Daily { schedule_id: String, day: String },
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

impl Operation {
    pub fn key(&self) -> Result<String, String> {
        match self {
            Self::Manual { input_id, .. } if valid_id(input_id) => {
                Ok(format!("manual/{input_id}"))
            }
            Self::Daily { schedule_id, day }
                if valid_id(schedule_id) && valid_id(day) =>
            {
                Ok(format!("daily/{schedule_id}/{day}"))
            }
            _ => Err("invalid operation".into()),
        }
    }
    fn period(&self) -> &str {
        match self {
            Self::Manual { day, .. } | Self::Daily { day, .. } => day,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkInput {
    /// Authority for a single start. The durable operation key and lookups do not change.
    pub schedule_revision: Option<u64>,
    pub operation: String,
    pub grant: Grant,
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkResult {
    Proposed {
        task_id: String,
        revision: u64,
        proposal: String,
    },
    Pending,
    Failed,
    Complete {
        task_id: String,
        revision: u64,
        order: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Silence {
    NoNewSources,
    SourcesChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Pending,
    Failed,
    Silent(Silence),
    Ready(Draft),
    Published(Brief),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Start(WorkInput),
    Lookup(WorkInput),
    Known(State),
}

#[derive(Serialize, Deserialize)]
struct Run {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proposal: Option<String>,
    grant: Grant,
    period: String,
    sources: Vec<Source>,
    work: Option<(String, u64)>,
    state: State,
}

impl Run {
    fn load(rows: &dyn Records, key: &str) -> Result<Option<Self>, String> {
        schema(rows)?;
        rows.get(&format!("op/{key}"))?
            .map(|s| {
                serde_json::from_str(&s)
                    .map_err(|_| "invalid morning brief run".to_owned())
            })
            .transpose()
    }

    fn save(&self, rows: &dyn Records, key: &str) -> Result<(), String> {
        let value = serde_json::to_string(self).map_err(|_| "invalid run")?;
        rows.put(&format!("op/{key}"), &value)
    }

    fn input(&self, key: String) -> WorkInput {
        WorkInput {
            schedule_revision: None,
            operation: key,
            grant: self.grant.clone(),
            sources: self.sources.clone(),
        }
    }
}

fn told(source: &Source) -> Result<String, String> {
    if !valid_id(&source.task_id) || !valid_id(&source.wait_id) {
        return Err("invalid source id".into());
    }
    Ok(format!(
        "told/{}/{}/{}",
        source.task_id, source.revision, source.wait_id
    ))
}

fn current(
    rows: &dyn Records,
    op: &Operation,
    source: &Source,
    visible: &[Source],
) -> Result<bool, String> {
    Ok(visible.contains(source)
        && (matches!(op, Operation::Manual { .. })
            || rows.get(&told(source)?)?.is_none()))
}

/// Read-only preflight. A slow model directory must not claim a period for
/// which no dispatch has been attempted. Only begin can claim it.
pub fn needs_work(
    rows: &dyn Records,
    op: &Operation,
    visible: &[Source],
) -> Result<bool, String> {
    if Run::load(rows, &op.key()?)?.is_some() {
        return Ok(false);
    }
    for source in visible {
        if current(rows, op, source, visible)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn begin(
    rows: &dyn Records,
    op: &Operation,
    grant: &Grant,
    visible: &[Source],
) -> Result<Step, String> {
    if grant.owner.is_empty()
        || grant.generation.is_empty()
        || op.period().is_empty()
    {
        return Err("missing authority or period".into());
    }
    let key = op.key()?;
    if let Some(run) = Run::load(rows, &key)? {
        return Ok(if &run.grant != grant {
            Step::Known(State::Pending)
        } else if run.state == State::Pending {
            Step::Lookup(run.input(key))
        } else {
            Step::Known(run.state)
        });
    }
    let mut sources = vec![];
    for source in visible {
        if current(rows, op, source, visible)? {
            sources.push(source.clone())
        }
    }
    let state = if sources.is_empty() {
        State::Silent(Silence::NoNewSources)
    } else {
        render_check(&sources)?;
        State::Pending
    };
    let run = Run {
        proposal: None,
        period: op.period().into(),
        grant: grant.clone(),
        sources,
        state,
        work: None,
    };
    rows.put("schema", "1")?;
    run.save(rows, &key)?;
    Ok(if run.state == State::Pending {
        Step::Start(run.input(key))
    } else {
        Step::Known(run.state)
    })
}

fn render_check(sources: &[Source]) -> Result<(), String> {
    super::render(sources)?;
    for source in sources {
        told(source)?;
    }
    Ok(())
}

pub fn finish(
    rows: &dyn Records,
    op: &Operation,
    grant: &Grant,
    visible: &[Source],
    result: WorkResult,
) -> Result<State, String> {
    let key = op.key()?;
    let mut run = Run::load(rows, &key)?.ok_or("missing original run")?;
    if &run.grant != grant {
        return Ok(State::Pending);
    }
    if run.state != State::Pending {
        return Ok(run.state);
    }
    match result {
        WorkResult::Pending => return Ok(State::Pending),
        WorkResult::Failed => run.state = State::Failed,
        WorkResult::Proposed {
            task_id,
            revision,
            proposal,
        } => {
            if task_id.is_empty()
                || revision == 0
                || !matches!(op, Operation::Daily { .. })
            {
                return Err("not a scheduled brief".into());
            }
            run.work = Some((task_id, revision));
            run.state = match super::publication::render_proposal(
                &key,
                &run.sources,
                &proposal,
            ) {
                Ok(Some(draft)) => {
                    run.proposal = Some(proposal);
                    State::Ready(draft)
                }
                Ok(None) => State::Silent(Silence::NoNewSources),
                Err(_) => State::Failed,
            };
            invalidate_stale(rows, op, &mut run, visible)?;
        }
        WorkResult::Complete {
            task_id,
            revision,
            order,
        } => {
            if task_id.is_empty() || revision == 0 {
                return Err("missing work reference".into());
            }
            run.work = Some((task_id, revision));
            run.state = match generate(true, &run.sources, &order) {
                Err(_) => State::Failed,
                Ok(draft) => State::Ready(draft),
            };
            invalidate_stale(rows, op, &mut run, visible)?;
        }
    }
    run.save(rows, &key)?;
    Ok(run.state)
}

fn invalidate_stale(
    rows: &dyn Records,
    op: &Operation,
    run: &mut Run,
    visible: &[Source],
) -> Result<(), String> {
    if let State::Ready(draft) = &run.state {
        for source in &draft.sources {
            if !current(rows, op, source, visible)? {
                run.state = State::Silent(Silence::SourcesChanged);
                break;
            }
        }
    }
    Ok(())
}

pub fn before_publish(
    rows: &dyn Records,
    op: &Operation,
    grant: &Grant,
    visible: &[Source],
) -> Result<State, String> {
    let key = op.key()?;
    let mut run = Run::load(rows, &key)?.ok_or("missing original run")?;
    if &run.grant != grant {
        return Ok(State::Pending);
    }
    invalidate_stale(rows, op, &mut run, visible)?;
    if matches!(run.state, State::Silent(_)) {
        run.save(rows, &key)?;
    }
    Ok(run.state)
}

pub fn published(
    rows: &dyn Records,
    op: &Operation,
    grant: &Grant,
    message_id: &str,
    text: &str,
) -> Result<State, String> {
    let key = op.key()?;
    let mut run = Run::load(rows, &key)?.ok_or("missing original run")?;
    // This only records a durable message verified by the host. It cannot
    // create one, dispatch a Work, or transfer a claim to another account.
    if run.grant.owner != grant.owner {
        return Ok(State::Pending);
    }
    if let State::Published(saved) = &run.state {
        return if saved.message_id == message_id && saved.text == text {
            Ok(run.state)
        } else {
            Err("notice conflict".into())
        };
    }
    let State::Ready(draft) = &run.state else {
        return Ok(State::Pending);
    };
    if !valid_id(message_id)
        || draft.text != text
        || !matches_draft(&key, &run, &draft.sources, text)?
    {
        return Err("notice does not match the generated brief".into());
    }
    let brief = Brief {
        period: run.period.clone(),
        message_id: message_id.into(),
        text: draft.text.clone(),
        sources: draft.sources.clone(),
    };
    let code = format!("history/{message_id}");
    let value = serde_json::to_string(&brief).map_err(|_| "invalid brief")?;
    if rows.get(&code)?.is_some_and(|old| old != value) {
        return Err("notice conflict".into());
    }
    rows.put(&code, &value)?;
    if run.proposal.is_some() {
        rows.put(&format!("provenance/{message_id}"), &key)?;
    }
    for source in &brief.sources {
        rows.put(&told(source)?, message_id)?;
    }
    run.state = State::Published(brief);
    run.save(rows, &key)?;
    Ok(run.state)
}

/// Look up the original account's evidence only. A later login by the same
/// owner may inspect a previous attempt but cannot claim it as new work.
pub fn inspect(
    rows: &dyn Records,
    op: &Operation,
    owner: &str,
) -> Result<Option<Step>, String> {
    let key = op.key()?;
    let Some(run) = Run::load(rows, &key)? else {
        return Ok(None);
    };
    Ok(Some(if run.grant.owner != owner {
        Step::Known(State::Pending)
    } else if run.state == State::Pending {
        Step::Lookup(run.input(key))
    } else {
        Step::Known(run.state)
    }))
}

/// Resolve an internal usage reference, never part of a history response.
/// Authorization and the original operation come from the workspace binding.
pub fn published_work(
    rows: &dyn Records,
    op: &Operation,
    owner: &str,
) -> Result<Option<(String, u64)>, String> {
    linked_work(rows, &op.key()?, owner, None)
}

/// A history read starts from the committed publication, never a caller's
/// operation key or a reconstructed date.
pub fn work_for_notice(
    rows: &dyn Records,
    key: &str,
    owner: &str,
    message_id: &str,
    text: &str,
) -> Result<Option<(String, u64)>, String> {
    let mut parts = key.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("manual"), Some(id), None, None) if valid_id(id) => {}
        (Some("daily"), Some(id), Some(day), None)
            if valid_id(id) && valid_id(day) => {}
        _ => return Ok(None),
    }
    linked_work(rows, key, owner, Some((message_id, text)))
}

fn matches_draft(
    key: &str,
    run: &Run,
    sources: &[Source],
    text: &str,
) -> Result<bool, String> {
    if let Some(proposal) = &run.proposal {
        return Ok(key.starts_with("daily/")
            && super::publication::render_proposal(
                key,
                &run.sources,
                proposal,
            )?
            .is_some_and(|d| d.text == text && d.sources == sources));
    }
    Ok(super::render(sources)? == text)
}
pub(super) fn matches_history(
    rows: &dyn Records,
    brief: &Brief,
) -> Result<bool, String> {
    let Some(key) = rows.get(&format!("provenance/{}", brief.message_id))?
    else {
        return Ok(super::render(&brief.sources)? == brief.text);
    };
    let Some(run) = Run::load(rows, &key)? else {
        return Ok(false);
    };
    Ok(matches!(&run.state,State::Published(saved) if saved==brief)
        && run.proposal.is_some()
        && matches_draft(&key, &run, &brief.sources, &brief.text)?)
}

fn linked_work(
    rows: &dyn Records,
    key: &str,
    owner: &str,
    notice: Option<(&str, &str)>,
) -> Result<Option<(String, u64)>, String> {
    let Some(run) = Run::load(rows, key)? else {
        return Ok(None);
    };
    if owner.is_empty() || run.grant.owner != owner {
        return Ok(None);
    }
    let (State::Published(brief), Some((task, revision))) =
        (run.state, run.work)
    else {
        return Ok(None);
    };
    if task.is_empty()
        || revision == 0
        || !valid_id(&brief.message_id)
        || brief.period != run.period
        || (key.starts_with("daily/")
            && key.rsplit('/').next() != Some(brief.period.as_str()))
        || notice.is_some_and(|(id, text)| {
            id != brief.message_id || text != brief.text
        })
    {
        return Ok(None);
    }
    let Some(archived) = rows.get(&format!("history/{}", brief.message_id))?
    else {
        return Ok(None);
    };
    let stored: Brief = serde_json::from_str(&archived)
        .map_err(|_| "invalid published brief")?;
    Ok((stored == brief && matches_history(rows, &brief)?)
        .then_some((task, revision)))
}

#[cfg(test)]
mod proposal_tests {
    use super::*;
    use std::cell::RefCell;
    #[derive(Default)]
    struct Rows(RefCell<std::collections::HashMap<String, String>>);
    impl Records for Rows {
        fn get(&self, k: &str) -> Result<Option<String>, String> {
            Ok(self.0.borrow().get(k).cloned())
        }
        fn put(&self, k: &str, v: &str) -> Result<(), String> {
            self.0.borrow_mut().insert(k.into(), v.into());
            Ok(())
        }
        fn list(
            &self,
            _: &str,
            _: Option<&str>,
            _: usize,
        ) -> Result<Vec<(String, String)>, String> {
            assert!(self.0.borrow().is_empty());
            Ok(vec![])
        }
    }
    #[test]
    fn removed_unselected_question_does_not_silence_selected_item() {
        let op = Operation::Daily {
            schedule_id: "daily".into(),
            day: "2027-01-01".into(),
        };
        let grant = Grant {
            owner: "active".into(),
            generation: "1".into(),
        };
        let rows = Rows::default();
        let src = ["a", "b"].map(|id| Source {
            task_id: id.into(),
            revision: 1,
            wait_id: id.into(),
            prompt: "Confirm?".into(),
        });
        assert!(matches!(
            begin(&rows, &op, &grant, &src).unwrap(),
            Step::Start(_)
        ));
        let choices: serde_json::Value = serde_json::from_str(
            &super::super::publication::candidates(&op.key().unwrap(), &src)
                .unwrap(),
        )
        .unwrap();
        let proposal=serde_json::json!({"items":[{"id":"a","fingerprint":choices[0]["fingerprint"]}],"text":"[pending](item:1)"}).to_string();
        let state = finish(
            &rows,
            &op,
            &grant,
            &src[..1],
            WorkResult::Proposed {
                task_id: "private".into(),
                revision: 1,
                proposal,
            },
        )
        .unwrap();
        assert!(matches!(state, State::Ready(_)), "{state:?}");
        assert_eq!(
            before_publish(&rows, &op, &grant, &[]).unwrap(),
            State::Silent(Silence::SourcesChanged)
        );
    }
}
