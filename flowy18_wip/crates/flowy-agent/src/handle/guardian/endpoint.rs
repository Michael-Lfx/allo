//! Explicitly configured OpenAI-compatible reviewers have separate credentials.
//! A response may never redirect the payload to a different recipient.
use super::{
    Duration, Guardian, Ordering, StructuredRequest, Value, json, lock,
};
use crate::handle::AgentHandle;

pub(super) fn normalize(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    let local = url
        .host_str()
        .is_some_and(|h| matches!(h, "127.0.0.1" | "[::1]" | "localhost"));
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

impl Guardian {
    pub(super) fn confirmed(&self, recipient: &str, epoch: u64) -> bool {
        let mut ledger = lock(&self.0);
        if ledger.disabled {
            return false;
        }
        if let Some((url, service, answer)) = &ledger.consent
            && url == recipient
            && *service == epoch
        {
            return *answer == Some(true);
        }
        ledger.consent = Some((recipient.to_owned(), epoch, None));
        ledger.prompt_pending = true;
        false
    }

    fn reply(&self, recipient: &str, epoch: u64, allow: bool) {
        let mut ledger = lock(&self.0);
        if let Some((url, service, answer)) = &mut ledger.consent
            && url == recipient
            && *service == epoch
            && answer.is_none()
        {
            *answer = Some(allow);
        }
    }
}

impl AgentHandle {
    pub fn take_guardian_prompt(&self) -> Option<(String, u64)> {
        let mut ledger = lock(&self.inner.state.guardian.0);
        if !std::mem::take(&mut ledger.prompt_pending) {
            return None;
        }
        let (url, epoch, _) = ledger.consent.clone()?;
        drop(ledger);
        (epoch == self.inner.state.service_epoch.load(Ordering::Acquire))
            .then_some((url, epoch))
    }

    pub fn answer_guardian_prompt(
        &self,
        recipient: &str,
        epoch: u64,
        allow: bool,
    ) {
        let state = &self.inner.state;
        if epoch == state.service_epoch.load(Ordering::Acquire) {
            state.guardian.reply(recipient, epoch, allow);
        }
    }
}

pub(super) async fn request(
    req: &StructuredRequest,
    key: &str,
) -> Option<Value> {
    let client = flowy_net::configure_async(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .ok()?;
    let url = format!("{}/chat/completions", req.route.base_url);
    let mut res = client.post(url)
        .bearer_auth(key)
        .json(&json!({
            "model":req.route.model,
            "max_tokens":512,
            "messages":[{"role":"system","content":req.system},{"role":"user","content":req.prompt}],
            "response_format":{"type":"json_schema","json_schema":{"name":"authorization","strict":true,"schema":req.schema}}
        })).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 65536 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let envelope: Value = serde_json::from_slice(&bytes).ok()?;
    let choice = &envelope["choices"][0];
    if choice["finish_reason"] != "stop" {
        return None;
    }
    serde_json::from_str(choice["message"]["content"].as_str()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tc12_consent_is_bound_to_the_recipient_and_service() {
        let g = Guardian::default();
        let a = "https://a.invalid/v1";
        let b = "https://b.invalid/v1";
        assert!(!g.confirmed(a, 1));
        g.reply(a, 1, true);
        assert!(g.confirmed(a, 1));
        assert!(!g.confirmed(b, 1));
        g.reply(a, 1, true);
        assert!(!g.confirmed(b, 1));
        g.reply(b, 1, false);
        assert!(!g.confirmed(b, 1));
        assert!(!g.confirmed(a, 2));
        g.reply(a, 1, true);
        assert!(!g.confirmed(a, 2));
        for value in [
            "http://remote.invalid",
            "https://name:secret@example.org",
            "https://example.org/?token=x",
        ] {
            assert!(normalize(value).is_none());
        }
    }
}
