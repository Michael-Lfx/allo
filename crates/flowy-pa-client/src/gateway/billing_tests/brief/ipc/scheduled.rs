use super::*;
use crate::{
    due::schedule::{self, Check, Effect, Notification, Notifications},
    gateway::{CLOUD_ROUTES, Gateway, RoutePolicy, owner_key},
};
use flowy_account::SessionStore;
use std::sync::Mutex;

mod overlap;

// Keep the real login watcher idle while the test advances the due clock.
const DUE: &str = "2100-03-01T01:00:00Z";

#[derive(Default)]
struct LostReceipt(Mutex<Vec<String>>);

impl Notifications for LostReceipt {
    fn send(&self, message: &str) -> Result<bool, String> {
        self.0.lock().unwrap().push(message.to_string());
        Err("receipt interrupted".into())
    }
}

async fn sign_out(pa: Arc<PaIpc>, epoch: Value, root: &Path) {
    let reply = pa.pa_logout(request(&epoch, json!({}))).await.unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    drop(pa);
    closed_snapshot(root).await;
}

async fn create_plan(root: &Path, id: &str) {
    let (pa, epoch, account) = login(root, 2).await;
    let plan = json!({
        "expectedRevision":"0","plan":{"planId":id,"kind":"dailyBrief",
            "text":null,"mode":"active","startDate":"2100-03-01","time":"09:00",
            "timeZone":"Asia/Shanghai","graceSeconds":"3600","notify":true}
    });
    let reply = pa.pa_schedule_save(request(&epoch, plan)).await.unwrap();
    assert_eq!(reply["data"]["revision"], "1", "{reply}");
    assert_eq!(reply["data"]["nextAt"], DUE);
    no_request(&account);
    sign_out(pa, epoch, root).await;
}

// Use the confirmed second login and its actual store. Only the model
// transport and its routes come from the isolated loopback fixture.
pub(super) async fn payer(root: &Path) -> (Gateway, TcpListener, Value) {
    let (pa, epoch, account) = login(root, 1).await;
    let session = pa
        .gate
        .authorized(epoch.as_str().unwrap())
        .unwrap_or_else(|_| panic!("payer missing"));
    assert_eq!(session.user_id, Some(1));
    let auth = pa.gate.auth.clone();
    let store = SessionStore::for_config(root.into(), auth.config());
    drop(pa);
    closed_snapshot(root).await;
    no_request(&account);
    let (_fixture, listener, sample, models) = local_gateway();
    listener.set_nonblocking(true).unwrap();
    let mut gateway = Gateway::assemble(
        auth,
        store,
        &session,
        owner_key(session.user_id.unwrap()),
        None,
        RoutePolicy {
            routes: &CLOUD_ROUTES,
            required_level: 1,
            request_limit: Some(2),
        },
    )
    .unwrap();
    let binding = Arc::get_mut(&mut gateway.0).unwrap();
    binding.http = sample.0.http.clone();
    binding.model = models[0].clone();
    *binding.routes.get_mut().unwrap() = models;
    (gateway, listener, epoch)
}

fn propose(socket: std::net::TcpStream, payload: &Value, task: &str) {
    let tools = payload["tools"]
        .as_array()
        .expect("a proactive run needs its publication tool");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["function"]["name"], "brief_publish");
    let user = payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();
    let raw = user["content"]
        .as_str()
        .or_else(|| user["content"][0]["text"].as_str())
        .unwrap();
    let input: Value = serde_json::from_str(raw).unwrap();
    let item = &input[0];
    assert_eq!(item["id"], task);
    assert_eq!(item["ref"], "item:1");
    let args = json!({"text":"请查看[需要你答复的问题](item:1)。","items":[{"id":task,"fingerprint":item["fingerprint"]}]});
    let tool = json!({"index":0,"id":"publish","type":"function","function":{"name":"brief_publish","arguments":args.to_string()}});
    let data = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[tool]},"finish_reason":"tool_calls"}]});
    respond(socket, 200, &format!("data: {data}\n\ndata: [DONE]\n\n"));
}
async fn run_period(
    root: &Path,
    id: &str,
    task: &str,
    alerts: &LostReceipt,
) -> (String, String, String) {
    let (gateway, listener, _) = payer(root).await;
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let work = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let plan = schedule::load(&h, id).unwrap();
    let now = DUE.parse().unwrap();
    let since = "2100-03-01T00:59:59Z".parse().unwrap();
    let tick = || schedule::check(&h, &work, alerts, &plan, now, since);
    assert_eq!(tick().await.unwrap(), Check::Pending);
    let (socket, turn, payload) = receive(&listener).await;
    assert!(payload["messages"].to_string().contains(task));
    assert_eq!(tick().await.unwrap(), Check::Pending);
    propose(socket, &payload, task);
    let message = timeout(Duration::from_secs(6), async {
        loop {
            match tick().await.unwrap() {
                Check::Pending => sleep(Duration::from_millis(15)).await,
                Check::Recorded(Effect::Delivered {
                    message_id,
                    notification: Notification::Unknown,
                }) => break message_id,
                other => panic!("unexpected schedule effect {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    let updated = schedule::load(&h, id).unwrap();
    assert_eq!(
        schedule::check(&h, &work, alerts, &updated, now, since)
            .await
            .unwrap(),
        Check::Idle
    );
    assert_eq!(tick().await.unwrap(), Check::Idle);
    let op = Operation::Daily {
        schedule_id: id.into(),
        day: "2100-03-01".into(),
    };
    let (published, source) = work.publication(&op).unwrap();
    assert_eq!(published, message);
    assert_eq!(gateway.requests(), 1);
    no_request(&listener);
    drop((h, work, gateway));
    let view = closed_snapshot(root).await;
    assert_eq!(view.messages.iter().filter(|v| v.id == message).count(), 1);
    (message, source, turn)
}

fn scheduled_bill(service: TcpListener, turn: String) {
    response(&service, "GET /credits/balance ", json!({"balance":120}));
    for (start, end) in [
        ("2100-02-23T00:00:00Z", "2100-03-01T23:59:59.999Z"),
        ("2100-03-01T00:00:00Z", "2100-03-01T12:00:00Z"),
    ] {
        response(
            &service,
            "GET /credits/consumptionStats?",
            json!({"dim":"day","startTime":start,"endTime":end,"total":4}),
        );
    }
    response(
        &service,
        "GET /model/calls?page=1&pageSize=200 ",
        json!({"total":1,"list":[
          {"chat_id":31,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":4,"created_at":DUE}
        ]}),
    );
    response(
        &service,
        &format!("GET /credits/usageByTurn?turnId={turn} "),
        json!({
            "turnId":turn, "callCount":1,"creditsConsumed":70,
            "calls":[{"chatId":31,"modelName":IDS[0],"channelModelId":17,
                "creditConsumed":70,"callStatus":"SUCCESS","createdAt":DUE}]
        }),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn first_daily_trigger_uses_current_payer_after_switch_and_lost_alert() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let task = waiting_task(root).await;
    let id = uuid::Uuid::now_v7().to_string();
    create_plan(root, &id).await;
    let alerts = LostReceipt::default();
    let (message, source, turn) = run_period(root, &id, &task, &alerts).await;
    assert_eq!(*alerts.0.lock().unwrap(), vec![message.clone()]);
    for user in [2, 1, 2] {
        let attempts = Harness::read_closed_attempts(
            root,
            "local-workspace",
            &owner_key(user),
            &source,
        )
        .unwrap();
        assert_eq!(attempts.len(), usize::from(user == 1));
        if let Some(item) = attempts.first() {
            assert_eq!(item.turn_id, turn);
            assert_eq!(item.session, source);
            assert_eq!(item.owner, owner_key(user));
        }
        let (pa, epoch, account) = login(root, user).await;
        let history = pa
            .pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await
            .unwrap();
        let items = history["data"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["messageId"], message);
        assert_eq!(items[0]["sources"][0]["taskId"], task);
        assert_eq!(items[0]["period"], "2100-03-01");
        assert_eq!(items[0]["text"], "请查看需要你答复的问题。");
        let plans = pa
            .pa_schedules_get(request(
                &epoch,
                json!({"planId":id,"cursor":null}),
            ))
            .await
            .unwrap();
        let saved = &plans["data"]["items"][0];
        assert_eq!(saved["lastPeriod"], "2100-03-01");
        assert_eq!(
            saved["lastEffect"],
            json!({"state":"delivered","messageId":message,"notification":"unknown"})
        );
        no_request(&account);
        let query = pa.pa_usage_get(request(
            &epoch,
            json!({"period":"month","briefMessageId":message}),
        ));
        let result = if user == 1 {
            let service = account.try_clone().unwrap();
            let turn = turn.clone();
            let bill =
                std::thread::spawn(move || scheduled_bill(service, turn));
            let result = query.await.unwrap();
            bill.join().unwrap();
            result
        } else {
            query.await.unwrap()
        };
        assert_eq!(result["ok"], true, "{result}");
        let brief = &result["data"]["brief"];
        let amount = |n| {
            if user == 1 {
                json!({"state":"complete","value":n})
            } else {
                json!({"state":"unknown","value":null})
            }
        };
        assert_eq!(brief["calls"], amount("1"));
        assert_eq!(brief["spent"], amount("4"));
        assert!(!result.to_string().contains(&turn));
        assert!(!result.to_string().contains(&source));
        no_request(&account);
        sign_out(pa, epoch, root).await;
    }
    assert_eq!(alerts.0.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn completed_inference_without_publication_is_a_terminal_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    waiting_task(root).await;
    let id = uuid::Uuid::now_v7().to_string();
    create_plan(root, &id).await;
    let (gateway, listener, _) = payer(root).await;
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let work = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let plan = schedule::load(&h, &id).unwrap();
    let now = DUE.parse().unwrap();
    let alerts = LostReceipt::default();
    let tick = || schedule::check(&h, &work, &alerts, &plan, now, now);
    assert_eq!(tick().await.unwrap(), Check::Pending);
    let (socket, _, _) = receive(&listener).await;
    let data = json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]});
    respond(socket, 200, &format!("data: {data}\n\ndata: [DONE]\n\n"));
    let effect = timeout(Duration::from_secs(3), async {
        loop {
            let e = tick().await.unwrap();
            if e != Check::Pending {
                return e;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("explicit refusal stayed pending");
    assert_eq!(effect, Check::Recorded(Effect::Failed));
    assert_eq!(tick().await.unwrap(), Check::Idle);
    assert_eq!(gateway.requests(), 1);
    assert!(alerts.0.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_newly_active_plan_cannot_pay_for_the_previous_due_time() {
    use crate::due::{BriefWork, Grant, WorkInput, WorkResult};
    struct Move<'a> {
        work: &'a WorkspaceWork,
        h: &'a flowy_pa_harness::Harness,
        plan: schedule::Schedule,
    }
    impl BriefWork for Move<'_> {
        fn current(&self) -> Option<Grant> {
            self.work.current()
        }
        async fn start(&self, input: WorkInput) -> WorkResult {
            let mut moved = self.plan.plan.clone();
            moved.start_date = "2100-03-02".into();
            schedule::save(self.h, moved, self.plan.revision).unwrap();
            self.work.start(input).await
        }
        async fn lookup(&self, input: WorkInput) -> WorkResult {
            self.work.lookup(input).await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    waiting_task(root).await;
    let id = uuid::Uuid::now_v7().to_string();
    create_plan(root, &id).await;
    let (gateway, listener, _) = payer(root).await;
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let work = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let plan = schedule::load(&h, &id).unwrap();
    let now = DUE.parse().unwrap();
    let alerts = LostReceipt::default();
    let moving = Move {
        h: &h,
        work: &work,
        plan: plan.clone(),
    };
    let _ = schedule::check(&h, &moving, &alerts, &plan, now, now)
        .await
        .unwrap();
    assert_eq!(schedule::load(&h, &id).unwrap().revision, plan.revision + 1);
    listener.set_nonblocking(true).unwrap();
    for _ in 0..50 {
        if gateway.requests() > 0 {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    no_request(&listener);
    assert_eq!(gateway.requests(), 0);
}
