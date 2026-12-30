use super::*;
use std::io::Write;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn same_text_briefs_follow_the_call_month_across_two_pages() {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), 1).await;
    let feb = "2028-02-29T23:59:59.999Z";
    let mar = "2028-03-01T00:00:00Z";
    for (index, period, conflict_receipt, amount) in [
        (0, "month", None, None),
        (0, "days14", None, Some("4")),
        (1, "month", None, Some("11")),
        (1, "days14", None, Some("11")),
        (1, "month", Some(mar), None),
        (1, "days14", Some(mar), None),
        (1, "days14", Some(feb), None),
    ] {
        let (message, turn) = pair[index].clone();
        let server = listener.try_clone().unwrap();
        let worker = std::thread::spawn(move || {
            account_window(&server, period == "month");
            let row = |chat, cost, at: &str| {
                json!({"chat_id":chat,"model_name":IDS[0],"channel_model_id":17,
                    "credit_consumed":cost,"created_at":at})
            };
            let mut first: Vec<_> =
                (33..=231).rev().map(|n| row(n, 1, AT)).collect();
            first.push(row(32, 11, mar));
            response(
                &server,
                "GET /model/calls?page=1&pageSize=200 ",
                json!({"total":201,"list":first}),
            );
            // Neither row may win, even if the receipt matches that row.
            let last =
                row(if conflict_receipt.is_some() { 32 } else { 31 }, 4, feb);
            response(
                &server,
                "GET /model/calls?page=2&pageSize=200 ",
                json!({"total":201,"list":[last]}),
            );
            let (chat, at) = [(31, feb), (32, mar)][index];
            let at = conflict_receipt.unwrap_or(at);
            response(
                &server,
                &format!("GET /credits/usageByTurn?turnId={turn} "),
                json!({"turnId":turn,"callCount":1,"creditsConsumed":70,"calls":[{
                    "chatId":chat,"modelName":IDS[0],"channelModelId":17,
                    "creditConsumed":70,"callStatus":"SUCCESS","createdAt":at
                }]}),
            );
        });
        let query =
            request(&epoch, json!({"period":period,"briefMessageId":message}));
        let reply = pa.pa_usage_get(query.clone()).await.unwrap();
        worker.join().unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        let state = if amount.is_some() {
            "partial"
        } else {
            "unknown"
        };
        assert_eq!(
            reply["data"]["brief"],
            json!({"messageId":message,"calls":{"state":state,"value":amount.map(|_|"1")},
                "spent":{"state":state,"value":amount}})
        );
        assert_eq!(reply["data"]["spent"]["value"], "15");
        assert!(
            pa.gate
                .running(epoch.as_str().unwrap())
                .is_ok_and(|v| v.is_none())
        );
        no_request(&listener);
        println!(
            "\nbrief_period_wire {}",
            json!({"request":query,"response":reply})
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn truncated_body_keeps_explicit_rejection_distinct_from_a_missing_balance()
 {
    let root = tempfile::tempdir().unwrap();
    let (pa, epoch, listener) = login(root.path(), 1).await;
    for code in [503, 401] {
        let input = request(&epoch, json!({"period":"month"}));
        let ipc = pa.clone();
        let mut pending =
            tokio::spawn(async move { ipc.pa_usage_get(input).await.unwrap() });
        let mut rejected = held(&listener).await;
        write!(rejected,"HTTP/1.1 {code} Error\r\nConnection: close\r\nContent-Length: 500\r\n\r\n{{").unwrap();
        drop(rejected);
        if code == 503 {
            release(held(&listener).await, json!({}));
            let reply = pending.await.unwrap();
            assert_eq!(reply["ok"], true, "{reply}");
            assert_eq!(reply["data"]["balance"]["state"], "unknown");
        } else {
            let refusal = tokio::select! {
                reply=&mut pending=>reply.unwrap(),
                _=held(&listener)=>panic!("continued after HTTP 401 with interrupted body"),
            };
            assert_eq!(refusal["error"]["code"], "AUTH_REQUIRED", "{refusal}");
            assert!(refusal.get("data").is_none());
        }
        no_request(&listener);
        assert!(pa.gate.authorized(epoch.as_str().unwrap()).is_ok());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn explicit_expiry_stops_account_and_publication_reads_at_every_step() {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), 1).await;
    let replies = [
        json!({"balance":120}),
        json!({"dim":"day","startTime":"2028-02-24T00:00:00Z","endTime":"2028-03-01T23:59:59.999Z","total":15}),
        json!({"dim":"day","startTime":"2028-03-01T00:00:00Z","endTime":"2028-03-01T12:00:00Z","total":15}),
        json!({"total":1,"list":[
            {"chat_id":31,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":4,"created_at":AT}
        ]}),
    ];
    for scoped in [false, true] {
        for stop in 0..=4 {
            let mut body = json!({"period":"month"});
            if scoped {
                body["briefMessageId"] = json!(pair[0].0);
            }
            let ipc = pa.clone();
            let input = request(&epoch, body);
            let mut pending =
                tokio::spawn(
                    async move { ipc.pa_usage_get(input).await.unwrap() },
                );
            for (step, data) in replies.iter().take(stop).enumerate() {
                // Refuse page two after a full first page, or the turn receipt
                // after the final page of a publication lookup.
                if !scoped && step == 3 {
                    let rows = (1..=200).rev().map(|id| json!({
                        "chat_id":id, "created_at":AT, "model_name":IDS[0],
                        "channel_model_id":17, "credit_consumed":4
                    })).collect::<Vec<_>>();
                    release(
                        held(&listener).await,
                        json!({"total":201,"list":rows}),
                    );
                } else {
                    release(held(&listener).await, data.clone());
                }
            }
            let mut rejected = held(&listener).await;
            let status = if stop % 2 == 0 {
                "401 Unauthorized"
            } else {
                "200 OK"
            };
            let content = r#"{"code":401}"#;
            write!(rejected,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{content}",content.len()).unwrap();
            drop(rejected);
            let refusal = tokio::select! {
                reply=&mut pending=> reply.unwrap(),
                _=held(&listener)=>panic!("continued after account rejection at step {stop}, scoped={scoped}"),
            };
            assert_eq!(
                refusal["error"]["code"], "AUTH_REQUIRED",
                "{stop} {scoped} {refusal}"
            );
            assert!(refusal.get("data").is_none());
            no_request(&listener);
            assert!(pa.gate.authorized(epoch.as_str().unwrap()).is_ok());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn missing_personal_amount_preserves_known_subtotal_without_inventing_zero()
 {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), 1).await;
    for (a, b, expected, state) in [
        (Some(4), None, Some("4"), "partial"),
        (Some(0), Some(4), Some("4"), "partial"),
        (None, Some(0), None, "unknown"),
        (Some(3), Some(4), Some("7"), "complete"),
    ] {
        let server = listener.try_clone().unwrap();
        let turn = pair[0].1.clone();
        let worker = std::thread::spawn(move || {
            account_window(&server, true);
            let row = |chat, amount: Option<i64>| json!({"chat_id":chat,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":amount,"created_at":AT});
            response(
                &server,
                "GET /model/calls?page=1&pageSize=200 ",
                json!({"total":2,"list":[row(41,a),row(31,b)]}),
            );
            let call = |chat| json!({"chatId":chat,"modelName":IDS[0],"channelModelId":17,"creditConsumed":70,"callStatus":"SUCCESS","createdAt":AT});
            response(
                &server,
                &format!("GET /credits/usageByTurn?turnId={turn} "),
                json!({"turnId":turn,"callCount":2,"creditsConsumed":140,"calls":[call(41),call(31)]}),
            );
        });
        let reply = pa
            .pa_usage_get(request(
                &epoch,
                json!({"period":"month","briefMessageId":pair[0].0}),
            ))
            .await
            .unwrap();
        worker.join().unwrap();
        let brief = &reply["data"]["brief"];
        assert_eq!(brief["calls"]["value"], "2", "{reply}");
        assert_eq!(
            brief["spent"],
            json!({"value":expected,"state":state}),
            "{reply}"
        );
        no_request(&listener);
    }
}
