use flowy_agent_core::{
    SessionOrigin, SessionRecord, SessionRole, WorkAccessMode,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OfficeAccess {
    Disabled,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "inspection-only policy has no public dispatch mode yet"
        )
    )]
    Inspect,
    ValidateOnly,
    ReadWrite,
}

impl OfficeAccess {
    // Never infer authority from a brief, filename or model-supplied tool flag.
    pub fn resolve(session: &SessionRecord) -> Self {
        if session.role == SessionRole::Router
            || session.scoped_target_lock.is_some()
        {
            return Self::Disabled;
        }
        if session.access_mode == WorkAccessMode::ReadOnly {
            if session.xlsx_preflight
                && session.role == SessionRole::Worker
                && matches!(session.origin, SessionOrigin::Project { .. })
            {
                return Self::ValidateOnly;
            }
            return Self::Disabled;
        }
        Self::ReadWrite
    }
}
