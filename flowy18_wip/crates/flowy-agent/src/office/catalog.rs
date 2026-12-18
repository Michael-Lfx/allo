#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Preflight,
    Inspect,
    VerifyDeck,
    VerifyArtifact,
    Publish,
}

#[derive(Clone, Copy)]
pub struct Spec {
    pub name: &'static str,
    pub kind: Kind,
}

use Kind::{Inspect, Publish, VerifyArtifact, VerifyDeck};

pub(super) const TOOLS: &[Spec] = &[
    Spec {
        name: "inspect_office",
        kind: Inspect,
    },
    Spec {
        name: "excel_preflight",
        kind: Kind::Preflight,
    },
    Spec {
        name: "verify_deck",
        kind: VerifyDeck,
    },
    Spec {
        name: "verify_artifact",
        kind: VerifyArtifact,
    },
    Spec {
        name: "publish_file",
        kind: Publish,
    },
];

pub fn lookup(name: &str) -> Option<Spec> {
    TOOLS.iter().copied().find(|s| s.name == name)
}

// Historical transcripts and path guards must still recognize inactive
// editors. These names never grant an executable capability.
pub fn tracked_writer(name: &str) -> Option<&'static str> {
    match name {
        "edit_docx" => Some("edit_docx"),
        "edit_deck" => Some("edit_deck"),
        "edit_xlsx" => Some("edit_xlsx"),
        "create_xlsx" => Some("create_xlsx"),
        "create_docx" => Some("create_docx"),
        "create_deck" => Some("create_deck"),
        _ => None,
    }
}

#[cfg(test)]
#[test]
fn catalog_names_are_unique_and_inactive_editors_are_tracking_only() {
    for (i, spec) in TOOLS.iter().enumerate() {
        assert!(TOOLS[..i].iter().all(|other| other.name != spec.name));
    }
    for name in [
        "edit_docx",
        "edit_deck",
        "create_docx",
        "create_xlsx",
        "create_deck",
        "edit_xlsx",
    ] {
        assert!(lookup(name).is_none());
        assert_eq!(tracked_writer(name), Some(name));
    }
}
