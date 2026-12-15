use crate::flex::FlexProvider;
use serde_json::{Value, json};

const DEFAULT_BASE_URL: &str = "https://test.flowyaipc.cn/claw/v1";
const DEFAULT_MODEL: &str = "flowy/gml-5.1";
const PROVIDER: &str = "openai";
/// Provider id for on-device engines; billing treats it as third-party.
const LOCAL_ENGINE_PROVIDER: &str = "local";

#[derive(Clone, Debug, Default)]
pub struct LlmConfig {
    pub api_key: Option<String>,
    pub base_url: String,
    pub model: String,
    pub provider: String,
    /// Catalog-declared context window; 0 means "provider default".
    pub context_window: u64,
    /// Catalog-declared visible output allowance; 0 means "provider default".
    pub max_tokens: u64,
    /// Optional explicit vision support (`FLOWY_LLM_SUPPORTS_VISION`, catalog,
    /// or Flex preset). `None` defaults conservatively to text-only.
    pub supports_vision: Option<bool>,
}

fn parse_bool_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl LlmConfig {
    #[must_use]
    pub fn from_env() -> Self {
        let api_key = std::env::var("FLOWY_LLM_API_KEY")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let base_url = std::env::var("FLOWY_LLM_BASE_URL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned());
        let model = std::env::var("FLOWY_LLM_MODEL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.to_owned());
        let supports_vision = std::env::var("FLOWY_LLM_SUPPORTS_VISION")
            .ok()
            .as_deref()
            .and_then(parse_bool_flag);
        Self {
            api_key,
            base_url,
            model,
            provider: PROVIDER.to_owned(),
            context_window: 0,
            max_tokens: 0,
            supports_vision,
        }
    }

    #[must_use]
    pub fn from_flex(
        provider: FlexProvider,
        api_key: impl Into<String>,
    ) -> Self {
        let api_key = api_key.into().trim().to_owned();
        Self {
            api_key: (!api_key.is_empty()).then_some(api_key),
            base_url: provider.base_url().to_owned(),
            model: provider.default_model().to_owned(),
            provider: provider.id().to_owned(),
            context_window: 0,
            max_tokens: 0,
            supports_vision: Some(provider.default_supports_vision()),
        }
    }

    /// Route to a ready on-device engine launched by `flowy-local-engine`.
    /// Vision stays off: edge mixture-of-experts builds are text-only unless
    /// proven otherwise.
    #[must_use]
    pub fn for_local_engine(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            api_key: Some(api_key.into()),
            base_url: base_url.into(),
            model: model.into(),
            provider: LOCAL_ENGINE_PROVIDER.to_owned(),
            context_window: 0,
            max_tokens: 0,
            supports_vision: Some(false),
        }
    }

    #[must_use]
    pub const fn effective_supports_vision(&self) -> bool {
        matches!(self.supports_vision, Some(true))
    }

    #[must_use]
    pub const fn uses_live(&self) -> bool {
        self.api_key.is_some()
    }

    #[must_use]
    pub fn requires_cloud_ready(&self) -> bool {
        self.provider == "flowy"
    }

    #[must_use]
    pub fn can_run_turns(&self) -> bool {
        self.uses_live() || !self.requires_cloud_ready()
    }

    #[must_use]
    pub fn openai_section(&self) -> Option<Value> {
        let api_key = self.api_key.as_ref()?;
        Some(json!({
            "base_url": self.base_url,
            "api_key": api_key,
            "model": self.model,
            "providers": [self.provider],
        }))
    }

    #[must_use]
    pub const fn agent_provider(&self) -> &str {
        if self.uses_live() {
            self.provider.as_str()
        } else {
            "mock"
        }
    }

    #[must_use]
    pub const fn agent_model(&self) -> &str {
        if self.uses_live() {
            self.model.as_str()
        } else {
            "mock-1"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LlmConfig, parse_bool_flag};
    use crate::FlexProvider;

    #[test]
    fn parses_bool_flags_and_flex_vision_defaults() {
        for truthy in ["1", "true", "TRUE", " yes ", "On"] {
            assert_eq!(parse_bool_flag(truthy), Some(true), "raw={truthy}");
        }
        for falsy in ["0", "false", "FALSE", " no ", "Off"] {
            assert_eq!(parse_bool_flag(falsy), Some(false), "raw={falsy}");
        }
        for invalid in ["", "   ", "maybe", "2"] {
            assert_eq!(parse_bool_flag(invalid), None, "raw={invalid}");
        }

        assert!(
            LlmConfig::from_flex(FlexProvider::OpenAi, "k")
                .effective_supports_vision()
        );
        assert!(
            LlmConfig::from_flex(FlexProvider::OpenRouter, "k")
                .effective_supports_vision()
        );
        assert!(
            !LlmConfig::from_flex(FlexProvider::DeepSeek, "k")
                .effective_supports_vision()
        );
        assert!(!LlmConfig::default().effective_supports_vision());
    }

    #[test]
    fn local_engine_route_is_live_and_skips_cloud_gating() {
        let config = LlmConfig::for_local_engine(
            "http://127.0.0.1:18080/v1",
            "local-k",
            "qwen4-35b-a3b",
        );
        assert!(config.uses_live());
        assert!(!config.requires_cloud_ready());
        assert!(config.can_run_turns());
        assert!(!config.effective_supports_vision());
        assert_eq!(config.agent_provider(), "local");
        assert_eq!(config.agent_model(), "qwen4-35b-a3b");
    }
}
