use super::{WebError, WebTools};
use flowy_pa_harness::{WebRead, WebResolver};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Mutex;

impl WebTools {
    /// Bind exactly one public operation to an accepted input and optional Work revision.
    /// All resolutions of this grant share one attempt, including an unknown outcome.
    pub fn bind(
        &self,
        input_id: String,
        target: Option<(String, u64)>,
        public_request: String,
    ) -> WebResolver {
        let tools = self.clone();
        let request: Arc<str> = Arc::from(public_request.trim());
        let Ok(address) = tools.address(&request) else {
            return Arc::new(|_, _| None);
        };
        let search = address.is_none();
        let shared = Arc::new(Mutex::new(None::<Result<String, String>>));
        let reader: WebRead = Arc::new(move |cancel| {
            let tools = tools.clone();
            let request = request.clone();
            let shared = shared.clone();
            Box::pin(async move {
                let mut outcome = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err("cancelled".into()),
                    guard = shared.lock() => guard,
                };
                tools
                    .authorize(search)
                    .map_err(|_| "web access unavailable".to_owned())?;
                if let Some(result) = outcome.as_ref() {
                    return result.clone();
                }
                // If a caller drops the future after dispatch, never submit it again.
                *outcome = Some(Err("web result unconfirmed".into()));
                let mut stage = super::Stage::Page;
                let result = match tools
                    .read_staged(&request, &cancel, &mut stage)
                    .await
                {
                    Ok(source) => Ok(
                        json!({"status":"ok","untrusted":true,"source":source})
                            .to_string(),
                    ),
                    Err(WebError::Cancelled) => Err("cancelled".into()),
                    Err(WebError::Revoked | WebError::Forbidden) => {
                        Err("web access denied".into())
                    }
                    Err(reason) => Ok(
                        json!({"status":"error","reason":reason,"stage":stage})
                            .to_string(),
                    ),
                };
                *outcome = Some(result.clone());
                result
            })
        });
        let tools = self.clone();
        Arc::new(move |input, work| {
            let expected = target
                .as_ref()
                .map(|(task, revision)| (task.as_str(), *revision));
            (input == input_id
                && !input.is_empty()
                && work == expected
                && tools.authorize(search).is_ok())
            .then(|| reader.clone())
        })
    }
}
