//! Only installed features participate. A skill is checked against the
//! active session on each lookup and has no authority to execute actions.
use super::*;
use crate::due::BriefWork;
use flowy_pa_harness::Skill;

const ROUTINE: Skill = Skill {
    name: "assistant:routine-from-chat",
    owner_type: "app",
    owner_id: "assistant",
    description: "Turn a natural-language request into a reminder or a routine. Ask for missing details and distinguish proposals from active schedules.",
    tools: &[
        "ask_question",
        "defer",
        "search_routine",
        "chat_start",
        "propose_routine",
    ],
    content: include_str!("skills/routine-from-chat.md"),
};
const BRIEF: Skill = Skill {
    name: "morning-brief:brief",
    owner_type: "app",
    owner_id: "morning-brief",
    description: "Read published morning briefs, or request a new brief when explicitly asked.",
    tools: &["list_actions", "read_action", "execute_action"],
    content: include_str!("skills/brief.md"),
};

impl Workspace {
    pub(crate) fn wire_skills(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        let session = Arc::downgrade(gate);
        let active = Arc::downgrade(running);
        running
            .harness
            .register_delegation(Arc::new(move || {
                let (Some(gate), Some(running)) =
                    (session.upgrade(), active.upgrade())
                else {
                    return false;
                };
                gate.background(&running).is_ok()
                    && running.work.current().is_some()
            }))
            .map_err(|_| Failure::Unavailable)?;
        let weak = Arc::downgrade(gate);
        let owner = Arc::downgrade(running);
        running
            .harness
            .register_skills(Arc::new(move |_role| {
                let gate = weak.upgrade()?;
                let running = owner.upgrade()?;
                gate.background(&running).ok()?;
                let mut skills = Vec::new();
                // These installed skills are readable by all five agent roles.
                // Tool permissions still come from the individual role.
                if running.work.reminder_grant().is_some() {
                    skills.push(ROUTINE);
                }
                if running.work.current().is_some()
                    && crate::due::settings(&running.harness)
                        .is_ok_and(|(enabled, _)| enabled)
                {
                    skills.push(BRIEF);
                }
                Some(skills)
            }))
            .map_err(|_| Failure::Unavailable)
    }
}
