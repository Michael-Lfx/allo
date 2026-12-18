use super::OfficeAccess;
use crate::{
    delivery::DeliveryStore, office_edit, semantic_verify::SemanticContext,
    verify,
};
use flowy_agent_core::{ToolDefinition, ToolRegistry};
use std::sync::Arc;

pub fn inspection(
    registry: &ToolRegistry,
    access: OfficeAccess,
    python: Option<std::path::PathBuf>,
) {
    if access == OfficeAccess::Disabled {
        return;
    }
    registry.register(office_edit::inspect_definition());
    if access == OfficeAccess::ValidateOnly {
        registry.register(office_edit::preflight::definition(python));
    }
}

// Both host contexts share the same failure tracker across the two verifiers.
// Only Home passes a publisher bound to this turn's staged intent log.
pub fn delivery(
    registry: &ToolRegistry,
    store: DeliveryStore,
    bound: Option<verify::BoundVerifyStore>,
    semantic: Option<SemanticContext>,
    contract: Option<verify::BriefContract>,
    publisher: Option<Arc<ToolDefinition>>,
) {
    inspection(registry, OfficeAccess::ReadWrite, None);
    let failures = verify::VerifyFailureTracker::default();
    registry.register(verify::definition_with_bound_store(
        Some(store.clone()),
        bound.clone(),
        semantic.clone(),
        contract.clone(),
        Some(failures.clone()),
    ));
    registry.register(verify::artifact_definition_with_bound_store(
        Some(store),
        bound,
        semantic,
        contract,
        Some(failures),
    ));
    if let Some(tool) = publisher {
        registry.register(tool);
    }
}
