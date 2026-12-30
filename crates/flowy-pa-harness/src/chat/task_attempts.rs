use super::{Store, err};
use crate::{AttemptRef, Outcome, TaskAttempts, attempts::task_key};
use rusqlite::params;

impl Store {
    pub(crate) fn task_attempts(
        &self,
        account: &str,
        limit: usize,
    ) -> Outcome<TaskAttempts> {
        if account.trim().is_empty() || limit == 0 {
            return Err("missing attempt scope".into());
        }
        let take = i64::try_from(limit.saturating_add(1)).map_err(err)?;
        // Count competing claims before excluding apps or taking a page. An older
        // claim outside the read budget still disqualifies a more recent one.
        let mut statement = self.db.prepare(
            "WITH candidates AS (
               SELECT t.id, t.source, a.key AS idx, a.value AS entry,
                      json_extract(t.body,'$.received') AS received,
                      json_extract(t.body,'$.revision') AS revision,
                      json_extract(t.body,'$.id') = t.id
                        AND json_extract(t.body,'$.source') = t.source AS valid,
                      count(*) OVER (PARTITION BY json_extract(a.value,'$.turn_id')) AS claims
                 FROM task_chat t, json_each(t.body,'$.attempts') a
                WHERE json_extract(a.value,'$.owner') = ?1
             )
             SELECT id, received, revision, valid, entry, claims
               FROM candidates WHERE source NOT GLOB 'app/*'
              ORDER BY json_extract(entry,'$.reserved_at_ms') DESC, id, idx DESC LIMIT ?2"
        ).map_err(err)?;
        let mut rows = statement.query(params![account, take]).map_err(err)?;
        let mut page = TaskAttempts::empty();
        let mut count = 0;
        while let Some(row) = rows.next().map_err(err)? {
            count += 1;
            if count > limit {
                page.complete = false;
                break;
            }
            let task: String = row.get(0).map_err(err)?;
            let received: u64 = row.get(1).map_err(err)?;
            let revision: u64 = row.get(2).map_err(err)?;
            let valid: bool = row.get(3).map_err(err)?;
            let raw: String = row.get(4).map_err(err)?;
            let claims: i64 = row.get(5).map_err(err)?;
            let attempt: AttemptRef =
                serde_json::from_str(&raw).map_err(err)?;
            if !valid
                || claims != 1
                || received > revision
                || attempt.owner != account
                || attempt.reserved_at_ms == 0
                || !task_key(&attempt.session)
                    .is_ok_and(|(id, at)| id == task && at <= received)
            {
                page.complete = false;
                continue;
            }
            page.entries.push((task, attempt));
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests;
