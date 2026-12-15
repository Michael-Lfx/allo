use super::{
    OfficeAccess,
    catalog::{Format, Kind, TOOLS},
};
use crate::{
    delivery::DeliveryStore, office_edit, semantic_verify::SemanticContext,
    verify,
};
use flowy_agent_core::{
    ToolRegistry,
    tools::{GuardedWriteHook, ToolDefinition},
};
use std::sync::Arc;

pub(crate) fn creators(
    registry: &ToolRegistry,
    hook: Option<GuardedWriteHook>,
) {
    for spec in TOOLS {
        let Kind::Create(format) = spec.kind else {
            continue;
        };
        let make = match format {
            Format::Deck => crate::pptx::definition_with_guarded_write,
            Format::Word => crate::docx::definition_with_guarded_write,
            Format::Excel => crate::xlsx::definition_with_guarded_write,
        };
        let def = make(hook.clone());
        debug_assert_eq!(def.name, spec.name);
        registry.register(def);
    }
}

pub(crate) fn restrict_creators(registry: &ToolRegistry) {
    for spec in TOOLS {
        if matches!(spec.kind, Kind::Create(_)) {
            registry.unregister(spec.name);
        }
    }
}

pub(crate) fn editors(
    registry: &ToolRegistry,
    access: OfficeAccess,
    hook: Option<GuardedWriteHook>,
) {
    if access == OfficeAccess::Disabled {
        return;
    }
    registry.register(office_edit::inspect_definition());
    match access {
        OfficeAccess::ValidateOnly => {
            registry.register(office_edit::excel_definition(None, true))
        }
        OfficeAccess::ReadWrite => {
            registry.register(office_edit::excel_definition(hook, false))
        }
        _ => debug_assert_eq!(access, OfficeAccess::Inspect),
    }
}

// Both host contexts share the same failure tracker across the two verifiers.
// Only Home passes a publisher bound to this turn's staged intent log.
pub(crate) fn delivery(
    registry: &ToolRegistry,
    hook: Option<GuardedWriteHook>,
    store: DeliveryStore,
    bound: Option<verify::BoundVerifyStore>,
    semantic: Option<SemanticContext>,
    contract: Option<verify::BriefContract>,
    publisher: Option<Arc<ToolDefinition>>,
) {
    editors(registry, OfficeAccess::ReadWrite, hook);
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
