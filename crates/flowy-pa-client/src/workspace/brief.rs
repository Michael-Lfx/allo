//! The page and authorized application tools share the same operation keys,
//! local facts, and delivery path. A read only inspects the original entry.
use super::{
    calendar::ActiveWork,
    plans::{brief_view, decimal, operation_id, silence},
    *,
};
use crate::due::{self, BriefWork, Operation, SettingsChange};
use flowy_morning_brief::run::{State, Step};
use jiff::{Timestamp, tz::TimeZone};
use serde::Deserialize;

mod usage;

fn preferences(enabled: bool, revision: u64) -> Value {
    json!({"enabled":enabled,"revision":revision.to_string()})
}

fn result(input_id: &str, state: &State) -> Value {
    let (state, brief) = match state {
        State::Published(brief) => ("published", Some(brief_view(brief))),
        State::Pending | State::Ready(_) => ("pending", None),
        State::Failed => ("failed", None),
        State::Silent(reason) => (silence(reason), None),
    };
    json!({"inputId":input_id,"state":state,"brief":brief})
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configure {
    enabled: bool,
    expected_revision: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Generate {
    input_id: String,
    expected_revision: String,
}

fn manual(input_id: &str) -> Result<Operation, Failure> {
    let zone = TimeZone::try_system().map_err(|_| Failure::Unavailable)?;
    let day = zone.to_datetime(Timestamp::now()).date().to_string();
    Ok(Operation::Manual {
        input_id: input_id.into(),
        day,
    })
}

impl Workspace {
    pub(crate) fn brief_settings(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        if body != &json!({}) {
            return Err(Failure::InvalidInput);
        }
        let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        let (enabled, revision) = if let Some(active) = gate.running(epoch)? {
            due::settings(&active.harness).map_err(|_| Failure::Unavailable)?
        } else {
            Self::closed_settings(gate.store.root())?
        };
        Ok(preferences(enabled, revision))
    }

    pub(crate) fn configure_brief(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let Configure {
            enabled,
            expected_revision,
        } = serde_json::from_value(body.clone())
            .map_err(|_| Failure::InvalidInput)?;
        let expected = decimal(&expected_revision)?;
        let running = self.local(gate, epoch)?;
        gate.authorized(epoch)?;
        match due::update_settings(&running.harness, enabled, Some(expected))
            .map_err(|_| Failure::Unconfirmed)?
        {
            SettingsChange::Applied(rev) => Ok(preferences(enabled, rev)),
            SettingsChange::Changed(rev) => Err(Failure::Changed(rev)),
        }
    }

    pub(crate) fn get_brief(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let input_id = operation_id(id(&body["inputId"])?)?;
        // The original key does not depend on today's date or time zone.
        let op = Operation::Manual {
            input_id: input_id.to_owned(),
            day: String::new(),
        };
        let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        let step = if let Some(running) = gate.running(epoch)? {
            let work = ActiveWork {
                gate,
                running: &running,
            };
            let grant = work.current().ok_or(Failure::AuthRequired)?;
            if !due::enabled(&running.harness)
                .map_err(|_| Failure::Unavailable)?
            {
                return Err(Failure::Forbidden);
            }
            let step = due::inspect_step(&running.harness, &op, &grant)
                .map_err(|_| Failure::Unavailable)?;
            if work.current() != Some(grant) {
                return Err(Failure::Forbidden);
            }
            step
        } else {
            if !Self::closed_settings(gate.store.root())?.0 {
                return Err(Failure::Forbidden);
            }
            let account = gate
                .authorized(epoch)?
                .user_id
                .filter(|id| *id > 0)
                .ok_or(Failure::AuthRequired)?;
            let owner = crate::gateway::owner_key(account);
            Harness::read_closed_app(
                gate.store.root(),
                OWNER,
                "morning-brief",
                |tx| due::read_step(tx, &op, &owner),
            )
            .map_err(|_| Failure::Unavailable)?
            .flatten()
        };
        let state = match step {
            Some(Step::Known(state)) => state,
            Some(Step::Lookup(_)) => State::Pending,
            _ => return Err(Failure::NotFound),
        };
        Ok(result(input_id, &state))
    }

    pub(crate) fn generate_brief(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let Generate {
            input_id,
            expected_revision,
        } = serde_json::from_value(body.clone())
            .map_err(|_| Failure::InvalidInput)?;
        let input_id = operation_id(&input_id)?;
        let expected = decimal(&expected_revision)?;
        let running = self.local(gate, epoch)?;
        gate.authorized(epoch)?;
        Handle::current().block_on(running.generate(gate, input_id, expected))
    }
}

// Only a bounded page of original keys is polled by the existing observer.
// The application records, never this in-memory queue, decide what happened.
#[derive(Default)]
pub(super) struct Pending(
    Mutex<std::collections::VecDeque<(due::Grant, Operation)>>,
);

impl Pending {
    fn track(&self, grant: due::Grant, op: Operation) -> Result<(), Failure> {
        let mut pending = self.0.lock().map_err(|_| Failure::Unconfirmed)?;
        let entry = (grant, op);
        if !pending.contains(&entry) {
            pending.push_back(entry);
        }
        Ok(())
    }

    pub(super) async fn check(&self, work: &ActiveWork<'_>) {
        let page = {
            let Ok(mut pending) = self.0.lock() else {
                return;
            };
            let count = pending.len().min(16);
            pending.drain(..count).collect::<Vec<_>>()
        };
        for (grant, op) in page {
            let remaining = match work.current() {
                None => true,
                Some(current) if grant != current => false,
                Some(_) => {
                    let h = &work.running.harness;
                    match due::inspect_step(h, &op, &grant) {
                        Err(_) => true,
                        Ok(step) => {
                            let ready = match step {
                                Some(Step::Lookup(input)) => {
                                    input.grant == grant
                                }
                                Some(Step::Known(State::Ready(_))) => true,
                                _ => false,
                            };
                            ready
                                && matches!(
                                    due::execute(h, work, &grant, &op, || Ok(
                                        true
                                    ))
                                    .await,
                                    Ok(State::Pending) | Err(_)
                                )
                        }
                    }
                }
            };
            if remaining && self.track(grant, op).is_err() {
                eprintln!("Flowy could not check a pending brief");
            }
        }
    }
}

impl Running {
    #[cfg(test)]
    pub(crate) fn recorded_brief(
        &self,
        input: &str,
    ) -> Result<(String, String), String> {
        self.work.publication(&Operation::Manual {
            input_id: input.to_owned(),
            day: String::new(),
        })
    }

    pub(super) async fn generate(
        self: &Arc<Self>,
        gate: &Arc<SessionGate>,
        input_id: &str,
        expected: u64,
    ) -> Result<Value, Failure> {
        let work = ActiveWork {
            gate,
            running: self,
        };
        let grant = work.current().ok_or(Failure::AuthRequired)?;
        let (enabled, revision) =
            due::settings(&self.harness).map_err(|_| Failure::Unavailable)?;
        if !enabled {
            return Err(Failure::Forbidden);
        }
        if revision != expected {
            return Err(Failure::Changed(revision));
        }
        let op = manual(input_id)?;
        let state =
            due::execute(&self.harness, &work, &grant, &op, || Ok(true))
                .await
                .map_err(|_| Failure::Unconfirmed)?;
        if work.current().as_ref() != Some(&grant) {
            return Err(Failure::Unconfirmed);
        }
        if state == State::Pending {
            self.pending.track(grant, op)?;
        }
        Ok(result(input_id, &state))
    }
}
