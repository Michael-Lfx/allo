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
        assert_eq!(tools.get("inspect_office").is_some(), count > 0);
        assert_eq!(tools.get("edit_xlsx").is_some(), count == 2);
        if count > 0 {
            assert!(tools.is_read_only("inspect_office"));
        }
        if count == 2 {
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
    assert_eq!(tools.list(), Vec::<String>::new());
}

#[test]
fn home_and_project_match_the_catalog_except_for_publication() {
    let root = crate::office_write::tests::scratch("office-catalog");
    for home in [false, true] {
        let tools = ToolRegistry::new();
        registry::creators(&tools, None);
        let store = crate::delivery::DeliveryStore::new(root.join("delivery"));
        let publisher = home.then(|| {
            crate::publish_tool::definition_with_revision(
                crate::artifact_store::ArtifactStore::open(root.join("store"))
                    .unwrap(),
                Some(store.clone()),
                None,
                None,
            )
        });
        registry::delivery(&tools, None, store, None, None, None, publisher);
        let expected: std::collections::BTreeSet<_> = super::catalog::TOOLS
            .iter()
            .filter(|s| home || s.kind != super::Kind::Publish)
            .map(|s| s.name.to_string())
            .collect();
        assert_eq!(
            tools
                .list()
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            expected
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
