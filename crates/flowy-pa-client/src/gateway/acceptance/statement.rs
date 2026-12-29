use super::*;
use flowy_account::{ConsumptionDim, CreditConsumptionStats, ModelCallItem};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    message: String,
    work: String,
    turns: Vec<String>,
}

/// Read a completed isolated trial in place. The login stays in its own
/// store and the child workspace must remain closed for the entire check.
pub(super) async fn brief_costs() -> Check<()> {
    let original =
        std::env::var("FLOWY_PA_BRIEF_TRIAL").map_err(|_| "trial required")?;
    let parse = |s: &str| {
        uuid::Uuid::try_parse(s)
            .ok()
            .filter(|v| v.get_version_num() == 7 && v.to_string() == s)
            .ok_or("invalid trial id")
    };
    let trial = parse(&original)?;
    let references = std::env::var("FLOWY_PA_BRIEF_RECEIPTS")
        .map_err(|_| "receipt selection required")?;
    let pair: [Publication; 2] =
        serde_json::from_str(&references).map_err(|_| "invalid selection")?;
    if pair[0].work == pair[1].work || pair[0].message == pair[1].message {
        return Err("duplicate publication");
    }
    let mut ids = HashSet::new();
    for publication in &pair {
        parse(&publication.message)?;
        if publication.turns.is_empty()
            || !valid_receipt_list(&publication.turns)
            || publication.turns.len() > 16
            || publication.turns.iter().any(|v| !ids.insert(v.clone()))
        {
            return Err("invalid paid turns");
        }
    }
    let (ipc, epoch) = Window::signed("brief-costs").await?;
    tokio::task::spawn_blocking(move || {
        read_brief_costs(ipc, epoch, trial, pair)
    })
    .await
    .map_err(|_| "interrupted account lookup")?
}

fn read_brief_costs(
    ipc: PaIpc,
    epoch: Value,
    trial: uuid::Uuid,
    pair: [Publication; 2],
) -> Check<()> {
    let gate = &ipc.gate;
    let id = epoch.as_str().ok_or("epoch")?;
    let root = gate.store.root().join(trial.to_string());
    flowy_platform::persistence::ensure_no_symlink_components(&root)
        .map_err(|_| "unavailable trial")?;
    let session = gate.authorized(id).map_err(|_| "login unavailable")?;
    let owner = owner_key(
        session
            .user_id
            .filter(|v| *v > 0)
            .ok_or("no verified user")?,
    );
    let verify = || -> Check<()> {
        if gate.running(id).map_err(|_| "session changed")?.is_some() {
            return Err("workspace started");
        }
        for item in &pair {
            let source = Harness::read_closed_app(
                &root,
                "local-workspace",
                "morning-brief",
                |tx| crate::due::usage_source(tx, &item.message, &owner),
            )
            .map_err(|_| "publication unavailable")?
            .flatten()
            .ok_or("no work")?;
            if source != item.work {
                return Err("work mismatch");
            }
            let attempts = Harness::read_closed_attempts(
                &root,
                "local-workspace",
                &owner,
                &source,
            )
            .map_err(|_| "attempts unavailable")?;
            if !attempts.iter().map(|a| &a.turn_id).eq(&item.turns)
                || attempts.iter().any(|row| {
                    row.session != source
                        || row.owner != owner
                        || row.reserved_at_ms == 0
                        || !CLOUD_ROUTES.contains(&row.route.as_str())
                })
            {
                return Err("original turns changed");
            }
        }
        Ok(())
    };
    verify()?;
    for (index, item) in pair.iter().enumerate() {
        let usage = gate
            .workspace
            .brief_usage(
                gate,
                &root,
                id,
                &item.message,
                crate::usage::Period::Month,
            )
            .map_err(|_| "read unavailable")?;
        let result = &usage["brief"];
        if result["messageId"] != item.message
            || usage["scope"] != "personal"
            || usage["period"] != "month"
        {
            return Err("mismatched view");
        }
        let summary = json!({
            "order":index,"calls":result["calls"],"spent":result["spent"],"period":"month"
        });
        println!("live_brief_cost {summary}");
        let count = result["calls"]["value"]
            .as_str()
            .and_then(|v| v.parse::<usize>().ok());
        if count != Some(item.turns.len())
            || !result["spent"]["value"].is_string()
        {
            return Err("unverified cost");
        }
    }
    verify()?;
    let summary = json!({
        "verified":pair.len(), "attempts":pair.iter().map(|x|x.turns.len()).sum::<usize>(),
        "no_running_workspace":gate.running(id).is_ok_and(|v|v.is_none()),
        "unchanged_turns":true
    });
    println!("live_brief_closed {summary}");
    Ok(())
}

pub(super) async fn check() -> Check<()> {
    let (ipc, epoch) = Window::signed("statement").await?;
    let mut views = Vec::new();
    for period in ["month", "days14", "all"] {
        let view = data(
            ipc.pa_usage_get(req(&epoch, json!({"period":period})))
                .await,
        )?;
        println!(
            "live_period {}",
            json!({"period":period,"balance":view["balance"]["state"],"spent":view["spent"]["state"],
            "zone":view["timeZone"].is_string(),"cutoff":view["asOf"].is_string(),
            "input":view["inputTokens"]["state"],"output":view["outputTokens"]["state"],"cache":view["cachedTokens"]["state"]})
        );
        if view["period"] != period || view["scope"] != "personal" {
            return Err("wrong period or scope");
        }
        views.push((period, view));
    }
    tokio::task::spawn_blocking(move || compare_views(ipc, epoch, views))
        .await
        .map_err(|_| "read-only check interrupted")?
}

fn compare_views(
    ipc: PaIpc,
    epoch: Value,
    views: Vec<(&str, Value)>,
) -> Check<()> {
    let gate = &ipc.gate;
    let id = epoch.as_str().ok_or("epoch")?;
    let current = || gate.authorized(id).map_err(|_| "session changed");
    let balance = gate
        .auth
        .credits_balance(&current()?.access_token)
        .map_err(|_| "balance unavailable")?;
    let mut rows = Vec::new();
    let mut ids = HashSet::new();
    let mut total = None;
    for page in 1..=2 {
        let batch = gate
            .auth
            .model_calls(&current()?.access_token, page, 200)
            .map_err(|_| "calls unavailable")?;
        let count = batch.total.ok_or("missing page boundary")?;
        if total.replace(count).is_some_and(|n| n != count) {
            return Err("population changed");
        }
        for row in batch.list {
            if row.chat_id <= 0 || !ids.insert(row.chat_id) {
                return Err("ambiguous call");
            }
            rows.push(row);
        }
        if count == rows.len() as i64 {
            break;
        }
    }
    let complete = total == Some(rows.len() as i64);
    for (period, view) in views {
        let cutoff = view["asOf"].as_str().ok_or("unknown service cutoff")?;
        let end = instant(Some(cutoff))?;
        let first = if period == "month" {
            end.date().replace_day(1).map_err(|_| "month")?
        } else {
            end.date() - time::Duration::days(13)
        };
        let stats = gate
            .auth
            .credits_consumption_stats(
                &current()?.access_token,
                ConsumptionDim::Day,
                &first.to_string(),
                cutoff,
            )
            .map_err(|_| "trend unavailable")?;
        let from = instant(stats.start_time.as_deref())?;
        let paid = stats.total.ok_or("unknown trend")?;
        if !verified(&stats, first, end, &view["timeZone"])? {
            return Err("trend buckets differ");
        }
        let mut selected = Vec::new();
        for row in &rows {
            let at = instant(row.created_at.as_deref())?;
            if from <= at && at < end + time::Duration::milliseconds(1) {
                selected.push(row)
            }
        }
        let bounded = period != "all";
        let sum = |field: fn(&ModelCallItem) -> Option<i64>| {
            if selected.is_empty() && !(complete && bounded) {
                return None;
            }
            selected
                .iter()
                .map(|row| field(row).map(i128::from))
                .sum::<Option<i128>>()
        };
        let compare = |name: &str, value: Option<i128>, full: bool| {
            let state = if value.is_none() {
                "unknown"
            } else if full {
                "complete"
            } else {
                "partial"
            };
            view[name]
                == json!({"state":state,"value":value.map(|n|n.to_string())})
        };
        let matches = compare("balance", Some(balance.into()), true)
            && compare("spent", Some(paid.into()), bounded)
            && compare(
                "inputTokens",
                sum(|r| r.prompt_tokens),
                complete && bounded,
            )
            && compare(
                "outputTokens",
                sum(|r| r.completion_tokens),
                complete && bounded,
            )
            && compare(
                "cachedTokens",
                sum(|r| r.cache_tokens),
                complete && bounded,
            );
        println!(
            "live_statement {}",
            json!({"period":period,"covered":complete && bounded,"match":matches,"has_calls":!selected.is_empty()})
        );
        if !matches || selected.is_empty() {
            return Err("call comparison incomplete");
        }
    }
    current()?;
    if gate.running(id).map_err(|_| "session changed")?.is_some() {
        return Err("unexpected workspace activation");
    }
    println!(
        "live_statement_closed {}",
        json!({"periods":3,"activated":false})
    );
    Ok(())
}

fn verified(
    stats: &CreditConsumptionStats,
    first: time::Date,
    end: OffsetDateTime,
    zone: &Value,
) -> Check<bool> {
    let from = instant(stats.start_time.as_deref())?;
    let paid = stats.total.ok_or("unknown trend")?;
    let expected = (end.date() - first).whole_days() + 1;
    let mins = end.offset().whole_minutes();
    let zone_text = format!(
        "{}{:02}:{:02}",
        if mins < 0 { '-' } else { '+' },
        mins.unsigned_abs() / 60,
        mins.unsigned_abs() % 60
    );
    let mut total = 0_i128;
    for (index, point) in stats.list.iter().enumerate() {
        let day = first + time::Duration::days(index as i64);
        let Some(value) = point.consumed else {
            return Ok(false);
        };
        if value < 0 || point.bucket != day.to_string() {
            return Ok(false);
        }
        total += i128::from(value);
    }
    let returned = instant(stats.end_time.as_deref())?;
    Ok(stats.dim == "day"
        && zone == zone_text.as_str()
        && expected > 0
        && stats.list.len() as i64 == expected
        && from.date() == first
        && from.time() == time::Time::MIDNIGHT
        && returned == end
        && returned.offset() == end.offset()
        && total == i128::from(paid))
}

#[test]
fn matching_totals_cannot_hide_missing_or_duplicate_days_or_wrong_offsets() {
    let raw = json!({"dim":"day","startTime":"2028-02-29T00:00:00+08:00","endTime":"2028-03-01T12:00:00+08:00","total":20,
        "list":[{"bucket":"2028-02-29","consumed":6},{"bucket":"2028-03-01","consumed":14}]});
    let check = |body: Value, zone: &str| {
        verified(
            &serde_json::from_value(body).unwrap(),
            instant(raw["startTime"].as_str()).unwrap().date(),
            instant(raw["endTime"].as_str()).unwrap(),
            &json!(zone),
        )
        .unwrap()
    };
    assert!(check(raw.clone(), "+08:00"));
    for change in [
        json!({"list":[{"bucket":"2028-02-29","consumed":6},{"bucket":"2028-02-29","consumed":14}]}),
        json!({"list":[],"total":0}),
        json!({"dim":"month"}),
        json!({"list":[{"bucket":"2028-02-29","consumed":-1},{"bucket":"2028-03-01","consumed":21}]}),
        json!({"list":[{"bucket":"2028-02-28","consumed":6},{"bucket":"2028-03-01","consumed":14}]}),
    ] {
        let mut sample = raw.clone();
        sample
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert!(!check(sample, "+08:00"));
    }
    assert!(!check(raw.clone(), "-04:00"));
}

fn instant(text: Option<&str>) -> Check<OffsetDateTime> {
    OffsetDateTime::parse(text.ok_or("missing timestamp")?, &Rfc3339)
        .map_err(|_| "unreadable timestamp")
}
