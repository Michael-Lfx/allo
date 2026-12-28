//! Explicit, one-request smoke test. Reuses the desktop login; no supplied credentials.
use flowy_pa_client::gateway::Gateway;
use rpi_ai::{
    Context, SimpleStreamOptions,
    types::{Content, Message, StopReason, UserMessage},
};

fn main() -> Result<(), String> {
    let mode = std::env::args().nth(1);
    if mode.as_deref() == Some("--receipt-only") {
        let ids = std::env::args().skip(2).collect::<Vec<_>>();
        let gateway = Gateway::connect(&flowy_pa_client::desktop_root()?, 1)?;
        println!("{}", gateway.receipts(&ids)?);
        return Ok(());
    }
    if mode.as_deref() != Some("--one-synthetic-request") {
        return Err("explicit synthetic probe required".into());
    }
    let gateway = Gateway::connect(&flowy_pa_client::desktop_root()?, 1)?;
    let rt =
        tokio::runtime::Runtime::new().map_err(|_| "runtime unavailable")?;
    let ok = rt.block_on(async {
        let ctx = Context::new(vec![Message::User(UserMessage::new(
            "这是一条连通性检查，不使用工具。只回复 OK".to_owned(),
            0,
        ))]);
        let opts = SimpleStreamOptions {
            max_tokens: Some(1024),
            ..Default::default()
        };
        let result = (gateway.stream())(&gateway.model(), &ctx, &opts)
            .result()
            .await;
        if let Ok(m) = &result {
            println!(
                "outcome={} class={}",
                m.stop_reason.as_str(),
                m.error_message.as_deref().unwrap_or("none")
            );
        }
        result.is_ok_and(|m| {
            m.stop_reason == StopReason::Stop
                && Content::text_only(&m.content, "").trim() == "OK"
        })
    });
    println!("probe_ok={ok} calls={}", gateway.requests());
    std::thread::sleep(std::time::Duration::from_secs(3));
    let usage = gateway.usage()?;
    println!("{usage}");
    if ok && gateway.requests() == 1 && usage["reconciled"] == true {
        Ok(())
    } else {
        Err("probe not reconciled".into())
    }
}
