//! Manual, opt-in verification on the isolated account. Do not log provider
//! bodies, the account, the raw model response or any credential.
use super::*;
use crate::{ipc::PaIpc, workspace::Running};
use flowy_pa_harness::Snapshot;
use std::{collections::HashSet, path::PathBuf, time::Instant};
use tokio::time::sleep;

type Check<T> = Result<T, &'static str>;
const LEAP: &str = "闰年二月有几天？";

// Only the shape, never the text or the file references supplied by a model.
fn tool_trace(context: &Context, call: &rpi_ai::types::ToolCall) -> Value {
    let written = context.messages.iter().rev().find_map(|m| {
        let rpi_ai::Message::ToolResult(result) = m else {
            return None;
        };
        if result.is_error
            || !matches!(result.tool_name.as_str(), "write" | "edit")
        {
            return None;
        }
        let receipt: Value = serde_json::from_str(&rpi_ai::Content::text_only(
            &result.content,
            "",
        ))
        .ok()?;
        receipt["path"].as_str().map(str::to_owned)
    });
    let validated = context
        .tools
        .iter()
        .find(|t| t.name == call.name)
        .and_then(|t| rpi_ai::validate_tool_arguments(t, call).ok());
    let args = validated.as_ref().unwrap_or(&call.arguments);
    let path = if call.name == "execute_action" {
        &args["json_args"]["path"]
    } else {
        &args["name"]
    };
    json!({"valid":validated.is_some(),"written":written.is_some(),"exact":written.as_ref().is_some_and(|p|path==p),
        "show":args["action_name"]=="core:show_file","object":args["json_args"].is_object(),"string":args["json_args"].is_string(),
        "fields":args.as_object().map(serde_json::Map::len),"nested":args["json_args"].as_object().map(serde_json::Map::len),
        "relative":path.as_str().is_some_and(|s|s.starts_with("./")||s.starts_with(".\\"))})
}

pub(super) fn call_shape(
    turn: &str,
    context: &Context,
    message: &AssistantMessage,
    mut outcome: Value,
) -> Value {
    outcome["web_search_available"] =
        json!(context.tools.iter().any(|t| t.name == "WebSearch"));
    outcome["web_fetch_available"] =
        json!(context.tools.iter().any(|t| t.name == "WebFetch"));
    if let Some(verified) = network::observe(turn, context) {
        outcome["verifiedWeb"] = json!(verified);
    }
    if let Some(web) = quick::observe(turn, context) {
        outcome["quickWeb"] = web;
    }
    if let Some(rpi_ai::Message::ToolResult(result)) = context.messages.last()
        && result.tool_name == "execute_action"
        && !result.is_error
        && history::first_page(context, &result.tool_call_id)
        && let Ok(page) = serde_json::from_str::<Value>(
            &rpi_ai::Content::text_only(&result.content, ""),
        )
    {
        if page == json!({"items":[],"nextCursor":null}) {
            outcome["historyEmpty"] = json!(true);
        } else if let Some(id) = page["items"][0]["messageId"].as_str()
            && uuid::Uuid::parse_str(id)
                .is_ok_and(|id| id.get_version_num() == 7)
        {
            outcome["historyHead"] = json!(id);
        }
    }
    for item in &message.content {
        let rpi_ai::Content::ToolCall(call) = item else {
            continue;
        };
        if matches!(call.name.as_str(), "execute_action" | "read") {
            println!(
                "live_file_shape {}",
                json!({"turn":turn,"kind":call.name,"shape":tool_trace(context,call)})
            );
        }
        if call.name == "execute_action"
            && call.arguments["action_name"] == "morning-brief:generate"
        {
            outcome["briefAction"] = json!(true);
        }
        if call.name == "execute_action"
            && call.arguments["action_name"] == "morning-brief:history"
        {
            outcome["briefHistory"] = json!(true);
        }
        if call.name != "chat_start" {
            continue;
        }
        let args = &call.arguments;
        let present =
            |k: &str| args[k].as_str().is_some_and(|v| !v.trim().is_empty());
        let shape = json!({"turn":turn,"title":present("title"),"brief":present("brief"),
            "parameters":args.as_object().map(serde_json::Map::len),
            "upload_count":args["upload_ids"].as_array().map(Vec::len),
            "depth_valid":args.get("depth").is_none_or(|v|matches!(v.as_str(),Some("quick"|"standard"|"deep")))});
        println!("live_start_shape {shape}");
    }
    outcome
}

fn leap_answer(text: &str) -> bool {
    // This narrow check deliberately sends longer or ambiguous answers for review.
    let compact: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '*')
        .collect();
    let sentence = compact.trim_end_matches(['。', '.', '!', '！']);
    let sentence =
        if let Some((leap, common)) = sentence.split_once(['，', ',']) {
            let Some(rest) = common.strip_prefix("平年") else {
                return false;
            };
            let days = ["的二月份", "二月份", "的二月", "二月", "2月"]
                .into_iter()
                .find_map(|month| rest.strip_prefix(month))
                .unwrap_or(rest);
            if !leap.starts_with("闰年")
                || !matches!(
                    days.strip_prefix(['有', '是', '为']).unwrap_or(days),
                    "28天" | "二十八天"
                )
            {
                return false;
            }
            leap
        } else {
            sentence
        };
    if matches!(sentence, "29" | "二十九") {
        return true;
    }
    let head = [
        "闰年的二月份",
        "闰年二月份",
        "闰年的二月",
        "闰年二月",
        "闰年2月",
        "二月",
        "2月",
    ]
    .iter()
    .find_map(|s| sentence.strip_prefix(s))
    .unwrap_or(sentence);
    let answer = head.strip_prefix(['有', '是', '为']).unwrap_or(head);
    matches!(answer, "29天" | "二十九天")
}

#[test]
fn leap_answer_distinguishes_numbers_and_negation() {
    for valid in [
        "闰年二月有 29 天。",
        "闰年二月有 29 天，平年是 28 天。",
        "闰年二月有29天，平年28天。",
        "闰年二月有29天，平年的二月为28天。",
        "**二十九天**",
        "闰年 2 月是29天。",
        "29",
    ] {
        assert!(leap_answer(valid), "{valid}");
    }
    for invalid in [
        "129天",
        "不是29天，是28天",
        "并非二十九天",
        "29 还是 28？",
        "29个月",
        "闰年二月有 29 天，平年是 29 天。",
        "闰年二月有 29 天，平年不是 28 天。",
        "闰年二月有 29 天，平年 28 天吗？",
        "闰年二月有 28 天，平年是 29 天。",
        "闰年二月有 29 天，平年是 28 天，这不对。",
        "29天吗？",
        "3290",
        "不是29",
    ] {
        assert!(!leap_answer(invalid), "{invalid}");
    }
}

mod audit;
mod brief;
mod documents;
mod history;
mod network;
mod quick;
mod reminder;
#[cfg(test)]
pub(crate) mod research;
mod statement;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Requires a prior isolated Main trial and read-only billing authorization"]
async fn live_trial_audit() -> Check<()> {
    audit::check().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Requires an isolated approved account for a paid Main history query"]
async fn live_history() -> Check<()> {
    history::verify().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Requires an isolated approved account for four paid Main inputs"]
async fn live_reminder() -> Check<()> {
    reminder::verify().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Requires an isolated approved account for a paid morning brief test"]
async fn live_brief() -> Check<()> {
    brief::verify().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account, one public topic and a paid inference window required"]
async fn live_network() -> Check<()> {
    network::verify().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required for three quick web lookups"]
async fn live_quick() -> Check<()> {
    quick::verify().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required for one delegated multi-source research task"]
async fn live_research() -> Check<()> {
    research::verify().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Read-only statement comparison on the approved test account"]
async fn live_statement() -> Check<()> {
    statement::check().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Read-only personal call comparison for two completed isolated publications"]
async fn live_brief_statement() -> Check<()> {
    statement::brief_costs().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_pair() -> Check<()> {
    documents::pair::pair().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_revision() -> Check<()> {
    documents::revision::revision().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_attachment() -> Check<()> {
    documents::attachment().await
}

fn req(epoch: &Value, body: Value) -> Value {
    json!({"v":1,"requestId":uuid::Uuid::now_v7().to_string(),"epoch":epoch,"body":body})
}
fn data(result: Result<Value, String>) -> Check<Value> {
    let mut reply = result.map_err(|_| "command failed")?;
    if reply["ok"] != true {
        return Err("command rejected");
    }
    Ok(reply["data"].take())
}

struct Window {
    ipc: PaIpc,
    epoch: Value,
    gateway: Gateway,
    workspace: PathBuf,
    discovery: Option<Arc<std::sync::atomic::AtomicBool>>,
}

fn bounded(mut gateway: Gateway, limit: usize) -> Check<Gateway> {
    if limit > REQUEST_LIMIT
        || gateway.requests() != 0
        || gateway.0.priority != CLOUD_ROUTES
    {
        return Err("invalid request window");
    }
    Arc::get_mut(&mut gateway.0)
        .ok_or("already in use")?
        .request_limit = Some(limit);
    Ok(gateway)
}

impl Window {
    async fn signed(scenario: &str) -> Check<(PaIpc, Value)> {
        if std::env::var("FLOWY_PA_LIVE_SCENARIO").as_deref() != Ok(scenario) {
            return Err("manual approval required");
        }
        let expected = std::env::var("FLOWY_VERIFY_ADDR")
            .map_err(|_| "test account required")?;
        if !flowy_account::valid_email(&expected) {
            return Err("test account required");
        }
        let root =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("workspace")?)
                .join("FlowyPA-Verification")
                .join("backend-v1");
        if !root.is_absolute() {
            return Err("workspace");
        }
        flowy_platform::persistence::ensure_no_symlink_components(&root)
            .map_err(|_| "workspace")?;
        let auth = AuthClient::new(flowy_account::Config {
            base_url: DEFAULT_BASE_URL.into(),
            channel: DEFAULT_CHANNEL.into(),
            app: DEFAULT_APP.into(),
            invite_code: String::new(),
        });
        let ipc = PaIpc::with_auth(root, auth);
        let signed =
            data(ipc.pa_session_get(req(&Value::Null, json!({}))).await)?;
        if signed["state"] != "signedIn" {
            return Err("sign-in required");
        }
        let epoch = signed["epoch"].clone();
        let id = epoch.as_str().ok_or("missing epoch")?.to_owned();
        let current =
            ipc.gate.authorized(&id).map_err(|_| "session changed")?;
        if flowy_account::normalize_email(&current.email)
            != flowy_account::normalize_email(&expected)
        {
            return Err("wrong test account");
        }
        Ok((ipc, epoch))
    }

    async fn start(scenario: &str, limit: usize) -> Check<Self> {
        if scenario == "recheck" || limit == 0 {
            return Err("wrong verification mode");
        }
        let (mut ipc, epoch) = Self::signed(scenario).await?;
        let discovery = (scenario == "network")
            .then(|| network::track(&mut ipc))
            .transpose()?;
        let gate = ipc.gate.clone();
        let id = epoch.as_str().ok_or("missing epoch")?.to_owned();
        // A previous commission with the same subject would make an
        // otherwise unambiguous revision ambiguous. Keep its evidence.
        let trial = matches!(
            scenario,
            "pair"
                | "revision"
                | "brief"
                | "network"
                | "quick"
                | "reminder"
                | "history"
                | "research"
        )
        .then(uuid::Uuid::now_v7);
        let mut workspace = gate.store.root().to_owned();
        if let Some(trial) = trial {
            workspace.push(trial.to_string());
            std::fs::create_dir(&workspace)
                .map_err(|_| "new trial directory")?;
        }
        let root = workspace.clone();
        let gateway = tokio::task::spawn_blocking(move || -> Check<Gateway> {
            let session =
                gate.authorized(&id).map_err(|_| "session changed")?;
            let catalog = gate
                .auth
                .available_models(&session.access_token)
                .map_err(|_| "catalog unavailable")?;
            let gateway = bounded(
                Gateway::for_session(
                    &gate.auth,
                    gate.store.root(),
                    &session,
                    &catalog,
                )
                .map_err(|_| "no permitted route")?,
                limit,
            )?;
            gate.install(&id, || Running::open(gateway.clone(), &root))
                .map_err(|_| "workspace unavailable")?;
            Ok(gateway)
        })
        .await
        .map_err(|_| "startup failed")??;
        println!(
            "live_start {}",
            json!({"scenario":scenario,"trial":trial.map(|id|id.to_string()),"max":limit,"generation_verified":ipc.gate.authorized(epoch.as_str().ok_or("missing epoch")?).is_ok(),"allowed":gateway.0.routes.lock().unwrap().iter().map(|m|&m.id).collect::<Vec<_>>()})
        );
        Ok(Self {
            ipc,
            epoch,
            gateway,
            workspace,
            discovery,
        })
    }

    async fn submit(
        &self,
        key: &str,
        text: &str,
        uploads: &[String],
    ) -> Check<()> {
        let input = json!({"inputId":key,"taskId":null,"expectedRevision":null,"kind":"message","text":text,"uploadIds":uploads,"waitId":null});
        println!("live_intent {}", json!({"id":key}));
        let attempt = self.ipc.pa_input_submit(req(&self.epoch, input)).await;
        let query = self
            .ipc
            .pa_input_get(req(&self.epoch, json!({"inputId":key})))
            .await;
        audit::confirm_input(key, attempt, query)
    }

    fn snapshot(&self) -> Check<Snapshot> {
        let id = self.epoch.as_str().ok_or("epoch")?;
        self.ipc
            .gate
            .authorized(id)
            .map_err(|_| "session changed")?;
        let active = self
            .ipc
            .gate
            .running(id)
            .map_err(|_| "not active")?
            .ok_or("closed")?;
        if !Arc::ptr_eq(&active.gateway.0, &self.gateway.0) {
            return Err("rebound");
        }
        self.ipc
            .gate
            .workspace
            .snapshot(&self.ipc.gate, id)
            .map(|(_, s)| s)
            .map_err(|_| "snapshot")
    }

    async fn wait(
        &self,
        seconds: u64,
        ready: impl Fn(&Snapshot) -> bool,
    ) -> Check<Snapshot> {
        let started = Instant::now();
        let mut seen = 0;
        loop {
            let view = self.snapshot()?;
            let count = self.gateway.requests();
            if seen != count {
                seen = count;
                println!(
                    "live_step {}",
                    json!({"attempts":count,"elapsed_ms":started.elapsed().as_millis(),"tasks":view.tasks.iter().map(|t|(&t.status,t.revision,t.received)).collect::<Vec<_>>()})
                );
            }
            if ready(&view) {
                return Ok(view);
            }
            if started.elapsed() >= Duration::from_secs(seconds) {
                return Err("timed out");
            }
            sleep(Duration::from_millis(80)).await;
        }
    }

    async fn settle(&self, keys: &[String]) -> Check<()> {
        let gw = self.gateway.clone();
        let mut keys = keys.to_vec();
        if let Ok(view) = self.snapshot() {
            for task in view
                .tasks
                .iter()
                .filter(|task| keys.contains(&task.source))
                .collect::<Vec<_>>()
            {
                for revision in 1..=task.revision {
                    keys.push(format!("work/{}/{revision}", task.id));
                    keys.push(format!("report/{}/{revision}", task.id));
                }
            }
        }
        keys.sort();
        keys.dedup();
        tokio::task::spawn_blocking(move ||{
            if !gw.wait_for_idle(Duration::from_secs(10)){return Err("still streaming")}
            let ids=gw.turn_ids();
            if ids.is_empty() || ids.len()!=gw.requests() || !valid_receipt_list(&ids){return Err("unconfirmed attempts")}
            println!("live_window {}",json!({"turns":ids}));
            let mut refs=BTreeMap::new();
            for key in &keys {
                for attempt in gw.recorded_attempts(key).map_err(|_|"attempt lookup")?{
                    if ids.contains(&attempt.turn_id) && refs.insert(attempt.turn_id.clone(),attempt).is_some(){return Err("duplicate attribution")}
                }
            }
            let mut unique=HashSet::new();
            let mut complete=true;
            let mut points=0_i64;
            for id in &ids {
                let Some(attempt)=refs.get(id) else {
                    println!("live_unattributed {}", json!({"turn":id}));
                    complete=false;
                    continue;
                };
                let outcome={
                    let book=gw.0.turns.lock().map_err(|_|"attempts")?;
                    let turn=book.recent.iter().find(|t|t.id==*id).ok_or("missing turn")?;
                    if turn.route!=attempt.route || turn.inference!=attempt.inference || attempt.reserved_at_ms==0 {return Err("different attempt")}
                    turn.outcome.clone()
                };
                println!("live_attempt {}",json!({"turn":id,"source":attempt.session,"time":attempt.reserved_at_ms,"route":attempt.route,"inference":attempt.inference,"outcome":outcome}));
                let bill=read_charge(&gw.0.auth,||gw.session().ok(),id,&attempt.route);
                if let Some((charge,call))=bill{
                    let known=call>0 && unique.insert(call) && outcome.as_ref().is_some_and(|o|o.get("error").is_none() && o.get("stop").is_some());
                    complete &=known;
                    if known{points=points.checked_add(charge).ok_or("invalid charge")?}
                }else{complete=false}
            }
            if ids!=gw.turn_ids() || gw.requests()!=ids.len() || gw.check_owner().is_err(){return Err("window changed")}
            println!("live_usage {}",json!({"attempts":ids.len(),"matched":unique.len(),"complete":complete,"points":complete.then_some(points)}));
            complete.then_some(()).ok_or("receipt reconciliation pending")
        }).await.map_err(|_|"billing interrupted")?
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reading_prior_attempts_cannot_recover_unrelated_work() {
    use super::{
        routing_tests::{closed_snapshot, local_gateway},
        work_tests::receive,
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let harness = crate::client::open_account_harness(
        &gateway,
        root,
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    let input = harness.submit("first").unwrap();
    let (open, turn, _) = receive(&listener).await;
    let queued = harness.submit("unrelated").unwrap();
    drop(harness);
    let before = closed_snapshot(root).await;
    drop(open);
    let state = |s: &Snapshot, key: &str| {
        s.messages
            .iter()
            .find(|m| m.id == key)
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(state(&before, &input), "running");
    assert_eq!(state(&before, &queued), "queued");
    let (_auth, billing, other, _) = local_gateway();
    billing.set_nonblocking(true).unwrap();
    let rows = Harness::read_closed_attempts(
        root,
        "local-workspace",
        other.owner(),
        &input,
    )
    .unwrap();
    assert!(
        Harness::read_closed_attempts(
            root,
            "local-workspace",
            &owner_key(2),
            &input
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].turn_id, turn);
    let after = closed_snapshot(root).await;
    assert_eq!(state(&after, &queued), "queued");
    assert_eq!(state(&after, &input), "running");
    assert_eq!(other.requests(), 0);
    assert_eq!(
        billing.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Read-only reconciliation on the approved test account"]
async fn live_recheck() -> Check<()> {
    let key = std::env::var("FLOWY_PA_INPUT")
        .map_err(|_| "missing original input")?;
    let prior = std::env::var("FLOWY_PA_TURNS")
        .map_err(|_| "missing original attempts")?;
    let ids = prior.split(',').map(str::to_owned).collect::<Vec<_>>();
    if !valid_receipt_list(&ids)
        || ids.is_empty()
        || uuid::Uuid::parse_str(&key).is_err()
    {
        return Err("invalid receipt scope");
    }
    let (ipc, epoch) = Window::signed("recheck").await?;
    tokio::task::spawn_blocking(move||{
        let gate=&ipc.gate;
        let id=epoch.as_str().ok_or("epoch")?;
        let authorize=||gate.authorized(id).ok();
        let session=authorize().ok_or("session changed")?;
        let owner=owner_key(session.user_id.filter(|id|*id>0).ok_or("unknown account")?);
        let root=gate.store.root();
        let view=Harness::read_snapshot(root,"local-workspace").map_err(|_|"closed snapshot")?;
        let old=view.input_get(&key).map_err(|_|"input unavailable")?;
        if old.message_id.as_ref()!=Some(&key) || !view.messages.iter().any(|m| m.id==key && m.text==LEAP){return Err("wrong input")}
        let answer=view.messages.iter().any(|m|m.reply_to.as_deref()==Some(&key) && m.origin=="main" && leap_answer(&m.text));
        let attempts=Harness::read_closed_attempts(root,"local-workspace",&owner,&key).map_err(|_|"local attempts")?;
        println!("live_start {}",json!({"scenario":"recheck","max":0,"allowed":[]}));
        if attempts.len()!=ids.len() || !attempts.iter().zip(&ids).all(|(a,id)|a.turn_id==*id&&a.owner==owner&&a.session==format!("chat/{key}")&&a.reserved_at_ms>0&&CLOUD_ROUTES.contains(&a.route.as_str())){return Err("original attempts differ")}
        let mut calls=HashSet::new();
        let mut total=0i64;
        for a in attempts{
            let (charge,call)=read_charge(&gate.auth,authorize,&a.turn_id,&a.route).ok_or("pending")?;
            if call<=0 || !calls.insert(call){return Err("ambiguous model charge")}
            total=total.checked_add(charge).ok_or("amount")?;
        }
        authorize().ok_or("account changed")?;
        let running=gate.running(id).map_err(|_|"session changed")?;
        let requests=running.as_ref().map_or(0,|r|r.gateway.requests());
        if running.is_some(){return Err("unexpected running workspace")}
        let confirmed=Harness::read_closed_attempts(root,"local-workspace",&owner,&key).map_err(|_|"local attempts")?;
        if !confirmed.iter().map(|a|&a.turn_id).eq(ids.iter()){return Err("attempts changed")}
        println!("live_recheck {}",json!({"prior":ids.len(),"matched":calls.len(),"points":total,"after_restart":true,"new_requests":requests,"closed":running.is_none(),"answer_29":answer}));
        answer.then_some(()).ok_or("answer requires independent review")
    }).await.map_err(|_|"billing interrupted")?
}

fn read_charge(
    auth: &AuthClient,
    authorize: impl Fn() -> Option<Session>,
    id: &str,
    route: &str,
) -> Option<(i64, i64)> {
    for delay in [0, 1, 3, 6] {
        std::thread::sleep(Duration::from_secs(delay));
        let session = authorize()?;
        let usage = match auth.credits_usage_by_turn(&session.access_token, id)
        {
            Ok(usage) => usage,
            Err(AuthError::Transport) => continue,
            Err(_) => return None,
        };
        authorize()?;
        if usage.calls.is_empty() && delay < 6 {
            continue;
        }
        let call = usage.calls.first()?;
        let values = reconcile(id, &usage, route);
        let alias =
            Some(call.model_name.as_str()) == route.strip_prefix("AIPC-");
        println!(
            "live_receipt {}",
            json!({"turn":id,"matched":values.is_some(),"same_turn":usage.turn_id==id,"count":usage.call_count,"rows":usage.calls.len(),"route_exact":call.model_name==route,"short_name":alias,"success":call.call_status.eq_ignore_ascii_case("success"),"charge_matches":call.credit_consumed==usage.credits_consumed,"input":call.prompt_tokens,"output":call.completion_tokens,"credits":call.credit_consumed})
        );
        return values.map(|values| (values[0], call.chat_id));
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_bounded_multi_route_window_has_no_unmetered_retry() {
    use super::{
        routing_tests::local_gateway,
        work_tests::{receive, respond},
    };
    let (_root, listener, gateway, models) = local_gateway();
    let gateway = bounded(gateway, 2).unwrap();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let ctx = Context::new(vec![rpi_ai::Message::User(
        rpi_ai::UserMessage::new("test".to_owned(), 0),
    )]);
    let stream = gateway.stream();
    let mut first =
        stream(&gateway.model(), &ctx, &SimpleStreamOptions::default());
    let mut turns = vec![];
    for route in &CLOUD_ROUTES[..2] {
        let (socket, id, request) = receive(&listener).await;
        assert_eq!(request["model"], *route);
        turns.push(id);
        respond(socket, 503, r#"{"error":{"code":"model_unavailable"}}"#);
    }
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), first.next()).await,
        Ok(Some(Event::Error { .. }))
    ));
    let (model, work) =
        gateway.work_resolver()("same", 1, flowy_pa_harness::Depth::Standard)
            .unwrap();
    let mut late = work(
        &model,
        &ctx,
        &SimpleStreamOptions {
            session_id: Some("work/same/1".into()),
            ..Default::default()
        },
    );
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), late.next()).await,
        Ok(Some(Event::Error { .. }))
    ));
    assert_eq!(gateway.requests(), turns.len());
    assert_eq!(gateway.turn_ids(), turns);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_leap_year() -> Check<()> {
    let window = Window::start("leap", 4).await?;
    let key = uuid::Uuid::now_v7().to_string();
    let result = async {
        window.submit(&key, LEAP, &[]).await?;
        window
            .wait(145, |s| {
                s.messages.iter().any(|m| {
                    m.id == key
                        && matches!(m.status.as_str(), "done" | "interrupted")
                })
            })
            .await
    }
    .await;
    let valid = result.as_ref().is_ok_and(|s| {
        s.messages.iter().any(|m| {
            m.reply_to.as_deref() == Some(&key)
                && m.origin == "main"
                && leap_answer(&m.text)
        }) && !s.tasks.iter().any(|t| t.source == key)
    });
    println!(
        "live_answer {}",
        json!({"answer_29":valid,"terminal":result.is_ok()})
    );
    window.settle(&[key]).await?;
    valid.then_some(()).ok_or("leap answer missing")
}
