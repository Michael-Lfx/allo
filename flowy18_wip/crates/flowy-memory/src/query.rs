//! Scoped management and dialogue read queries with SQL + Rust dirty-row defense.

use std::collections::HashSet;
use std::fmt::Write as _;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use super::error::{MemoryError, MemoryResult};
use super::requests::{
    DialogueCandidateQuery, DialoguePreviewResolution, ManageItemQuery,
    MemoryItemPage, PreviewItemStatus, PreviewSelectionRef,
};
use super::types::{
    DialogueScope, MAX_DIALOGUE_PREVIEW_ITEMS, MAX_ITEM_BODY_CHARS,
    ManageItemDetail, ManageScope, MemoryCategory, MemoryHistoryEntry,
    MemoryItem, MemoryItemSummary, MemoryStatus, MemorySubject,
    MemoryUsageOutcome, MemoryUsageRecord, SELF_SUBJECT_ID,
    SUMMARY_BODY_PREVIEW_CHARS, SubjectKind,
};
use super::validation::{
    SubjectRef, VALID_ITEM_BINDING_SQL, VALID_ITEM_CONTENT_SQL,
    build_like_pattern, item_matches_dialogue_scope, item_matches_manage_scope,
    validate_id, validate_item_binding, validate_item_body,
    validate_item_title, validate_page, validate_source_excerpt,
    validate_subject_identity,
};

pub fn list_subjects(
    conn: &Connection,
    kind: SubjectKind,
    include_archived: bool,
) -> MemoryResult<Vec<MemorySubject>> {
    let sql = if include_archived {
        "SELECT id, kind, name, contact_org, archived, row_rev, created_at_ms, updated_at_ms
         FROM memory_subject
         WHERE kind = ?1
         ORDER BY updated_at_ms DESC, id ASC"
    } else {
        "SELECT id, kind, name, contact_org, archived, row_rev, created_at_ms, updated_at_ms
         FROM memory_subject
         WHERE kind = ?1 AND archived = 0
         ORDER BY updated_at_ms DESC, id ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt
        .query(params![kind.as_str()])
        .map_err(MemoryError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        if let Some(subject) = decode_verified_subject(row)?
            && subject.kind == kind
            && (include_archived || !subject.archived)
        {
            out.push(subject);
        }
    }
    Ok(out)
}

pub fn get_subject(
    conn: &Connection,
    subject_id: &str,
    include_archived: bool,
) -> MemoryResult<Option<MemorySubject>> {
    validate_id("subject_id", subject_id)?;
    let sql = if include_archived {
        "SELECT id, kind, name, contact_org, archived, row_rev, created_at_ms, updated_at_ms
         FROM memory_subject
         WHERE id = ?1"
    } else {
        "SELECT id, kind, name, contact_org, archived, row_rev, created_at_ms, updated_at_ms
         FROM memory_subject
         WHERE id = ?1 AND archived = 0"
    };
    let mut stmt = conn.prepare(sql).map_err(MemoryError::from_sqlite)?;
    let raw = stmt
        .query_row(params![subject_id], decode_verified_subject)
        .optional()
        .map_err(MemoryError::from_sqlite)?;
    Ok(raw.flatten())
}

pub fn list_items(
    conn: &Connection,
    query: &ManageItemQuery,
) -> MemoryResult<MemoryItemPage> {
    validate_page(query.page)?;
    let like_pattern = build_like_pattern(&query.search_query)?;
    let mut sql = format!(
        "SELECT i.id, i.subject_id, s.kind, s.name, s.archived,
                i.matter_id, m.kind, m.archived,
                i.category, i.title, substr(i.body, 1, {SUMMARY_BODY_PREVIEW_CHARS}),
                length(i.body), i.status, i.row_rev, i.created_at_ms, i.updated_at_ms
         FROM memory_item i
         INNER JOIN memory_subject s ON s.id = i.subject_id
         LEFT JOIN memory_subject m ON m.id = i.matter_id
         WHERE {VALID_ITEM_BINDING_SQL}"
    );
    let mut bind: Vec<Value> = Vec::new();
    append_manage_scope_sql(&query.scope, &mut sql, &mut bind)?;
    if !query.include_archived {
        sql.push_str(
            " AND s.archived = 0 AND (i.matter_id IS NULL OR m.archived = 0)",
        );
    }
    if query.include_muted {
        sql.push_str(" AND i.status IN ('active', 'muted')");
    } else {
        sql.push_str(" AND i.status = 'active'");
    }
    if let Some(pattern) = like_pattern {
        let p1 = bind.len() + 1;
        let p2 = p1 + 1;
        let _ = write!(
            sql,
            " AND (i.title LIKE ?{p1} ESCAPE '!' OR i.body LIKE ?{p2} ESCAPE '!')"
        );
        bind.push(Value::Text(pattern.clone()));
        bind.push(Value::Text(pattern));
    }
    let _ = write!(sql, " AND {VALID_ITEM_CONTENT_SQL}");
    let limit_idx = bind.len() + 1;
    let offset_idx = limit_idx + 1;
    let _ = write!(
        sql,
        " ORDER BY i.updated_at_ms DESC, i.id ASC LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
    );
    let limit_plus_one =
        i64::try_from(query.page.limit.saturating_add(1)).unwrap_or(i64::MAX);
    let offset_i64 = i64::try_from(query.page.offset).unwrap_or(i64::MAX);
    bind.push(Value::Integer(limit_plus_one));
    bind.push(Value::Integer(offset_i64));

    let mut stmt = conn.prepare(&sql).map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt
        .query(params_from_iter(bind))
        .map_err(MemoryError::from_sqlite)?;
    let mut items = Vec::with_capacity(query.page.limit.saturating_add(1));
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        if let Some(summary) = decode_verified_summary(
            row,
            query.include_archived,
            query.include_muted,
            |subject, matter| {
                item_matches_manage_scope(&query.scope, subject, matter)
            },
        )? {
            items.push(summary);
        }
    }
    let has_more = items.len() > query.page.limit;
    items.truncate(query.page.limit);
    Ok(MemoryItemPage {
        items,
        limit: query.page.limit,
        offset: query.page.offset,
        has_more,
    })
}

pub fn get_item(
    conn: &Connection,
    scope: &ManageScope,
    item_id: &str,
    include_archived: bool,
) -> MemoryResult<Option<MemoryItem>> {
    validate_id("item_id", item_id)?;
    let mut sql = format!(
        "SELECT i.id, i.subject_id, s.kind, s.name, s.archived,
                i.matter_id, m.kind, m.archived,
                i.category, i.title, i.body, i.status, i.row_rev,
                i.created_at_ms, i.updated_at_ms
         FROM memory_item i
         INNER JOIN memory_subject s ON s.id = i.subject_id
         LEFT JOIN memory_subject m ON m.id = i.matter_id
         WHERE {VALID_ITEM_BINDING_SQL}"
    );
    let mut bind: Vec<Value> = Vec::new();
    append_manage_scope_sql(scope, &mut sql, &mut bind)?;
    if !include_archived {
        sql.push_str(
            " AND s.archived = 0 AND (i.matter_id IS NULL OR m.archived = 0)",
        );
    }
    let id_idx = bind.len() + 1;
    let _ = write!(sql, " AND i.id = ?{id_idx} AND {VALID_ITEM_CONTENT_SQL}");
    bind.push(Value::Text(item_id.to_owned()));

    let mut stmt = conn.prepare(&sql).map_err(MemoryError::from_sqlite)?;
    let raw = stmt
        .query_row(params_from_iter(bind), |row| {
            decode_verified_item(
                row,
                include_archived,
                true,
                |subject, matter| {
                    item_matches_manage_scope(scope, subject, matter)
                },
            )
        })
        .optional()
        .map_err(MemoryError::from_sqlite)?;
    Ok(raw.flatten())
}

pub fn get_item_detail(
    conn: &Connection,
    scope: &ManageScope,
    item_id: &str,
    include_archived: bool,
) -> MemoryResult<Option<ManageItemDetail>> {
    let Some(item) = get_item(conn, scope, item_id, include_archived)? else {
        return Ok(None);
    };
    let raw_excerpt: Option<String> = conn
        .query_row(
            "SELECT excerpt FROM memory_source_excerpt WHERE item_id = ?1",
            params![&item.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(MemoryError::from_sqlite)?;
    let source_excerpt =
        raw_excerpt.filter(|text| validate_source_excerpt(text).is_ok());
    Ok(Some(ManageItemDetail {
        item,
        source_excerpt,
    }))
}

pub fn list_item_history(
    conn: &Connection,
    scope: &ManageScope,
    item_id: &str,
    include_archived: bool,
) -> MemoryResult<Vec<MemoryHistoryEntry>> {
    let Some(_item) = get_item(conn, scope, item_id, include_archived)? else {
        return Err(MemoryError::NotFound);
    };
    let mut stmt = conn
        .prepare(
            "SELECT item_id, row_rev, prev_title, prev_body, prev_category, changed_at_ms
             FROM memory_history
             WHERE item_id = ?1
             ORDER BY row_rev DESC",
        )
        .map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt
        .query(params![item_id])
        .map_err(MemoryError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        let rev: i64 = row.get(1).map_err(MemoryError::from_sqlite)?;
        let cat_raw: String = row.get(4).map_err(MemoryError::from_sqlite)?;
        let Some(prev_category) = MemoryCategory::parse(&cat_raw) else {
            continue;
        };
        if rev < 1 {
            continue;
        }
        out.push(MemoryHistoryEntry {
            item_id: row.get(0).map_err(MemoryError::from_sqlite)?,
            row_rev: rev,
            prev_title: row.get(2).map_err(MemoryError::from_sqlite)?,
            prev_body: row.get(3).map_err(MemoryError::from_sqlite)?,
            prev_category,
            changed_at_ms: row.get(5).map_err(MemoryError::from_sqlite)?,
        });
    }
    Ok(out)
}

pub fn list_item_usage(
    conn: &Connection,
    scope: &ManageScope,
    item_id: &str,
    include_archived: bool,
) -> MemoryResult<Vec<MemoryUsageRecord>> {
    let Some(_item) = get_item(conn, scope, item_id, include_archived)? else {
        return Err(MemoryError::NotFound);
    };
    let mut stmt = conn
        .prepare(
            "SELECT item_id, turn_id, session_id, created_at_ms, outcome
             FROM memory_usage
             WHERE item_id = ?1
             ORDER BY created_at_ms DESC, turn_id DESC",
        )
        .map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt
        .query(params![item_id])
        .map_err(MemoryError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        let outcome_raw: String =
            row.get(4).map_err(MemoryError::from_sqlite)?;
        let Some(outcome) = MemoryUsageOutcome::parse(&outcome_raw) else {
            continue;
        };
        out.push(MemoryUsageRecord {
            item_id: row.get(0).map_err(MemoryError::from_sqlite)?,
            turn_id: row.get(1).map_err(MemoryError::from_sqlite)?,
            session_id: row.get(2).map_err(MemoryError::from_sqlite)?,
            created_at_ms: row.get(3).map_err(MemoryError::from_sqlite)?,
            outcome,
        });
    }
    Ok(out)
}

pub fn list_dialogue_candidates(
    conn: &Connection,
    query: &DialogueCandidateQuery,
) -> MemoryResult<MemoryItemPage> {
    validate_page(query.page)?;
    let like_pattern = build_like_pattern(&query.search_query)?;
    let mut sql = format!(
        "SELECT i.id, i.subject_id, s.kind, s.name, s.archived,
                i.matter_id, m.kind, m.archived,
                i.category, i.title, substr(i.body, 1, {SUMMARY_BODY_PREVIEW_CHARS}),
                length(i.body), i.status, i.row_rev, i.created_at_ms, i.updated_at_ms
         FROM memory_item i
         INNER JOIN memory_subject s ON s.id = i.subject_id
         LEFT JOIN memory_subject m ON m.id = i.matter_id
         WHERE {VALID_ITEM_BINDING_SQL}
           AND s.archived = 0
           AND (i.matter_id IS NULL OR m.archived = 0)
           AND i.status = 'active'"
    );
    let mut bind: Vec<Value> = Vec::new();
    append_dialogue_scope_sql(&query.scope, &mut sql, &mut bind)?;
    if let Some(pattern) = like_pattern {
        let p1 = bind.len() + 1;
        let p2 = p1 + 1;
        let _ = write!(
            sql,
            " AND (i.title LIKE ?{p1} ESCAPE '!' OR i.body LIKE ?{p2} ESCAPE '!')"
        );
        bind.push(Value::Text(pattern.clone()));
        bind.push(Value::Text(pattern));
    }
    let _ = write!(sql, " AND {VALID_ITEM_CONTENT_SQL}");
    let limit_idx = bind.len() + 1;
    let offset_idx = limit_idx + 1;
    let _ = write!(
        sql,
        " ORDER BY i.updated_at_ms DESC, i.id ASC LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
    );
    let limit_plus_one =
        i64::try_from(query.page.limit.saturating_add(1)).unwrap_or(i64::MAX);
    let offset_i64 = i64::try_from(query.page.offset).unwrap_or(i64::MAX);
    bind.push(Value::Integer(limit_plus_one));
    bind.push(Value::Integer(offset_i64));

    let mut stmt = conn.prepare(&sql).map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt
        .query(params_from_iter(bind))
        .map_err(MemoryError::from_sqlite)?;
    let mut items = Vec::with_capacity(query.page.limit.saturating_add(1));
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        if let Some(summary) =
            decode_verified_summary(row, false, false, |_subject, matter| {
                item_matches_dialogue_scope(&query.scope, matter)
            })?
        {
            items.push(summary);
        }
    }
    let has_more = items.len() > query.page.limit;
    items.truncate(query.page.limit);
    Ok(MemoryItemPage {
        items,
        limit: query.page.limit,
        offset: query.page.offset,
        has_more,
    })
}

pub fn get_dialogue_item(
    conn: &Connection,
    scope: &DialogueScope,
    item_id: &str,
) -> MemoryResult<Option<MemoryItem>> {
    validate_id("item_id", item_id)?;
    let mut sql = format!(
        "SELECT i.id, i.subject_id, s.kind, s.name, s.archived,
                i.matter_id, m.kind, m.archived,
                i.category, i.title, i.body, i.status, i.row_rev,
                i.created_at_ms, i.updated_at_ms
         FROM memory_item i
         INNER JOIN memory_subject s ON s.id = i.subject_id
         LEFT JOIN memory_subject m ON m.id = i.matter_id
         WHERE {VALID_ITEM_BINDING_SQL}
           AND s.archived = 0
           AND (i.matter_id IS NULL OR m.archived = 0)
           AND i.status = 'active'"
    );
    let mut bind: Vec<Value> = Vec::new();
    append_dialogue_scope_sql(scope, &mut sql, &mut bind)?;
    let id_idx = bind.len() + 1;
    let _ = write!(sql, " AND i.id = ?{id_idx} AND {VALID_ITEM_CONTENT_SQL}");
    bind.push(Value::Text(item_id.to_owned()));

    let mut stmt = conn.prepare(&sql).map_err(MemoryError::from_sqlite)?;
    let raw = stmt
        .query_row(params_from_iter(bind), |row| {
            decode_verified_item(row, false, false, |_subject, matter| {
                item_matches_dialogue_scope(scope, matter)
            })
        })
        .optional()
        .map_err(MemoryError::from_sqlite)?;
    Ok(raw.flatten())
}

pub fn resolve_dialogue_preview(
    conn: &Connection,
    scope: &DialogueScope,
    selections: &[PreviewSelectionRef],
) -> MemoryResult<DialoguePreviewResolution> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    let mut truncated_over_limit = false;

    for selection in selections {
        if !seen.insert(selection.item_id.as_str()) {
            continue;
        }
        if items.len() >= MAX_DIALOGUE_PREVIEW_ITEMS {
            truncated_over_limit = true;
            break;
        }
        if selection.item_id.contains('\0')
            || selection.item_id.trim().is_empty()
            || selection.expected_rev < 1
        {
            items.push(PreviewItemStatus::Unavailable {
                item_id: selection.item_id.clone(),
            });
            continue;
        }
        match get_dialogue_item(conn, scope, &selection.item_id)? {
            Some(item) if item.row_rev == selection.expected_rev => {
                items.push(PreviewItemStatus::Valid(item));
            }
            Some(item) => {
                items.push(PreviewItemStatus::Updated {
                    item_id: item.id,
                    current_rev: item.row_rev,
                });
            }
            None => {
                items.push(PreviewItemStatus::Unavailable {
                    item_id: selection.item_id.clone(),
                });
            }
        }
    }

    Ok(DialoguePreviewResolution {
        items,
        truncated_over_limit,
    })
}

fn append_manage_scope_sql(
    scope: &ManageScope,
    sql: &mut String,
    bind: &mut Vec<Value>,
) -> MemoryResult<()> {
    match scope {
        ManageScope::SelfGlobal => {
            let _ = write!(
                sql,
                " AND i.subject_id = '{SELF_SUBJECT_ID}' AND i.matter_id IS NULL"
            );
        }
        ManageScope::Matter { matter_id } => {
            validate_id("matter_id", matter_id)?;
            let s_idx = bind.len() + 1;
            let m_idx = s_idx + 1;
            let _ = write!(
                sql,
                " AND i.subject_id = ?{s_idx} AND s.kind = 'matter' AND i.matter_id = ?{m_idx} AND m.kind = 'matter'"
            );
            bind.push(Value::Text(matter_id.clone()));
            bind.push(Value::Text(matter_id.clone()));
        }
        ManageScope::ContactGlobal { contact_id } => {
            validate_id("contact_id", contact_id)?;
            let idx = bind.len() + 1;
            let _ = write!(
                sql,
                " AND i.subject_id = ?{idx} AND s.kind = 'contact' AND i.matter_id IS NULL"
            );
            bind.push(Value::Text(contact_id.clone()));
        }
        ManageScope::ContactInMatter {
            contact_id,
            matter_id,
        } => {
            validate_id("contact_id", contact_id)?;
            validate_id("matter_id", matter_id)?;
            let c_idx = bind.len() + 1;
            let m_idx = c_idx + 1;
            let _ = write!(
                sql,
                " AND i.subject_id = ?{c_idx} AND s.kind = 'contact' AND i.matter_id = ?{m_idx} AND m.kind = 'matter'"
            );
            bind.push(Value::Text(contact_id.clone()));
            bind.push(Value::Text(matter_id.clone()));
        }
    }
    Ok(())
}

fn append_dialogue_scope_sql(
    scope: &DialogueScope,
    sql: &mut String,
    bind: &mut Vec<Value>,
) -> MemoryResult<()> {
    match scope {
        DialogueScope::Global => {
            sql.push_str(" AND i.matter_id IS NULL");
        }
        DialogueScope::Matter { matter_id } => {
            validate_id("matter_id", matter_id)?;
            let idx = bind.len() + 1;
            let _ = write!(
                sql,
                " AND i.matter_id = ?{idx} AND m.kind = 'matter' AND m.archived = 0"
            );
            bind.push(Value::Text(matter_id.clone()));
        }
        DialogueScope::MatterAndGlobal { matter_id } => {
            validate_id("matter_id", matter_id)?;
            let idx = bind.len() + 1;
            let _ = write!(
                sql,
                " AND (i.matter_id IS NULL OR (i.matter_id = ?{idx} AND m.kind = 'matter' AND m.archived = 0))"
            );
            bind.push(Value::Text(matter_id.clone()));
        }
    }
    Ok(())
}

fn decode_verified_subject(
    row: &Row<'_>,
) -> rusqlite::Result<Option<MemorySubject>> {
    let id: String = row.get(0)?;
    let kind_raw: String = row.get(1)?;
    let name: String = row.get(2)?;
    let contact_org: Option<String> = row.get(3)?;
    let archived_raw: i64 = row.get(4)?;
    let row_rev: i64 = row.get(5)?;
    let created_at_ms: i64 = row.get(6)?;
    let updated_at_ms: i64 = row.get(7)?;

    let Some(kind) = SubjectKind::parse(&kind_raw) else {
        return Ok(None);
    };
    if !(archived_raw == 0 || archived_raw == 1) || row_rev < 1 {
        return Ok(None);
    }
    let archived = archived_raw != 0;
    if !validate_subject_identity(SubjectRef {
        id: &id,
        kind,
        archived,
    }) {
        return Ok(None);
    }
    if contact_org.is_some() && kind != SubjectKind::Contact {
        return Ok(None);
    }
    Ok(Some(MemorySubject {
        id,
        kind,
        name,
        contact_org,
        archived,
        row_rev,
        created_at_ms,
        updated_at_ms,
    }))
}

fn decode_verified_summary(
    row: &Row<'_>,
    allow_archived: bool,
    allow_muted: bool,
    scope_ok: impl FnOnce(SubjectRef<'_>, Option<SubjectRef<'_>>) -> bool,
) -> MemoryResult<Option<MemoryItemSummary>> {
    let id: String = row.get(0).map_err(MemoryError::from_sqlite)?;
    let subject_id: String = row.get(1).map_err(MemoryError::from_sqlite)?;
    let subject_kind_raw: String =
        row.get(2).map_err(MemoryError::from_sqlite)?;
    let subject_name: String = row.get(3).map_err(MemoryError::from_sqlite)?;
    let subject_archived: i64 = row.get(4).map_err(MemoryError::from_sqlite)?;
    let matter_id: Option<String> =
        row.get(5).map_err(MemoryError::from_sqlite)?;
    let matter_kind_raw: Option<String> =
        row.get(6).map_err(MemoryError::from_sqlite)?;
    let matter_archived: Option<i64> =
        row.get(7).map_err(MemoryError::from_sqlite)?;
    let category_raw: String = row.get(8).map_err(MemoryError::from_sqlite)?;
    let title: String = row.get(9).map_err(MemoryError::from_sqlite)?;
    let body_preview: String = row.get(10).map_err(MemoryError::from_sqlite)?;
    let body_char_len: i64 = row.get(11).map_err(MemoryError::from_sqlite)?;
    let status_raw: String = row.get(12).map_err(MemoryError::from_sqlite)?;
    let row_rev: i64 = row.get(13).map_err(MemoryError::from_sqlite)?;
    let created_at_ms: i64 = row.get(14).map_err(MemoryError::from_sqlite)?;
    let updated_at_ms: i64 = row.get(15).map_err(MemoryError::from_sqlite)?;

    let Some(subject_kind) = SubjectKind::parse(&subject_kind_raw) else {
        return Ok(None);
    };
    let Some(category) = MemoryCategory::parse(&category_raw) else {
        return Ok(None);
    };
    let Some(status) = MemoryStatus::parse(&status_raw) else {
        return Ok(None);
    };
    let max_body_chars = i64::try_from(MAX_ITEM_BODY_CHARS).unwrap_or(i64::MAX);
    if row_rev < 1
        || (!allow_muted && status != MemoryStatus::Active)
        || validate_item_title(&title).is_err()
        || body_char_len < 1
        || body_char_len > max_body_chars
        || body_preview.contains('\0')
        || (body_char_len
            <= i64::try_from(SUMMARY_BODY_PREVIEW_CHARS).unwrap_or(i64::MAX)
            && body_preview.trim().is_empty())
    {
        return Ok(None);
    }

    let subject_ref = SubjectRef {
        id: &subject_id,
        kind: subject_kind,
        archived: subject_archived != 0,
    };
    let matter_ref = match (&matter_id, &matter_kind_raw, matter_archived) {
        (None, _, _) => None,
        (Some(mid), Some(mk), Some(ma)) => {
            let Some(kind) = SubjectKind::parse(mk) else {
                return Ok(None);
            };
            Some(SubjectRef {
                id: mid,
                kind,
                archived: ma != 0,
            })
        }
        _ => return Ok(None),
    };

    if validate_item_binding(subject_ref, matter_ref, allow_archived).is_err()
        || !scope_ok(subject_ref, matter_ref)
    {
        return Ok(None);
    }

    Ok(Some(MemoryItemSummary {
        id,
        subject_id,
        subject_kind,
        subject_name,
        matter_id,
        category,
        title,
        body_preview,
        body_truncated: body_char_len
            > i64::try_from(SUMMARY_BODY_PREVIEW_CHARS).unwrap_or(i64::MAX),
        status,
        row_rev,
        created_at_ms,
        updated_at_ms,
    }))
}

fn decode_verified_item(
    row: &Row<'_>,
    allow_archived: bool,
    allow_muted: bool,
    scope_ok: impl FnOnce(SubjectRef<'_>, Option<SubjectRef<'_>>) -> bool,
) -> rusqlite::Result<Option<MemoryItem>> {
    let id: String = row.get(0)?;
    let subject_id: String = row.get(1)?;
    let subject_kind_raw: String = row.get(2)?;
    let subject_name: String = row.get(3)?;
    let subject_archived: i64 = row.get(4)?;
    let matter_id: Option<String> = row.get(5)?;
    let matter_kind_raw: Option<String> = row.get(6)?;
    let matter_archived: Option<i64> = row.get(7)?;
    let category_raw: String = row.get(8)?;
    let title: String = row.get(9)?;
    let body: String = row.get(10)?;
    let status_raw: String = row.get(11)?;
    let row_rev: i64 = row.get(12)?;
    let created_at_ms: i64 = row.get(13)?;
    let updated_at_ms: i64 = row.get(14)?;

    let Some(subject_kind) = SubjectKind::parse(&subject_kind_raw) else {
        return Ok(None);
    };
    let Some(category) = MemoryCategory::parse(&category_raw) else {
        return Ok(None);
    };
    let Some(status) = MemoryStatus::parse(&status_raw) else {
        return Ok(None);
    };
    if row_rev < 1
        || (!allow_muted && status != MemoryStatus::Active)
        || validate_item_title(&title).is_err()
        || validate_item_body(&body).is_err()
    {
        return Ok(None);
    }

    let subject_ref = SubjectRef {
        id: &subject_id,
        kind: subject_kind,
        archived: subject_archived != 0,
    };
    let matter_ref = match (&matter_id, &matter_kind_raw, matter_archived) {
        (None, _, _) => None,
        (Some(mid), Some(mk), Some(ma)) => {
            let Some(kind) = SubjectKind::parse(mk) else {
                return Ok(None);
            };
            Some(SubjectRef {
                id: mid,
                kind,
                archived: ma != 0,
            })
        }
        _ => return Ok(None),
    };

    if validate_item_binding(subject_ref, matter_ref, allow_archived).is_err()
        || !scope_ok(subject_ref, matter_ref)
    {
        return Ok(None);
    }

    Ok(Some(MemoryItem {
        id,
        subject_id,
        subject_kind,
        subject_name,
        matter_id,
        category,
        title,
        body,
        status,
        row_rev,
        created_at_ms,
        updated_at_ms,
    }))
}
