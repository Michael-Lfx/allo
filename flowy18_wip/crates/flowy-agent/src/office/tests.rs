use super::{OfficeAccess, registry};
use flowy_agent_core::{
    SessionOrigin, SessionRecord, SessionRole, ToolRegistry, WorkAccessMode,
};

#[test]
fn preflight_authority_requires_a_read_only_project_worker() {
    let mut session: SessionRecord =
        serde_json::from_str(r#"{"id":"legacy"}"#).unwrap();
    session.access_mode = WorkAccessMode::ReadOnly;
    session.role = SessionRole::Worker;
    session.origin = SessionOrigin::Project { project_id: None };
    assert_eq!(OfficeAccess::resolve(&session), OfficeAccess::Disabled);
    session.xlsx_preflight = true;
    assert_eq!(OfficeAccess::resolve(&session), OfficeAccess::ValidateOnly);
    session.role = SessionRole::Standard;
    assert_eq!(OfficeAccess::resolve(&session), OfficeAccess::Disabled);
    session.role = SessionRole::Worker;
    session.origin = SessionOrigin::Home;
    assert_eq!(OfficeAccess::resolve(&session), OfficeAccess::Disabled);
    session.xlsx_preflight = false;
    session.access_mode = WorkAccessMode::ReadWrite;
    assert_eq!(OfficeAccess::resolve(&session), OfficeAccess::ReadWrite);
    session.role = SessionRole::Router;
    assert_eq!(OfficeAccess::resolve(&session), OfficeAccess::Disabled);
}

#[test]
fn registry_permissions_match_the_host_policy() {
    for (access, count) in [
        (OfficeAccess::Disabled, 0),
        (OfficeAccess::Inspect, 1),
        (OfficeAccess::ValidateOnly, 2),
        (OfficeAccess::ReadWrite, 2),
    ] {
        let tools = ToolRegistry::new();
        registry::editors(&tools, access, None);
        assert_eq!(tools.list().len(), count);
        if count > 0 {
            assert!(tools.is_read_only("inspect_office"));
        }
        if count == 2 {
            assert!(tools.get("edit_xlsx").is_some());
            assert_eq!(
                tools.is_read_only("edit_xlsx"),
                access == OfficeAccess::ValidateOnly
            );
        }
    }
    let tools = ToolRegistry::new();
    registry::creators(&tools, None);
    assert_eq!(tools.list().len(), 3);
    registry::restrict_creators(&tools);
    assert!(tools.list().is_empty());
}
