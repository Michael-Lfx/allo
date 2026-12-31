use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde_json::{Value, json};
use std::collections::BTreeMap;
type Result<T> = std::result::Result<T, &'static str>;
pub(super) fn schema() -> Value {
    let mut result = json!({"type":"object","additionalProperties":false,"required":["sentence","name","watchLabel","thenSummary","kind","actionName","args"],
        "properties":{"kind":{"type":"string","enum":["schedule","event","manual"]},"tzMode":{"type":"string","enum":["fixed","floating"]},
        "args":{"type":"object","description":"One argument object for the registered action."},
        "activate":{"type":"boolean","description":"Only if the guardian explicitly asked for activation. Omit to show a draft."},
        "filter":{"type":"array","items":{"type":"object","required":["field","equals"],"properties":{"field":{"type":"string"},"equals":{"type":"string"}}}}}});
    for key in [
        "sentence",
        "name",
        "watchLabel",
        "filterSummary",
        "thenSummary",
        "actionName",
        "account",
        "eventName",
        "eventAccount",
        "tzid",
        "localTime",
        "date",
        "rrule",
    ] {
        result["properties"][key] = json!({"type":"string"});
    }
    result
}
fn recurrence(raw: &str) -> bool {
    let upper = raw.to_ascii_uppercase();
    let mut fields = BTreeMap::new();
    for pair in upper.split(';') {
        let Some((key, value)) = pair.split_once('=') else {
            return false;
        };
        if fields.insert(key, value).is_some() {
            return false;
        }
    }
    let valid = |key: &str, max: u32| {
        fields.get(key).is_some_and(|s| {
            s.bytes().all(|b| b.is_ascii_digit())
                && s.parse::<u32>().is_ok_and(|v| (1..=max).contains(&v))
        })
    };
    if fields.contains_key("INTERVAL") && !valid("INTERVAL", 1_000_000) {
        return false;
    }
    let interval = usize::from(fields.contains_key("INTERVAL"));
    match fields.get("FREQ").copied() {
        Some("DAILY" | "MINUTELY" | "HOURLY") => fields.len() == 1 + interval,
        Some("MONTHLY") => {
            fields.len() == 2 + interval && valid("BYMONTHDAY", 31)
        }
        Some("YEARLY") => {
            fields.len() == 3 && valid("BYMONTHDAY", 31) && valid("BYMONTH", 12)
        }
        Some("WEEKLY") => {
            fields.len() == 2
                && fields.get("BYDAY").is_some_and(|v| {
                    v.split(',').all(|d| {
                        matches!(
                            d.trim(),
                            "MO" | "TU" | "WE" | "TH" | "FR" | "SA" | "SU"
                        )
                    })
                })
        }
        _ => false,
    }
}
fn string<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or("missing required text")
}
fn schedule(a: &Value) -> Result<Value> {
    let tz = string(a, "tzid")?;
    let zone = TimeZone::get(tz).map_err(|_| "unknown time zone")?;
    let clock = string(a, "localTime")?;
    let (hour, minute) = clock.split_once(':').ok_or("expected HH:mm")?;
    if hour.len() > 2
        || minute.len() != 2
        || !hour
            .bytes()
            .chain(minute.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err("invalid time");
    }
    let time = jiff::civil::Time::new(
        hour.parse().map_err(|_| "invalid hour")?,
        minute.parse().map_err(|_| "invalid minute")?,
        0,
        0,
    )
    .map_err(|_| "invalid time")?;
    let mode = match a.get("tzMode") {
        None => "floating",
        Some(v) if v == "fixed" => "fixed",
        Some(v) if v == "floating" => "floating",
        _ => return Err("invalid timezone binding"),
    };
    let mut trigger = json!({"type":"schedule","tzid":tz,"tzMode":mode,"localTime":format!("{:02}:{:02}",time.hour(),time.minute())});
    if a.get("date").is_some() {
        if a.get("rrule").is_some() {
            return Err("choose date or recurrence");
        }
        let s = string(a, "date")?;
        let date: Date = s.parse().map_err(|_| "invalid date")?;
        if date.to_string() != s
            || zone
                .to_timestamp(date.to_datetime(time))
                .map_err(|_| "invalid instant")?
                < Timestamp::now()
        {
            return Err("invalid or expired date");
        }
        trigger["date"] = json!(s);
        trigger["tzMode"] = json!("fixed");
    } else if a.get("rrule").is_some() {
        let rule = string(a, "rrule")?;
        if !recurrence(rule) {
            return Err("invalid recurrence");
        }
        // The host sees the same normalized trigger we reserve for activation.
        // Preserve the action arguments verbatim; only RRULE fields are unordered.
        let upper = rule.to_ascii_uppercase();
        let fields: BTreeMap<_, _> = upper
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .collect();
        let mut canonical = format!("FREQ={}", fields["FREQ"]);
        for (key, v) in fields {
            if key == "FREQ" {
                continue;
            }
            let value = if key == "BYDAY" {
                let mut days: Vec<_> = v.split(',').map(str::trim).collect();
                days.sort_unstable();
                days.dedup();
                days.join(",")
            } else {
                let n = v.parse::<u32>().map_err(|_| "invalid recurrence")?;
                if key == "INTERVAL" && n == 1 {
                    continue;
                }
                n.to_string()
            };
            canonical.push_str(&format!(";{key}={value}"));
        }
        trigger["rrule"] = json!(canonical);
    }
    Ok(trigger)
}
pub(super) fn draft(a: &Value) -> Result<Value> {
    if !a["args"].is_object() {
        return Err("expected action arguments");
    }
    let mut result = json!({"args":a["args"]});
    for k in [
        "name",
        "sentence",
        "thenSummary",
        "watchLabel",
        "actionName",
    ] {
        result[k] = json!(string(a, k)?)
    }
    if a.get("account").is_some() {
        result["account"] = json!(string(a, "account")?)
    }
    result["trigger"] = match string(a, "kind")? {
        "schedule" => schedule(a)?,
        "manual" => json!({"type":"manual"}),
        "event" => {
            let mut event =
                json!({"type":"event-bus","eventName":string(a,"eventName")?});
            if a.get("eventAccount").is_some() {
                event["account"] = json!(string(a, "eventAccount")?)
            }
            if a.get("filterSummary").is_some() {
                result["filterSummary"] = json!(string(a, "filterSummary")?)
            }
            if let Some(items) = a.get("filter") {
                let filters = items.as_array().ok_or("invalid filter")?;
                for condition in filters {
                    if string(condition, "field")?
                        .split('.')
                        .any(|s| s.trim().is_empty())
                        || !condition["equals"].is_string()
                        || condition.as_object().is_none_or(|m| m.len() != 2)
                    {
                        return Err("invalid condition");
                    }
                }
                if !filters.is_empty() {
                    event["filter"] = items.clone()
                }
            }
            event
        }
        _ => return Err("unknown trigger"),
    };
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equivalent_rules_have_one_activation_identity() {
        let rule = |r: &str| {
            schedule(&json!({"tzid":"UTC","localTime":"9:00","rrule":r}))
                .unwrap()
        };
        assert_eq!(
            rule("FREQ=WEEKLY;BYDAY=MO,WE"),
            rule("byday=we,mo;freq=weekly")
        );
        assert_eq!(rule("FREQ=DAILY"), rule("INTERVAL=01;FREQ=DAILY"));
        assert_ne!(rule("FREQ=DAILY"), rule("INTERVAL=2;FREQ=DAILY"));
    }
    #[test]
    fn invalid_triggers_cannot_be_silently_broadened() {
        let base = json!({"kind":"schedule","tzid":"UTC","localTime":"9:00","date":"2096-02-29","name":"check","watchLabel":"time","thenSummary":"read","actionName":"local:read","args":{},"sentence":"read at nine"});
        assert_eq!(draft(&base).unwrap()["trigger"]["tzMode"], "fixed");
        for bad in [
            json!({"date":"2096-02-30"}),
            json!({"rrule":"FREQ=DAILY"}),
            json!({"date":"2000-12-12"}),
            json!({"localTime":"24:00"}),
            json!({"kind":"event","eventName":"ping","filter":[{"field":"a..b","equals":"c"}]}),
        ] {
            let mut arg = base.clone();
            arg.as_object_mut()
                .unwrap()
                .extend(bad.as_object().unwrap().clone());
            assert!(draft(&arg).is_err());
        }
        assert!(recurrence("FREQ=WEEKLY;BYDAY=WE,FR"));
        for invalid in [
            "FREQ=WEEKLY",
            "FREQ=WEEKLY;BYDAY=1SU",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=MONTHLY",
            "FREQ=YEARLY;BYMONTHDAY=3",
            "FREQ=DAILY;BYDAY=MO",
            "FREQ=DAILY;FREQ=DAILY",
        ] {
            assert!(!recurrence(invalid))
        }
    }
}
