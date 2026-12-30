use super::*;

#[tokio::test]
async fn brief_usage_requires_the_published_message_and_never_opens_an_empty_workspace()
 {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) =
        super::super::catalog::signed_in(root.path(), &account, false).await;
    let before = root
        .path()
        .join(format!("{:x}", Sha256::digest(OWNER.as_bytes())));
    assert!(!before.exists());
    let message = key();
    for period in ["month", "days14", "all"] {
        let reply = pa
            .pa_usage_get(request(
                &epoch,
                json!({"period":period,"briefMessageId":message}),
            ))
            .await
            .unwrap();
        assert_eq!(reply["error"]["code"], "NOT_FOUND", "{reply}");
        assert_eq!(reply["error"]["scope"], "usage");
    }
    for body in [
        json!({"period":"month","briefMessageId":null}),
        json!({"period":"month","briefMessageId":" "}),
        json!({"period":"month","owner":"other"}),
        json!({"period":"month","briefMessageId":message,"turnId":"other"}),
        json!({"period":"month","briefMessageId":message,"work":"other"}),
        json!({"period":"month","briefMessageId":message,"revision":"2"}),
    ] {
        let reply = pa.pa_usage_get(request(&epoch, body)).await.unwrap();
        assert_eq!(reply["error"]["code"], "INVALID_INPUT", "{reply}");
    }
    let mut forged =
        request(&epoch, json!({"period":"month","briefMessageId":message}));
    forged["owner"] = json!("other");
    let reply = pa.pa_usage_get(forged).await.unwrap();
    assert_eq!(reply["error"]["code"], "INVALID_INPUT", "{reply}");
    assert!(!before.exists());
    assert!(
        pa.gate
            .running(epoch.as_str().unwrap())
            .is_ok_and(|active| active.is_none())
    );
    account.set_nonblocking(true).unwrap();
    assert!(
        account
            .accept()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
    );
}
