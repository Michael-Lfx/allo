//! Compare a closed, isolated Main input with its original account receipts.
//! Never start a workspace or infer a zero price from an absent bill.
use super::*;

fn input_status<'a>(key: &str, value: &'a Result<Value, String>) -> &'a str {
    let Ok(reply) = value else { return "transport" };
    if reply["ok"] == false {
        return match reply["error"]["code"].as_str() {
            Some(
                code @ ("AUTH_REQUIRED" | "STALE_EPOCH" | "UNAVAILABLE"
                | "UNCONFIRMED" | "INVALID_INPUT" | "FORBIDDEN"
                | "NOT_FOUND" | "ASSET_CHANGED" | "UNSUPPORTED"
                | "INPUT_CONFLICT" | "STALE_REVISION" | "STALE_WAIT"),
            ) => code,
            _ => "rejected",
        };
    }
    let data = &reply["data"];
    if reply["ok"] != true || data["inputId"] != key {
        return "invalid";
    }
    match data["intake"].as_str() {
        Some("accepted") if data["messageId"] == key => "accepted",
        Some("notAccepted") if data.get("messageId") == Some(&Value::Null) => {
            "notAccepted"
        }
        Some("unknown") if data.get("messageId") == Some(&Value::Null) => {
            "unknown"
        }
        _ => "invalid",
    }
}

pub(super) fn confirm_input(
    key: &str,
    attempt: Result<Value, String>,
    query: Result<Value, String>,
) -> Check<()> {
    let submit = input_status(key, &attempt);
    let lookup = input_status(key, &query);
    let resolved = match (&attempt, submit) {
        (_, "accepted" | "transport" | "unknown") => true,
        (Ok(reply), "UNCONFIRMED" | "UNAVAILABLE") => {
            reply["error"]["inputId"] == key
                && reply["error"]["intake"] == "unknown"
        }
        _ => false,
    };
    if lookup != "accepted" || !resolved {
        println!(
            "live_intake_check {}",
            json!({"id":key,"submit":submit,"lookup":lookup})
        );
        return Err(if lookup == "notAccepted" && submit != "accepted" {
            "input not accepted"
        } else {
            "input not confirmed"
        });
    }
    println!(
        "live_input {}",
        json!({"id":key,"reply":submit=="accepted","lookup":lookup})
    );
    Ok(())
}

#[test]
fn admission_diagnostics_do_not_echo_provider_or_user_strings() {
    assert_eq!(
        input_status("k", &Err("do not echo".to_owned())),
        "transport"
    );
    assert_eq!(
        input_status(
            "k",
            &Ok(json!({"ok":false,"error":{"code":"do not echo"}}))
        ),
        "rejected"
    );
    assert_eq!(
        input_status(
            "k",
            &Ok(json!({"ok":false,"error":{"code":"UNAVAILABLE"}}))
        ),
        "UNAVAILABLE"
    );
    assert_eq!(
        input_status(
            "k",
            &Ok(
                json!({"ok":true,"data":{"inputId":"k","intake":"notAccepted","messageId":"k"}})
            )
        ),
        "invalid"
    );
}

#[test]
fn admission_must_match_both_ids_even_after_a_lost_transport_reply() {
    let key = uuid::Uuid::now_v7().to_string();
    let other = uuid::Uuid::now_v7().to_string();
    let receipt = |id: &str, msg: &str| {
        Ok(
            json!({"ok":true,"data":{"inputId":id,"intake":"accepted","messageId":msg}}),
        )
    };
    assert_eq!(
        confirm_input(&key, Err("private".to_owned()), receipt(&key, &key)),
        Ok(())
    );
    assert_eq!(
        confirm_input(&key, Ok(json!({"ok":true})), receipt(&other, &key)),
        Err("input not confirmed")
    );
    assert_eq!(
        confirm_input(&key, Ok(json!({"ok":true})), receipt(&key, &other)),
        Err("input not confirmed")
    );
    let denied = Ok(
        json!({"ok":false,"error":{"code":"UNAVAILABLE","intake":"notAccepted","messageKey":"secret"}}),
    );
    let absent = Ok(
        json!({"ok":true,"data":{"inputId":key,"intake":"notAccepted","messageId":null}}),
    );
    assert_eq!(
        confirm_input(&key, denied, absent),
        Err("input not accepted")
    );
}

fn state(id: &str, route: &str, usage: &TurnCreditUsage) -> &'static str {
    if reconcile(id, usage, route).is_some() {
        "matched"
    } else if usage.turn_id == id
        && usage.calls.is_empty()
        && usage.call_count == Some(0)
        && usage.credits_consumed == Some(0)
    {
        "unlisted"
    } else {
        "unknown"
    }
}

fn scoped_key(name: &str) -> Check<String> {
    let raw = std::env::var(name)
        .map_err(|_| "original verification key required")?;
    let id = uuid::Uuid::parse_str(&raw).map_err(|_| "not an original key")?;
    (id.get_version_num() == 7 && id.to_string() == raw)
        .then_some(raw)
        .ok_or("invalid verification key")
}

#[test]
fn an_old_acknowledgement_cannot_clear_a_new_rejection_or_foreign_response() {
    let key = uuid::Uuid::now_v7().to_string();
    let old = || {
        Ok(
            json!({"ok":true,"data":{"inputId":key,"messageId":key,"intake":"accepted"}}),
        )
    };
    assert!(confirm_input(&key, old(), old()).is_ok());
    let unresolved = json!({"ok":true,"data":{"inputId":key,"messageId":null,"intake":"unknown"}});
    assert!(confirm_input(&key, Ok(unresolved), old()).is_ok());
    let pending = json!({"ok":false,"error":{"code":"UNCONFIRMED","inputId":key,"intake":"unknown"}});
    assert!(confirm_input(&key, Ok(pending), old()).is_ok());
    let other = uuid::Uuid::now_v7().to_string();
    for refusal in [
        json!({"ok":true,"data":{"inputId":key,"messageId":other,"intake":"unknown"}}),
        json!({"ok":true,"data":{"inputId":key,"messageId":key,"intake":"unknown"}}),
        json!({"ok":true,"data":{"inputId":key,"intake":"unknown"}}),
        json!({"ok":false,"error":{"code":"UNCONFIRMED","inputId":other,"intake":"unknown"}}),
        json!({"ok":false,"error":{"code":"UNAVAILABLE","inputId":key,"intake":"notAccepted"}}),
        json!({"ok":false,"error":{"code":"INPUT_CONFLICT","intake":"accepted"}}),
        json!({"ok":true,"data":{"inputId":other,"messageId":other,"intake":"accepted"}}),
        json!({"ok":false,"error":{"code":"STALE_EPOCH"}}),
        json!({"ok":true,"data":{"inputId":key,"messageId":null,"intake":"notAccepted"}}),
        json!({"ok":true,"data":{"inputId":key,"messageId":other,"intake":"accepted"}}),
    ] {
        assert!(confirm_input(&key, Ok(refusal), old()).is_err());
    }
}

#[test]
fn an_unlisted_charge_cannot_complete_a_billing_check() {
    assert!(settled(1, 1, 0, 0).is_ok());
    assert!(settled(0, 0, 0, 0).is_err());
    assert!(settled(2, 1, 0, 1).is_err());
    assert!(settled(1, 0, 1, 0).is_err());
    assert!(settled(2, 1, 1, 0).is_err());
    assert!(settled(1, 0, 0, 0).is_err());
}

fn settled(
    attempts: usize,
    matched: usize,
    unlisted: usize,
    unknown: usize,
) -> Check<()> {
    (attempts > 0 && attempts == matched && unlisted == 0 && unknown == 0)
        .then_some(())
        .ok_or("incomplete statement")
}

// Account lookup only. A missing row says nothing about future settlement.
pub(super) async fn check() -> Check<()> {
    let trial = scoped_key("FLOWY_PA_TRIAL")?;
    let input = scoped_key("FLOWY_PA_INPUT")?;
    let turns = std::env::var("FLOWY_PA_TURNS")
        .map_err(|_| "original turns required")?
        .split(',')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if trial == input || turns.is_empty() || !valid_receipt_list(&turns) {
        return Err("invalid original scope");
    }
    let (ipc, epoch) = Window::signed("audit").await?;
    tokio::task::spawn_blocking(move || closed(ipc, epoch, trial, input, turns))
        .await
        .map_err(|_| "interrupted account read")?
}

fn closed(
    ipc: PaIpc,
    epoch: Value,
    trial: String,
    input: String,
    turns: Vec<String>,
) -> Check<()> {
    let gate = &ipc.gate;
    let id = epoch.as_str().ok_or("epoch")?;
    let root = gate.store.root().join(&trial);
    flowy_platform::persistence::ensure_no_symlink_components(&root)
        .map_err(|_| "invalid workspace")?;
    let owner = owner_key(
        gate.authorized(id)
            .map_err(|_| "session changed")?
            .user_id
            .filter(|v| *v > 0)
            .ok_or("unknown account")?,
    );
    let authorize = || -> Check<Session> {
        let session = gate.authorized(id).map_err(|_| "session changed")?;
        if session.user_id.map(owner_key).as_ref() != Some(&owner)
            || gate.running(id).map_err(|_| "session changed")?.is_some()
        {
            return Err("account or workspace changed");
        }
        Ok(session)
    };
    let read = || {
        authorize()?;
        Harness::read_closed_attempts(&root, "local-workspace", &owner, &input)
            .map_err(|_| "unavailable attempt history")
    };
    let attempts = read()?;
    let channel = format!("chat/{input}");
    if attempts.len() != turns.len()
        || !attempts.iter().zip(&turns).all(|(a, key)| {
            a.turn_id == *key
                && a.owner == owner
                && a.session == channel
                && a.reserved_at_ms > 0
                && CLOUD_ROUTES.contains(&a.route.as_str())
        })
    {
        return Err("original attempts differ");
    }
    let mut calls = HashSet::new();
    let mut unlisted = 0;
    let mut known = 0_i64;
    let mut unknown = 0;
    for a in &attempts {
        let usage = gate
            .auth
            .credits_usage_by_turn(&authorize()?.access_token, &a.turn_id)
            .map_err(|error| error.key())?;
        authorize()?;
        let status = state(&a.turn_id, &a.route, &usage);
        let amount = match status {
            "matched" => {
                if !calls.insert(usage.calls[0].chat_id) {
                    return Err("duplicate charge");
                }
                let value = usage.credits_consumed.ok_or("missing amount")?;
                known = known.checked_add(value).ok_or("invalid total")?;
                Some(value)
            }
            "unlisted" => {
                unlisted += 1;
                None
            }
            _ => {
                unknown += 1;
                None
            }
        };
        println!(
            "audit_attempt {}",
            json!({"turn":a.turn_id,"status":status,"points":amount})
        );
    }
    if read()? != attempts {
        return Err("changed attempts");
    }
    let result = settled(attempts.len(), calls.len(), unlisted, unknown);
    println!(
        "audit_summary {}",
        json!({
            "trial":trial,"input":input,"attempts":attempts.len(),
            "unlisted":unlisted,"unknown":unknown,"matched":calls.len(),
            "complete":result.is_ok(),"points":result.is_ok().then_some(known),
            "verified_points":(!calls.is_empty()).then_some(known),"closed":true
        })
    );
    result
}

#[test]
fn a_missing_call_is_distinct_from_a_verified_charge_and_from_a_conflicting_reply()
 {
    let id = uuid::Uuid::now_v7().to_string();
    let route = CLOUD_ROUTES[0];
    let mut usage = TurnCreditUsage {
        turn_id: id.clone(),
        call_count: Some(0),
        credits_consumed: Some(0),
        ..Default::default()
    };
    assert_eq!(state(&id, route, &usage), "unlisted");
    assert_eq!(state("wrong", route, &usage), "unknown");
    usage.credits_consumed = None;
    assert_eq!(state(&id, route, &usage), "unknown");
    usage.credits_consumed = Some(10);
    assert_eq!(state(&id, route, &usage), "unknown");
    usage.call_count = Some(1);
    assert_eq!(state(&id, route, &usage), "unknown");
    usage.calls = serde_json::from_value(
        json!([{"chatId":1,"modelName":route,"callStatus":"success",
        "promptTokens":8,"completionTokens":3,"creditConsumed":10}]),
    )
    .unwrap();
    assert_eq!(state(&id, route, &usage), "matched");
    usage.calls[0].credit_consumed = Some(0);
    assert_eq!(state(&id, route, &usage), "unknown");
    usage.call_count = Some(0);
    usage.credits_consumed = Some(0);
    assert_eq!(state(&id, route, &usage), "unknown");
}

// A rejected call is never a successful completion. A failed receipt can
// independently settle its cost when all scope and amount fields agree.
fn rejected_receipt(
    usage: &TurnCreditUsage,
    turn: &str,
    route: &str,
) -> Option<i64> {
    let [row] = usage.calls.as_slice() else {
        return None;
    };
    (usage.turn_id == turn
        && row.chat_id > 0
        && usage.call_count == Some(1)
        && matches_receipt(route, &row.model_name)
        && matches!(
            row.call_status.to_ascii_lowercase().as_str(),
            "failed" | "fail" | "error" | "rejected"
        )
        && row.prompt_tokens == Some(0)
        && row.completion_tokens == Some(0)
        && row.credit_consumed == Some(0)
        && usage.credits_consumed == Some(0))
    .then_some(row.chat_id)
}

#[test]
fn rejected_receipt_requires_explicit_failure_and_zero_amounts() {
    let mut usage = TurnCreditUsage {
        turn_id: "t".into(),
        call_count: Some(1),
        credits_consumed: Some(0),
        calls: vec![flowy_account::TurnCreditUsageCall {
            chat_id: 5,
            model_name: ROUTE.into(),
            prompt_tokens: Some(0),
            completion_tokens: Some(0),
            credit_consumed: Some(0),
            call_status: "FAILED".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(rejected_receipt(&usage, "t", ROUTE), Some(5));
    assert!(reconcile("t", &usage, ROUTE).is_none());
    assert!(rejected_receipt(&usage, "wrong", ROUTE).is_none());
    assert!(rejected_receipt(&usage, "t", "wrong").is_none());
    usage.calls[0].prompt_tokens = None;
    assert!(rejected_receipt(&usage, "t", ROUTE).is_none());
    usage.calls[0].prompt_tokens = Some(0);
    usage.calls[0].call_status = "pending".into();
    assert!(rejected_receipt(&usage, "t", ROUTE).is_none());
    usage.calls.clear();
    assert!(rejected_receipt(&usage, "t", ROUTE).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Read-only billing audit of an explicitly scoped closed Work trial"]
async fn live_work_audit() -> Check<()> {
    let trial = scoped_key("FLOWY_PA_TRIAL")?;
    let task = scoped_key("FLOWY_PA_TASK")?;
    let revision = std::env::var("FLOWY_PA_REVISION")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|r| *r > 0)
        .ok_or("invalid revision")?;
    let channel = format!("work/{task}/{revision}");
    let turns = std::env::var("FLOWY_PA_TURNS")
        .map_err(|_| "original turns required")?
        .split(',')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if turns.is_empty() || !valid_receipt_list(&turns) {
        return Err("invalid original scope");
    }
    let (ipc, epoch) = Window::signed("audit").await?;
    tokio::task::spawn_blocking(move||{
        let gate=&ipc.gate;
        let id=epoch.as_str().ok_or("epoch")?;
        let root=gate.store.root().join(trial);
        flowy_platform::persistence::ensure_no_symlink_components(&root).map_err(|_|"invalid workspace")?;
        let owner=owner_key(gate.authorized(id).map_err(|_|"session changed")?.user_id.filter(|v|*v>0).ok_or("unknown account")?);
        let authorize=||->Check<Session>{
            let s=gate.authorized(id).map_err(|_|"session changed")?;
            if s.user_id.map(owner_key).as_ref()!=Some(&owner)||gate.running(id).map_err(|_|"changed")?.is_some(){return Err("changed owner");}
            Ok(s)
        };
        let read=||{
            authorize()?;
            Harness::read_closed_attempts(&root,"local-workspace",&owner,&channel).map_err(|_|"unavailable attempt history")
        };
        let attempts=read()?;
        if attempts.len()!=turns.len()||!attempts.iter().zip(&turns).all(|(a,k)|a.turn_id==*k && a.owner==owner && a.session==channel && a.reserved_at_ms>0 && CLOUD_ROUTES.contains(&a.route.as_str())){return Err("changed attempts");}
        let mut calls=HashSet::new();
        let mut rejected=0usize;
        let mut points=0i64;
        for a in &attempts{
            let usage=gate.auth.credits_usage_by_turn(&authorize()?.access_token,&a.turn_id).map_err(|e|e.key())?;
            authorize()?;
            let call=if let Some(v)=reconcile(&a.turn_id,&usage,&a.route){
                points=points.checked_add(v[0]).ok_or("invalid amount")?;
                usage.calls[0].chat_id
            }else if let Some(call)=rejected_receipt(&usage,&a.turn_id,&a.route){
                rejected+=1;
                call
            }else{return Err("unconfirmed work receipt");};
            if !calls.insert(call){return Err("duplicate receipt");}
        }
        if read()?!=attempts{return Err("changed attempts");}
        println!("work_audit {}",json!({"attempts":calls.len(),"rejected":rejected,"points":points,"closed":true}));
        Ok(())
    }).await.map_err(|_|"interrupted audit")?
}
