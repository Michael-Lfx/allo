//! Classify requested effects only. The result pairing, WAL, staged digest
//! and terminal gate remain authoritative for actual writes and delivery.
use serde_json::Value;

use super::catalog::{Format, Kind, Spec, lookup, tracked_writer};

#[derive(Debug, PartialEq, Eq)]
enum OfficeEffect {
    Inspect,
    ValidateOnly,
    CreateArtifact,
    EditCopy,
    Verify,
    Publish,
}

impl Spec {
    fn effect<'a>(self, args: impl Fn() -> Option<&'a Value>) -> OfficeEffect {
        use OfficeEffect::{
            CreateArtifact, EditCopy, Inspect, Publish, ValidateOnly, Verify,
        };
        match self.kind {
            Kind::Create(Format::Excel) | Kind::EditCopy(Format::Excel)
                if args()
                    .and_then(|v| v.get("validate_only"))
                    .and_then(Value::as_bool)
                    == Some(true) =>
            {
                ValidateOnly
            }
            Kind::Create(_) => CreateArtifact,
            Kind::EditCopy(_) => EditCopy,
            Kind::VerifyArtifact | Kind::VerifyDeck => Verify,
            Kind::Inspect => Inspect,
            Kind::Publish => Publish,
        }
    }
}

/// Only an explicit, supported validation can suppress writer tracking.
/// Never drop WAL entries on the basis of a model-supplied flag.
pub fn mutation_name<'a>(
    name: &str,
    args: impl Fn() -> Option<&'a Value>,
) -> Option<&'static str> {
    let Some(spec) = lookup(name) else {
        return tracked_writer(name);
    };
    match spec.effect(args) {
        OfficeEffect::Inspect
        | OfficeEffect::Verify
        | OfficeEffect::ValidateOnly => None,
        OfficeEffect::CreateArtifact
        | OfficeEffect::EditCopy
        | OfficeEffect::Publish => Some(spec.name),
    }
}

#[cfg(test)]
#[test]
fn catalog_effects_distinguish_validation_from_delivery() {
    use OfficeEffect::{
        CreateArtifact, EditCopy, Inspect, Publish, ValidateOnly, Verify,
    };
    let args = serde_json::json!({"validate_only":true});
    for (name, normal, flagged) in [
        ("create_docx", CreateArtifact, CreateArtifact),
        ("create_deck", CreateArtifact, CreateArtifact),
        ("create_xlsx", CreateArtifact, ValidateOnly),
        ("edit_xlsx", EditCopy, ValidateOnly),
        ("inspect_office", Inspect, Inspect),
        ("verify_artifact", Verify, Verify),
        ("verify_deck", Verify, Verify),
        ("publish_file", Publish, Publish),
    ] {
        let spec = lookup(name).unwrap();
        assert_eq!(spec.effect(|| None), normal);
        assert_eq!(spec.effect(|| Some(&args)), flagged);
    }
}
