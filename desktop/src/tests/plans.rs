use super::*;

fn claimed(
    main: &WebviewWindow<MockRuntime>,
    epoch: &Value,
    name: &str,
    command: &str,
    body: Value,
) -> Value {
    let request = json!({"v":1,"requestId":name,"epoch":epoch,"body":body});
    let result = invoke(main, command, request).unwrap();
    assert_eq!(result["requestId"], name);
    assert_eq!(result["epoch"], *epoch);
    result
}

fn app_cases() -> Vec<Value> {
    let contract: Value = serde_json::from_str(include_str!(
        "../../../docs/contract-v1.examples.json"
    ))
    .unwrap();
    contract["applicationCases"].as_array().unwrap().clone()
}

#[test]
fn application_commands_use_the_real_login_and_local_calendar() {
    let (_root, _app, main, epoch) = authenticated();
    let mut plan = Value::Null;
    for sample in app_cases() {
        let id = sample["caseId"].as_str().unwrap();
        let command = sample["command"].as_str().unwrap();
        let body = sample["request"]["body"].clone();
        if id == "REM01" {
            plan = body["plan"].clone();
        }
        let reply = claimed(&main, &epoch, id, command, body);
        let mut expected = sample["response"].clone();
        expected["epoch"] = epoch.clone();
        assert_eq!(reply, expected);
        println!(
            "\napp_command {}",
            json!({"caseId": id, "command": command,"response":reply})
        );
    }
    let history = |name: &str| {
        claimed(
            &main,
            &epoch,
            name,
            "pa_brief_history",
            json!({"cursor":null}),
        )
    };
    assert_eq!(history("off")["error"]["code"], "FORBIDDEN");
    let change = claimed(
        &main,
        &epoch,
        "enable",
        "pa_brief_settings_save",
        json!({"enabled":true,"expectedRevision":"1"}),
    );
    assert_eq!(change["data"], json!({"enabled":true,"revision":"2"}));
    let mut write = json!({"inputId":"01956bb6-d013-7cfe-b814-290aa208d572","expectedRevision":"0"});
    let stale = claimed(
        &main,
        &epoch,
        "old-card",
        "pa_brief_generate",
        write.clone(),
    );
    assert_eq!(stale["error"]["code"], "STALE_REVISION");
    write["expectedRevision"] = json!("2");
    write["actor"] = json!("owner");
    let forged =
        claimed(&main, &epoch, "extra", "pa_brief_generate", write.clone());
    assert_eq!(forged["error"]["code"], "INVALID_INPUT");
    let missing = claimed(
        &main,
        &epoch,
        "missing",
        "pa_brief_get",
        json!({"inputId":write["inputId"]}),
    );
    assert_eq!(missing["error"]["code"], "NOT_FOUND");
    assert_eq!(history("on")["data"], json!({"items":[],"nextCursor":null}));
    let save = |id: &str, rev: &str, plan: &Value| {
        claimed(
            &main,
            &epoch,
            id,
            "pa_schedule_save",
            json!({"plan":plan,"expectedRevision":rev}),
        )
    };
    let stale = save("change", "0", &plan);
    assert_eq!(stale["error"]["code"], "STALE_REVISION");
    assert_eq!(stale["error"]["revision"], "1");
    for (key, value) in [
        ("actor", json!("owner")),
        ("timeZone", json!("fake/time")),
        ("graceSeconds", json!(5)),
        ("kind", json!("shell")),
        ("mode", json!("launch")),
        ("text", json!(" ")),
    ] {
        let mut invalid = plan.clone();
        invalid[key] = value;
        let reply = save(key, "1", &invalid);
        assert_eq!(reply["error"]["code"], "INVALID_INPUT", "{reply}");
    }
    plan["mode"] = json!("paused");
    let paused = save("pause", "1", &plan);
    assert_eq!(paused["data"]["revision"], "2");
    assert_eq!(paused["data"]["phase"], "inactive");
    assert_eq!(paused["data"]["nextAt"], Value::Null);
    plan["mode"] = json!("cancelled");
    assert_eq!(save("cancel", "2", &plan)["data"]["revision"], "3");
    plan["mode"] = json!("active");
    assert_eq!(save("obsolete", "3", &plan)["error"]["code"], "FORBIDDEN");
    let old = claimed(
        &main,
        &epoch,
        "again",
        "pa_schedules_get",
        json!({"planId":null,"cursor":null}),
    );
    assert_eq!(old["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(old["data"]["items"][0]["plan"]["mode"], "cancelled");
    let daily = json!({"kind":"dailyBrief","text":null,"mode":"active","planId":"01956bb6-d013-7cfe-b814-290aa208d569","startDate":"2100-01-01","time":"07:30","timeZone":"UTC","notify":true,"graceSeconds":"0"});
    let next = save("morning", "0", &daily);
    assert_eq!(next["data"]["nextAt"], "2100-01-01T07:30:00Z");
    let cursor = claimed(
        &main,
        &epoch,
        "wrong",
        "pa_brief_history",
        json!({"cursor":"foreign"}),
    );
    assert_eq!(cursor["error"]["code"], "CURSOR_EXPIRED");
    let out = claimed(&main, &epoch, "out", "pa_logout", json!({}));
    assert_eq!(out["ok"], true);
    let late = claimed(
        &main,
        &epoch,
        "old",
        "pa_brief_history",
        json!({"cursor":null}),
    );
    assert_eq!(late["error"]["code"], "STALE_EPOCH");
}
