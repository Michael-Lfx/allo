//! Validation codes from the screenplay format.
//!
//! An error never blocks saving the user's text. `blocks_planning` is what
//! refuses clip planning.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueLevel {
    Error,
    Warning,
    AutoFix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueCode {
    FmParseError,
    IdMissing,
    IdDuplicate,
    UnknownSpeaker,
    AmbiguousSpeaker,
    MixedBlock,
    EmptyScene,
    UnknownHeaderKey,
    UnknownDirective,
    UnresolvedLocation,
    BrokenReference,
    FileTooLong,
    DurationOffTarget,
    HeadingLevel,
}

impl IssueLevel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::AutoFix => "autofix",
        }
    }
}

impl IssueCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FmParseError => "fm_parse_error",
            Self::IdMissing => "id_missing",
            Self::IdDuplicate => "id_duplicate",
            Self::UnknownSpeaker => "unknown_speaker",
            Self::AmbiguousSpeaker => "ambiguous_speaker",
            Self::MixedBlock => "mixed_block",
            Self::EmptyScene => "empty_scene",
            Self::UnknownHeaderKey => "unknown_header_key",
            Self::UnknownDirective => "unknown_directive",
            Self::UnresolvedLocation => "unresolved_location",
            Self::BrokenReference => "broken_reference",
            Self::FileTooLong => "file_too_long",
            Self::DurationOffTarget => "duration_off_target",
            Self::HeadingLevel => "heading_level",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatIssue {
    pub code: IssueCode,
    pub level: IssueLevel,
    pub detail: String,
}

impl FormatIssue {
    #[must_use]
    pub fn new(
        code: IssueCode,
        level: IssueLevel,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            code,
            level,
            detail: detail.into(),
        }
    }
}
