//! Single-source-of-truth domain validation, scope invariants, and LIKE escaping.

use super::error::{MemoryError, MemoryResult};
use super::requests::PageRequest;
use super::types::{
    DialogueScope, MAX_CONTACT_ORG_CHARS, MAX_ITEM_BODY_CHARS,
    MAX_ITEM_TITLE_CHARS, MAX_PAGE_LIMIT, MAX_SOURCE_EXCERPT_CHARS,
    MAX_SUBJECT_NAME_CHARS, ManageScope, SELF_SUBJECT_ID, SubjectKind,
};

/// Minimal subject identity needed by the shared read/write binding validator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubjectRef<'a> {
    pub id: &'a str,
    pub kind: SubjectKind,
    pub archived: bool,
}

/// Cheap structural & enum validity predicate placed ahead of `LIKE` filters.
pub const VALID_ITEM_BINDING_SQL: &str = "(
    i.category IN ('redline', 'preference', 'fact', 'note')
    AND i.status IN ('active', 'muted')
    AND i.row_rev >= 1
    AND (
        (
            s.kind = 'self'
            AND s.id = 'sub-self'
            AND s.archived = 0
            AND i.matter_id IS NULL
        )
        OR (
            s.kind = 'matter'
            AND s.id <> 'sub-self'
            AND i.matter_id = i.subject_id
            AND m.id IS NOT NULL
            AND m.kind = 'matter'
        )
        OR (
            s.kind = 'contact'
            AND s.id <> 'sub-self'
            AND (
                i.matter_id IS NULL
                OR (
                    m.id IS NOT NULL
                    AND m.kind = 'matter'
                    AND m.id <> 'sub-self'
                )
            )
        )
    )
)";

/// Full title/body content integrity guard appended AFTER selective `LIKE`/ID filters so
/// SQLite never scans non-matching 4k-char bodies for NUL bytes while still excluding
/// dirty rows before `LIMIT`/`OFFSET` pagination.
pub const VALID_ITEM_CONTENT_SQL: &str = "(
    length(i.title) BETWEEN 1 AND 160
    AND length(trim(i.title)) >= 1
    AND instr(CAST(i.title AS BLOB), X'00') = 0
    AND length(i.body) BETWEEN 1 AND 4000
    AND length(trim(i.body)) >= 1
    AND instr(CAST(i.body AS BLOB), X'00') = 0
)";

/// Validates a required text field: rejects embedded NUL, whitespace-only, and > `max_chars`.
pub fn validate_required_text(
    field: &'static str,
    raw: &str,
    max_chars: usize,
) -> MemoryResult<()> {
    if raw.contains('\0') {
        return Err(MemoryError::Validation {
            reason: format!("{field} must not contain NUL bytes"),
        });
    }
    if raw.trim().is_empty() {
        return Err(MemoryError::Validation {
            reason: format!("{field} must not be empty or whitespace-only"),
        });
    }
    let char_len = raw.chars().count();
    if char_len > max_chars {
        return Err(MemoryError::Validation {
            reason: format!(
                "{field} length {char_len} exceeds limit of {max_chars} characters"
            ),
        });
    }
    Ok(())
}

/// Validates a subject name (`1..=120` chars, non-blank, no NUL).
pub fn validate_subject_name(name: &str) -> MemoryResult<()> {
    validate_required_text("subject name", name, MAX_SUBJECT_NAME_CHARS)
}

/// Validates and normalizes `contact_org`: allowed only for `Contact`, no NUL, `<= 120` chars.
pub fn validate_contact_org(
    kind: SubjectKind,
    contact_org: Option<String>,
) -> MemoryResult<Option<String>> {
    match contact_org {
        None => Ok(None),
        Some(org) => {
            if kind != SubjectKind::Contact {
                return Err(MemoryError::Validation {
                    reason:
                        "contact_org is only permitted for contact subjects"
                            .to_owned(),
                });
            }
            if org.contains('\0') {
                return Err(MemoryError::Validation {
                    reason: "contact_org must not contain NUL bytes".to_owned(),
                });
            }
            let char_len = org.chars().count();
            if char_len > MAX_CONTACT_ORG_CHARS {
                return Err(MemoryError::Validation {
                    reason: format!(
                        "contact_org length {char_len} exceeds limit of {MAX_CONTACT_ORG_CHARS} characters"
                    ),
                });
            }
            if org.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(org))
            }
        }
    }
}

/// Validates an item title (`1..=160` chars, non-blank, no NUL).
pub fn validate_item_title(title: &str) -> MemoryResult<()> {
    validate_required_text("item title", title, MAX_ITEM_TITLE_CHARS)
}

/// Validates an item body (`1..=4000` chars, non-blank, no NUL).
pub fn validate_item_body(body: &str) -> MemoryResult<()> {
    validate_required_text("item body", body, MAX_ITEM_BODY_CHARS)
}

/// Validates a saved user source excerpt (`1..=4000` Unicode scalars, non-blank, no NUL).
pub fn validate_source_excerpt(excerpt: &str) -> MemoryResult<()> {
    validate_required_text("source excerpt", excerpt, MAX_SOURCE_EXCERPT_CHARS)
}

/// Validates a non-empty identifier without embedded NUL bytes.
pub fn validate_id(field: &'static str, id: &str) -> MemoryResult<()> {
    if id.contains('\0') || id.trim().is_empty() {
        return Err(MemoryError::Validation {
            reason: format!("{field} must be non-empty without NUL bytes"),
        });
    }
    Ok(())
}

/// Validates `expected_rev >= 1`.
pub fn validate_expected_rev(expected_rev: i64) -> MemoryResult<()> {
    if expected_rev < 1 {
        return Err(MemoryError::Validation {
            reason: format!("expected_rev must be >= 1, got {expected_rev}"),
        });
    }
    Ok(())
}

/// Validates a pagination request (`1..=MAX_PAGE_LIMIT`).
pub fn validate_page(page: PageRequest) -> MemoryResult<()> {
    if page.limit == 0 || page.limit > MAX_PAGE_LIMIT {
        return Err(MemoryError::Validation {
            reason: format!(
                "page limit must be in 1..={MAX_PAGE_LIMIT}, got {}",
                page.limit
            ),
        });
    }
    Ok(())
}

/// Validates subject identity invariant matching `memory_subject` table CHECK.
pub fn validate_subject_identity(subject: SubjectRef<'_>) -> bool {
    match subject.kind {
        SubjectKind::SelfSubject => {
            subject.id == SELF_SUBJECT_ID && !subject.archived
        }
        SubjectKind::Matter | SubjectKind::Contact => {
            subject.id != SELF_SUBJECT_ID
        }
    }
}

/// Single-source-of-truth binding validator shared by BOTH writes and reads.
///
/// Enforces:
/// - `self` -> `matter` MUST be `None`, `id == 'sub-self'`, not archived
/// - `matter` -> `matter` MUST be `Some(m)` with `m.id == subject.id` and `m.kind == Matter`
/// - `contact` -> `matter` is `None` OR `Some(m)` where `m.kind == Matter` and `m.id != 'sub-self'`
/// - When `!allow_archived`, neither `subject` nor `matter` may be archived.
pub fn validate_item_binding(
    subject: SubjectRef<'_>,
    matter: Option<SubjectRef<'_>>,
    allow_archived: bool,
) -> Result<(), &'static str> {
    if !validate_subject_identity(subject) {
        return Err("subject violates self/non-self identity invariant");
    }
    if !allow_archived && subject.archived {
        return Err("subject is archived");
    }
    match subject.kind {
        SubjectKind::SelfSubject => {
            if matter.is_some() {
                return Err("self memory item must have null matter_id");
            }
        }
        SubjectKind::Matter => {
            let Some(bound) = matter else {
                return Err("matter memory item must specify matter_id");
            };
            if bound.kind != SubjectKind::Matter || bound.id != subject.id {
                return Err(
                    "matter memory item must bind matter_id to its own subject_id",
                );
            }
            if !allow_archived && bound.archived {
                return Err("matter is archived");
            }
        }
        SubjectKind::Contact => {
            if let Some(bound) = matter {
                if !validate_subject_identity(bound)
                    || bound.kind != SubjectKind::Matter
                {
                    return Err(
                        "contact matter_id must reference a valid matter subject",
                    );
                }
                if !allow_archived && bound.archived {
                    return Err("target matter is archived");
                }
            }
        }
    }
    Ok(())
}

/// Checks whether a verified `(subject, matter)` binding belongs to `scope`.
pub fn item_matches_manage_scope(
    scope: &ManageScope,
    subject: SubjectRef<'_>,
    matter: Option<SubjectRef<'_>>,
) -> bool {
    match scope {
        ManageScope::SelfGlobal => {
            subject.kind == SubjectKind::SelfSubject
                && subject.id == SELF_SUBJECT_ID
                && matter.is_none()
        }
        ManageScope::Matter { matter_id } => {
            subject.kind == SubjectKind::Matter
                && subject.id == matter_id
                && matter.is_some_and(|m| {
                    m.kind == SubjectKind::Matter && m.id == matter_id
                })
        }
        ManageScope::ContactGlobal { contact_id } => {
            subject.kind == SubjectKind::Contact
                && subject.id == contact_id
                && matter.is_none()
        }
        ManageScope::ContactInMatter {
            contact_id,
            matter_id,
        } => {
            subject.kind == SubjectKind::Contact
                && subject.id == contact_id
                && matter.is_some_and(|m| {
                    m.kind == SubjectKind::Matter && m.id == matter_id
                })
        }
    }
}

/// Checks whether a verified active `(subject, matter)` binding belongs to `scope`.
pub fn item_matches_dialogue_scope(
    scope: &DialogueScope,
    matter: Option<SubjectRef<'_>>,
) -> bool {
    match scope {
        DialogueScope::Global => matter.is_none(),
        DialogueScope::Matter { matter_id } => matter.is_some_and(|m| {
            m.kind == SubjectKind::Matter && !m.archived && m.id == matter_id
        }),
        DialogueScope::MatterAndGlobal { matter_id } => match matter {
            None => true,
            Some(m) => {
                m.kind == SubjectKind::Matter
                    && !m.archived
                    && m.id == matter_id
            }
        },
    }
}

/// Builds a parameterized `LIKE ? ESCAPE '!'` pattern from a user search query.
///
/// Escapes `!`, `%`, `_` in that exact order and wraps in `%...%`.
/// Returns `Ok(None)` when `query` is empty/whitespace-only so callers paginate directly.
pub fn build_like_pattern(query: &str) -> MemoryResult<Option<String>> {
    if query.contains('\0') {
        return Err(MemoryError::Validation {
            reason: "search query must not contain NUL bytes".to_owned(),
        });
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let mut escaped = String::with_capacity(trimmed.len().saturating_add(2));
    escaped.push('%');
    for ch in trimmed.chars() {
        match ch {
            '!' | '%' | '_' => {
                escaped.push('!');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped.push('%');
    Ok(Some(escaped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_escaping_handles_bang_percent_underscore_and_backslash() {
        assert_eq!(build_like_pattern("").unwrap(), None);
        assert_eq!(build_like_pattern("  \t ").unwrap(), None);
        assert_eq!(
            build_like_pattern("税率 6%").unwrap().as_deref(),
            Some("%税率 6!%%")
        );
        assert_eq!(
            build_like_pattern(r"!%_\").unwrap().as_deref(),
            Some(r"%!!!%!_\%")
        );
        assert!(build_like_pattern("bad\0query").is_err());
    }

    #[test]
    fn manage_scope_matter_requires_matter_subject_while_dialogue_aggregates_contact_in_matter()
     {
        let matter_a = SubjectRef {
            id: "sub-matter-a",
            kind: SubjectKind::Matter,
            archived: false,
        };
        let contact_c = SubjectRef {
            id: "sub-contact-c",
            kind: SubjectKind::Contact,
            archived: false,
        };
        let manage_matter_a = ManageScope::Matter {
            matter_id: "sub-matter-a".to_owned(),
        };
        let manage_c_in_a = ManageScope::ContactInMatter {
            contact_id: "sub-contact-c".to_owned(),
            matter_id: "sub-matter-a".to_owned(),
        };

        assert!(item_matches_manage_scope(
            &manage_matter_a,
            matter_a,
            Some(matter_a)
        ));
        assert!(
            !item_matches_manage_scope(
                &manage_matter_a,
                contact_c,
                Some(matter_a)
            ),
            "ManageScope::Matter must reject Contact-owned rows bound to that matter"
        );
        assert!(item_matches_manage_scope(
            &manage_c_in_a,
            contact_c,
            Some(matter_a)
        ));
        assert!(item_matches_dialogue_scope(
            &DialogueScope::Matter {
                matter_id: "sub-matter-a".to_owned(),
            },
            Some(matter_a)
        ));
        assert!(item_matches_dialogue_scope(
            &DialogueScope::MatterAndGlobal {
                matter_id: "sub-matter-a".to_owned(),
            },
            Some(matter_a)
        ));
    }
}
