//! Task metadata, private Main note, strict ISO-8601 timezone parsing,
//! status bucketing, and safe UTF-8 truncation helpers.

use super::{Outcome, Task, Waiting};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(crate) const MAX_TITLE_CHARS: usize = 50;
pub(crate) const RECENT_ENDED_MS: i64 = 24 * 60 * 60 * 1000;
pub(crate) const MAIN_ORIGIN_CHAT: &str = "main";
pub(crate) const DELIVERED_PREVIEW_CHARS: usize = 200;

/// Main-private note. Excluded from public `Task` serialization and redacted
/// in `Debug` output so it cannot leak into snapshots, Work prompts, or logs.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PrivateNote(String);

impl PrivateNote {
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PrivateNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Deferral metadata strictly bound to one active `wait_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PutOff {
    pub(crate) wait_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) until: Option<String>,
}

impl Task {
    fn is_put_off_at(&self, now_utc_ms: i64) -> bool {
        let Some(put_off) = self.active_put_off() else {
            return false;
        };
        let Some(raw) = put_off.until.as_deref() else {
            return true;
        };
        !parse_iso8601_tz_ms(raw).is_ok_and(|until_ms| now_utc_ms >= until_ms)
    }

    /// Return this task's currently active, non-deferred, safe public
    /// information question eligible for summaries at `now_utc_ms`.
    ///
    /// Approval waits, pending private actions, non-information waits,
    /// archived/application/foreign-chat tasks, blank identifiers/prompts,
    /// and active deferrals are excluded without exposing private state.
    pub fn brief_question_at(&self, now_utc_ms: i64) -> Option<&Waiting> {
        if self.is_application() || self.is_put_off_at(now_utc_ms) {
            return None;
        }
        self.forwardable_wait()
            .filter(|wait| !wait.wait_id.trim().is_empty())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListBucket {
    NeedsYou,
    Active,
    Later,
    Ended,
}

impl ListBucket {
    pub(crate) fn parse(raw: &str) -> Outcome<Self> {
        match raw {
            "needs_you" => Ok(Self::NeedsYou),
            "active" => Ok(Self::Active),
            "later" => Ok(Self::Later),
            "ended" => Ok(Self::Ended),
            _ => Err(
                "invalid status filter: expected needs_you, active, later, or ended"
                    .into(),
            ),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::Active => "active",
            Self::Later => "later",
            Self::Ended => "ended",
        }
    }
}

pub(crate) fn is_ended_status(status: &str) -> bool {
    matches!(status, "done" | "stopped" | "incomplete" | "failed")
}

pub(crate) fn list_bucket(task: &Task) -> ListBucket {
    if is_ended_status(&task.status) {
        return ListBucket::Ended;
    }
    match task.status.as_str() {
        "queued" | "running" | "pending_report" => ListBucket::Active,
        "paused" => ListBucket::Later,
        "waiting" => {
            if task.active_put_off().is_some() {
                ListBucket::Later
            } else {
                ListBucket::NeedsYou
            }
        }
        // interrupted, unreported, unknown
        _ => ListBucket::NeedsYou,
    }
}

pub(crate) fn validate_name(raw: &str) -> Outcome<String> {
    if raw.contains('\0') {
        return Err("name contains invalid control character".into());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("name must be non-empty".into());
    }
    if trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(format!("name exceeds {MAX_TITLE_CHARS} characters"));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn normalize_note(value: &Value) -> Outcome<Option<PrivateNote>> {
    match value {
        Value::Null => Ok(None),
        Value::String(raw) => {
            if raw.contains('\0') {
                return Err("note contains invalid control character".into());
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(PrivateNote::new(trimmed.to_owned())))
            }
        }
        _ => Err("note must be a string or null".into()),
    }
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_owned(),
        None => text.to_owned(),
    }
}

fn is_two_ascii_digits(bytes: &[u8]) -> bool {
    bytes.len() == 2 && bytes.iter().all(u8::is_ascii_digit)
}

/// Strictly parse an RFC 3339 / ISO-8601 timestamp carrying an explicit
/// timezone (`Z` or `±HH:MM`) into UTC epoch milliseconds.
pub(crate) fn parse_iso8601_tz_ms(raw: &str) -> Outcome<i64> {
    let b = raw.as_bytes();
    // `time`'s Rfc3339 accepts any date/time separator, lowercase `z`, leap
    // seconds, and arbitrary subsecond digits; keep Flowy's strict shape and
    // delegate calendar/offset validation and epoch math to `time`.
    if b.len() < 20
        || raw != raw.trim()
        || !raw.is_ascii()
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || &b[0..4] == b"0000"
        || (b[17] == b'6' && b[18] == b'0')
    {
        return Err(
            "expected strict ISO-8601 timestamp with timezone (e.g. 2026-12-31T18:00:00+08:00)"
                .into(),
        );
    }

    let tz_start = if b[19] == b'.' {
        let frac_len = b[20..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if !(1..=9).contains(&frac_len) {
            return Err("invalid fractional seconds in ISO-8601".into());
        }
        20 + frac_len
    } else {
        19
    };

    let tz = &b[tz_start..];
    let tz_ok = if tz == b"Z" {
        true
    } else if tz.len() == 6
        && (tz[0] == b'+' || tz[0] == b'-')
        && is_two_ascii_digits(&tz[1..3])
        && tz[3] == b':'
        && is_two_ascii_digits(&tz[4..6])
    {
        let tz_h = u16::from(tz[1] - b'0') * 10 + u16::from(tz[2] - b'0');
        let tz_m = u16::from(tz[4] - b'0') * 10 + u16::from(tz[5] - b'0');
        tz_h <= 23 && tz_m <= 59
    } else {
        false
    };
    if !tz_ok {
        return Err(
            "ISO-8601 timestamp must include an explicit timezone (Z or +/-HH:MM)"
                .into(),
        );
    }

    let dt = OffsetDateTime::parse(raw, &Rfc3339)
        .map_err(|_| "ISO-8601 date-time field out of range")?;
    i64::try_from(dt.unix_timestamp_nanos().div_euclid(1_000_000))
        .map_err(|_| "timestamp overflow".into())
}

pub(crate) fn format_utc_ms(ms: i64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map(|dt| {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
                dt.year(),
                u8::from(dt.month()),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second(),
                dt.millisecond()
            )
        })
        .unwrap_or_default()
}

pub(crate) fn now_utc_ms() -> Outcome<i64> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    i64::try_from(ms).map_err(|e| e.to_string())
}

pub(crate) fn now_rfc3339_utc() -> Outcome<String> {
    Ok(format_utc_ms(now_utc_ms()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strict_iso8601_tz_parsing_and_formatting_roundtrip() {
        let z = parse_iso8601_tz_ms("2026-12-31T10:00:00Z").unwrap();
        let cn = parse_iso8601_tz_ms("2026-12-31T18:00:00+08:00").unwrap();
        let us = parse_iso8601_tz_ms("2026-12-31T05:00:00-05:00").unwrap();
        assert_eq!(z, cn);
        assert_eq!(z, us);
        let frac = parse_iso8601_tz_ms("2026-12-31T10:00:00.25Z").unwrap();
        assert_eq!(frac, z + 250);
        assert_eq!(format_utc_ms(frac), "2026-12-31T10:00:00.250Z");
        assert!(parse_iso8601_tz_ms("2028-02-29T00:00:00Z").is_ok());

        for bad in [
            "",
            "2026-12-31",
            "2026-12-31T18:00:00",
            "2026-12-31 18:00:00Z",
            "2026-12-31T18:00:00+0800",
            "2026-12-31T18:00:00+25:00",
            "2026-12-31T18:00:00+08:60",
            "2026-02-29T10:00:00Z",
            "2026-04-31T10:00:00Z",
            "2026-12-31T24:00:00Z",
            "2026-12-31T10:00:00.Z",
            " 2026-12-31T10:00:00Z ",
        ] {
            assert!(parse_iso8601_tz_ms(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn name_note_and_utf8_truncation_enforce_boundaries() {
        assert!(validate_name("").is_err());
        assert!(validate_name("   \t\n ").is_err());
        let ok_50 = "汉".repeat(50);
        assert_eq!(validate_name(&format!("  {ok_50}  ")).unwrap(), ok_50);
        assert!(validate_name(&"汉".repeat(51)).is_err());

        assert_eq!(normalize_note(&json!(null)).unwrap(), None);
        assert_eq!(normalize_note(&json!("   ")).unwrap(), None);
        let note = normalize_note(&json!("  私有备忘  ")).unwrap().unwrap();
        assert_eq!(note.as_str(), "私有备忘");
        assert!(!format!("{note:?}").contains("私有备忘"));
        assert!(normalize_note(&json!(42)).is_err());

        let long_zh = "中".repeat(250);
        let truncated = truncate_chars(&long_zh, DELIVERED_PREVIEW_CHARS);
        assert_eq!(truncated.chars().count(), 200);
    }

    #[test]
    fn strict_iso8601_rejects_time_crate_lenient_variants_and_keeps_boundaries()
    {
        for bad in [
            "2026-12-31t10:00:00Z",
            "2026-12-31T10:00:00z",
            "2026-12-31_10:00:00Z",
            "2026-12-31T23:59:60Z",
            "2026-12-31T10:00:00.1234567890Z",
            "2026-12-31T10:00:00+24:00",
            "2026-12-31T10:00:00-00:00x",
            "0000-01-01T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2026-12-31T10:00:00",
        ] {
            assert!(parse_iso8601_tz_ms(bad).is_err(), "accepted {bad}");
        }

        let max = parse_iso8601_tz_ms("9999-12-31T23:59:59.999Z").unwrap();
        assert_eq!(format_utc_ms(max), "9999-12-31T23:59:59.999Z");
        let min_local =
            parse_iso8601_tz_ms("0001-01-01T00:00:00+08:00").unwrap();
        assert_eq!(format_utc_ms(min_local), "0000-12-31T16:00:00.000Z");
        let neg_frac =
            parse_iso8601_tz_ms("1969-12-31T23:59:59.0009Z").unwrap();
        assert_eq!(neg_frac, -1000);
        assert_eq!(format_utc_ms(neg_frac), "1969-12-31T23:59:59.000Z");
        assert_eq!(
            parse_iso8601_tz_ms("2000-02-29T12:00:00.123456789-05:30").unwrap(),
            parse_iso8601_tz_ms("2000-02-29T17:30:00.123Z").unwrap()
        );
    }

    #[test]
    fn brief_question_at_enforces_put_off_timezone_wait_binding_and_approval_isolation()
     {
        let due_ms = parse_iso8601_tz_ms("2026-12-31T10:00:00Z").unwrap();
        let make_waiting = |wait_id: &str, kind: &str, prompt: &str| {
            let mut task = Task::first("main-msg", "核对任务", "整理事项");
            task.status = "waiting".into();
            task.waiting = Some(Waiting {
                wait_id: wait_id.into(),
                kind: kind.into(),
                prompt: prompt.into(),
            });
            task
        };

        // 1. Active safe information question is eligible.
        let mut info = make_waiting("w1", "information", "请确认会议室？");
        assert_eq!(
            info.brief_question_at(due_ms).map(|w| w.wait_id.as_str()),
            Some("w1")
        );

        // 2. Indefinite putOff hides current wait even at far future timestamps.
        info.put_off = Some(PutOff {
            wait_id: "w1".into(),
            until: None,
        });
        assert!(info.brief_question_at(due_ms).is_none());
        assert!(
            info.brief_question_at(
                parse_iso8601_tz_ms("2099-01-01T00:00:00Z").unwrap()
            )
            .is_none()
        );

        // 3. Explicit timezone putOffUntil stays hidden until exact UTC instant, then reappears.
        for until in [
            "2026-12-31T18:00:00+08:00",
            "2026-12-31T05:00:00-05:00",
            "2026-12-31T10:00:00Z",
        ] {
            info.put_off = Some(PutOff {
                wait_id: "w1".into(),
                until: Some(until.into()),
            });
            assert!(info.brief_question_at(due_ms - 1).is_none());
            assert_eq!(
                info.brief_question_at(due_ms).map(|w| w.wait_id.as_str()),
                Some("w1")
            );
            assert_eq!(
                info.brief_question_at(due_ms + 1)
                    .map(|w| w.wait_id.as_str()),
                Some("w1")
            );
        }

        // 4. Malformed or timezone-less putOffUntil fails closed (never resurfaces).
        for bad in ["2026-12-31", "2026-12-31T10:00:00", "invalid"] {
            info.put_off = Some(PutOff {
                wait_id: "w1".into(),
                until: Some(bad.into()),
            });
            assert!(info.brief_question_at(due_ms + 1_000_000).is_none());
        }

        // 5. New wait_id never inherits old putOff (indefinite or future).
        info.put_off = Some(PutOff {
            wait_id: "w1".into(),
            until: None,
        });
        info.waiting = Some(Waiting {
            wait_id: "w2".into(),
            kind: "information".into(),
            prompt: "新问题：请确认城市？".into(),
        });
        assert_eq!(
            info.brief_question_at(due_ms - 1)
                .map(|w| w.wait_id.as_str()),
            Some("w2")
        );

        // 6. Resolved/non-waiting, archived, foreign-chat, application, blank, and non-info waits are excluded.
        for status in
            ["done", "paused", "stopped", "queued", "running", "unknown"]
        {
            let mut t = make_waiting("w1", "information", "问题？");
            t.status = status.into();
            assert!(t.brief_question_at(due_ms).is_none());
        }
        let mut archived = make_waiting("w1", "information", "问题？");
        archived.archived = true;
        assert!(archived.brief_question_at(due_ms).is_none());

        let mut foreign = make_waiting("w1", "information", "问题？");
        foreign.origin_chat = Some("other-chat".into());
        assert!(foreign.brief_question_at(due_ms).is_none());

        let mut app = Task::first("app/brief/1", "晨报", "brief");
        app.status = "waiting".into();
        app.waiting = Some(Waiting {
            wait_id: "w-app".into(),
            kind: "information".into(),
            prompt: "应用内部问题？".into(),
        });
        assert!(app.brief_question_at(due_ms).is_none());

        assert!(
            make_waiting("w1", "connection", "连接服务")
                .brief_question_at(due_ms)
                .is_none()
        );
        assert!(
            make_waiting("w1", "information", "   ")
                .brief_question_at(due_ms)
                .is_none()
        );
        assert!(
            make_waiting("   ", "information", "问题？")
                .brief_question_at(due_ms)
                .is_none()
        );

        // 7. Approval waits and any task with private_action are always excluded, even after expired putOffUntil.
        let mut approval = make_waiting("w-appv", "approval", "redacted");
        let pending: crate::grants::Pending = serde_json::from_value(json!({
            "name": "mail:send",
            "scope": "mail",
            "request": {
                "task_id": approval.id,
                "revision": 1,
                "wait_id": "w-appv",
                "target": "placeholder-target",
                "content": "placeholder-body",
                "fee": "placeholder-fee",
            }
        }))
        .unwrap();
        approval.private_action = Some(pending.clone());
        approval.put_off = Some(PutOff {
            wait_id: "w-appv".into(),
            until: Some("2026-12-31T10:00:00Z".into()),
        });
        assert!(approval.brief_question_at(due_ms + 10_000).is_none());

        let mut approval_kind_only =
            make_waiting("w-appv2", "approval", "redacted");
        assert!(approval_kind_only.brief_question_at(due_ms).is_none());
        approval_kind_only.waiting.as_mut().unwrap().kind =
            "information".into();
        approval_kind_only.private_action = Some(pending);
        assert!(approval_kind_only.brief_question_at(due_ms).is_none());
    }
}
