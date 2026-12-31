//! Bind one accepted Main input to its original login and application settings.
//! Closing a window only invalidates page requests.
use super::{plans, *};
use crate::due::{self, BriefWork};
use flowy_pa_harness::{ApplicationAction, Applications};
use std::sync::Weak;

impl Workspace {
    pub(crate) fn wire_applications(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        plans::reminders::wire(gate, running)?;
        let gate = Arc::downgrade(gate);
        let binding = Arc::downgrade(running);
        running
            .harness
            .register_applications(Arc::new(move |source| {
                applications(&gate, &binding, source)
            }))
            .map_err(|_| Failure::Unavailable)
    }
}

fn applications(
    gate: &Weak<SessionGate>,
    binding: &Weak<Running>,
    source: &str,
) -> Option<Applications> {
    let live = binding.upgrade()?;
    gate.upgrade()?.background(&live).ok()?;
    let grant = live.work.current()?;
    let (enabled, revision) = due::settings(&live.harness).ok()?;
    let actions = flowy_morning_brief::actions(enabled)
        .iter()
        .map(|action| ApplicationAction {
            name: action.name,
            description: action.description,
            writes: action.effect == "write",
            optional_strings: action.optional_strings,
        })
        .collect();
    let scope = grant.generation.clone();
    let current = {
        let gate = gate.clone();
        let binding = binding.clone();
        move || {
            let (Some(session), Some(running)) =
                (gate.upgrade(), binding.upgrade())
            else {
                return false;
            };
            session.background(&running).is_ok()
                && running.work.current().as_ref() == Some(&grant)
                && due::settings(&running.harness) == Ok((true, revision))
        }
    };
    let gate = gate.clone();
    let binding = binding.clone();
    let input_id = source.to_owned();
    Some(Applications {
        revision,
        actions,
        current: Arc::new(current),
        execute: Arc::new(move |name, args, signal| {
            let gate = gate.upgrade();
            let running = binding.upgrade();
            let scope = scope.clone();
            let input_id = input_id.clone();
            Box::pin(async move {
                let (Some(gate), Some(running)) = (gate, running) else {
                    return Err("application closed".into());
                };
                if signal.is_cancelled()
                    || gate.background(&running).is_err()
                    || due::settings(&running.harness) != Ok((true, revision))
                {
                    return Err("application no longer available".into());
                }
                let value = match name {
                    "morning-brief:history" => {
                        let query = json!({"cursor":args["cursor"]});
                        let before = plans::boundary(&scope, "history", &query)
                            .map_err(|_| "invalid history cursor")?;
                        plans::history(&running, &scope, before)
                    }
                    "morning-brief:generate" if args == json!({}) => {
                        running.generate(&gate, &input_id, revision).await
                    }
                    _ => return Err("unknown action".into()),
                };
                value.map_err(|_| {
                    "application result unconfirmed; do not repeat".into()
                })
            })
        }),
    })
}
