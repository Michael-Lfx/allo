//! Process-wide state behind `web_fetch`.
//!
//! * one [`FetchService`], built on first use so constructing the agent host
//!   never builds HTTP clients;
//! * the URLs each session has learned (`web_search` results, same-site links
//!   of fetched pages);
//! * the part of the trusted set that comes from the user: the messages the
//!   user typed in the Router conversation. The Worker's own brief is written
//!   by the model and is never read here.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use flowy_agent_core::Engine;
use flowy_agent_core::types::{Message, MessageSource, Role};
use flowy_net::safe_http::{SafeHttpClient, SafeHttpPolicy};

use super::service::{FetchConfig, FetchService};
use super::tool::{BaseTrust, SharedTrust};
use super::trust::TrustedUrls;

/// Sessions whose learned URLs are kept. Past this the table is cleared: a
/// session then has to search again, which fails closed.
const MAX_TRACKED_SESSIONS: usize = 256;

#[derive(Default)]
pub struct FetchHost {
    service: OnceLock<Arc<FetchService>>,
    trust: Mutex<HashMap<String, SharedTrust>>,
}

impl fmt::Debug for FetchHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchHost").finish_non_exhaustive()
    }
}

impl FetchHost {
    #[must_use]
    pub fn service(&self) -> Arc<FetchService> {
        Arc::clone(self.service.get_or_init(|| {
            Arc::new(FetchService::new(
                SafeHttpClient::new(SafeHttpPolicy::default()),
                FetchConfig::default(),
            ))
        }))
    }

    /// The learned-URL set of one session, created on first use.
    #[must_use]
    pub fn trust_for(&self, session_id: &str) -> SharedTrust {
        let mut sessions =
            self.trust.lock().unwrap_or_else(PoisonError::into_inner);
        if !sessions.contains_key(session_id)
            && sessions.len() >= MAX_TRACKED_SESSIONS
        {
            sessions.clear();
        }
        Arc::clone(sessions.entry(session_id.to_owned()).or_default())
    }
}

/// Trust the URLs in messages the user typed. Model output, tool results,
/// card answers and system events do not count.
pub fn add_user_urls(messages: &[Message], trusted: &mut TrustedUrls) {
    for message in messages {
        if message.role == Role::User && message.source == MessageSource::User {
            trusted.add_text(&message.text());
        }
    }
}

/// Base trust read from the user's messages in `router_id`, on every call.
#[must_use]
pub fn router_user_trust(engine: Arc<Engine>, router_id: String) -> BaseTrust {
    Arc::new(move |trusted: &mut TrustedUrls| {
        let _ = engine.with_session(&router_id, |record| {
            add_user_urls(&record.messages, trusted);
        });
    })
}

#[cfg(test)]
mod tests {
    use flowy_agent_core::types::ContentBlock;
    use url::Url;

    use super::*;

    fn message(role: Role, source: MessageSource, text: &str) -> Message {
        Message {
            id: "m".to_owned(),
            role,
            content: vec![ContentBlock::text(text)],
            source,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
        }
    }

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("test url")
    }

    #[test]
    fn only_text_the_user_typed_is_trusted() {
        let messages = [
            message(
                Role::User,
                MessageSource::User,
                "read https://user.example/a",
            ),
            message(
                Role::Assistant,
                MessageSource::Model {
                    provider: "p".to_owned(),
                    model: "m".to_owned(),
                },
                "try https://model.example/b",
            ),
            message(
                Role::User,
                MessageSource::Tool {
                    tool: "read_file".to_owned(),
                },
                "https://tool.example/c",
            ),
            message(
                Role::User,
                MessageSource::CardResume,
                "https://card.example/d",
            ),
            message(
                Role::User,
                MessageSource::SystemEvent {
                    event_kind: "e".to_owned(),
                },
                "https://event.example/e",
            ),
            message(
                Role::Assistant,
                MessageSource::User,
                "https://odd.example/f",
            ),
        ];
        let mut trusted = TrustedUrls::default();
        add_user_urls(&messages, &mut trusted);
        assert!(trusted.contains(&url("https://user.example/a")));
        for other in ["model", "tool", "card", "event", "odd"] {
            assert!(
                !trusted.contains(&url(&format!("https://{other}.example/")))
            );
        }
        assert_eq!(trusted.len(), 1);
    }

    #[test]
    fn a_session_keeps_one_learned_set() {
        let host = FetchHost::default();
        let first = host.trust_for("a");
        first.lock().expect("lock").add(&url("https://a.example/x"));
        assert!(
            host.trust_for("a")
                .lock()
                .expect("lock")
                .contains(&url("https://a.example/x"))
        );
        assert!(host.trust_for("b").lock().expect("lock").is_empty());
    }

    #[test]
    fn the_session_table_is_bounded() {
        let host = FetchHost::default();
        let first = host.trust_for("first");
        first.lock().expect("lock").add(&url("https://a.example/x"));
        for index in 0..MAX_TRACKED_SESSIONS {
            let _ = host.trust_for(&format!("s{index}"));
        }
        assert!(host.trust_for("first").lock().expect("lock").is_empty());
    }
}
