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

pub fn creators(registry: &ToolRegistry, hook: Option<GuardedWriteHook>) {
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

pub fn restrict_creators(registry: &ToolRegistry) {
    for spec in TOOLS {
        if matches!(spec.kind, Kind::Create(_)) {
            registry.unregister(spec.name);
        }
    }
}

pub fn editors(
    registry: &ToolRegistry,
    access: OfficeAccess,
    hook: Option<GuardedWriteHook>,
) {
    let excel = match access {
        OfficeAccess::Disabled => return,
        OfficeAccess::Inspect => None,
        OfficeAccess::ValidateOnly => {
            Some(office_edit::excel_definition(None, true))
        }
        OfficeAccess::ReadWrite => {
            Some(office_edit::excel_definition(hook, false))
        }
    };
    registry.register(office_edit::inspect_definition());
    if let Some(tool) = excel {
        registry.register(tool);
    }
}

// Both host contexts share the same failure tracker across the two verifiers.
// Only Home passes a publisher bound to this turn's staged intent log.
pub fn delivery(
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
