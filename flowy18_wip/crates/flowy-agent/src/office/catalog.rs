#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Deck,
    Word,
    Excel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Create(Format),
    EditCopy(Format),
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

impl Spec {
    pub const fn writer(self) -> bool {
        matches!(self.kind, Kind::Create(_) | Kind::EditCopy(_))
    }
}

use Format::{Deck, Excel, Word};
use Kind::{Create, EditCopy, Inspect, Publish, VerifyArtifact, VerifyDeck};

pub(super) const TOOLS: &[Spec] = &[
    Spec {
        name: "create_deck",
        kind: Create(Deck),
    },
    Spec {
        name: "create_docx",
        kind: Create(Word),
    },
    Spec {
        name: "create_xlsx",
        kind: Create(Excel),
    },
    Spec {
        name: "inspect_office",
        kind: Inspect,
    },
    Spec {
        name: "edit_xlsx",
        kind: EditCopy(Excel),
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
        _ => lookup(name).filter(|s| s.writer()).map(|s| s.name),
    }
}

#[cfg(test)]
#[test]
fn catalog_names_are_unique_and_inactive_editors_are_tracking_only() {
    for (i, spec) in TOOLS.iter().enumerate() {
        assert!(TOOLS[..i].iter().all(|other| other.name != spec.name));
    }
    for name in ["edit_docx", "edit_deck"] {
        assert!(lookup(name).is_none());
        assert_eq!(tracked_writer(name), Some(name));
    }
}
