//! L0 静态前缀冻结、工具字典序排列与双断点缓存管理。
//!
//! 负责：
//! - 将 System Prompt + 全量字典序工具清单 + 显式版本号核心 Skill 冻结在断点 #1 之前（P0 严禁按任务裁剪顶部工具集）；
//! - 断点 #2 随轮单调前滚至最后一条永久稳定消息，动态上下文块严格落在断点 #2 之后；
//! - 历史严格 append-only，所有截断/占位文案字节级稳定；
//! - 记录 `cache_read_input_tokens` 遥测与前缀漂移计数，为 P1 决策提供实证数据。

use std::collections::BTreeMap;
use std::sync::Arc;

use rpi_agent::AgentTool;
use sha2::{Digest, Sha256};

/// Byte-stable truncation suffix used by host context compaction (never embeds
/// timestamps, counters, or volatile metadata that could bust prompt caches).
pub const STABLE_TRUNCATION_SUFFIX: &str =
    "\n...[truncated by host context guard]";

/// Byte-stable omitted placeholder text for compacted/redacted historical turns.
pub const STABLE_OMITTED_MARKER: &str = "[omitted by host context guard]";

/// Explicit-version core skill pinned into the L0 static prefix before Breakpoint #1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreSkillRef {
    pub skill_id: String,
    pub version: String,
    pub content: String,
}

impl CoreSkillRef {
    /// Validates that `skill_id` and `version` are non-empty and `version` does
    /// not use a floating alias (`latest` / `auto` / `current` / `default`).
    pub fn validate(&self) -> Result<(), String> {
        let id = self.skill_id.trim();
        let ver = self.version.trim();
        if id.is_empty() {
            return Err("core skill_id must be non-empty".to_owned());
        }
        if ver.is_empty()
            || matches!(
                ver.to_ascii_lowercase().as_str(),
                "latest" | "auto" | "current" | "default"
            )
        {
            return Err(format!(
                "core skill '{id}' must pin an explicit version (got '{ver}')"
            ));
        }
        Ok(())
    }
}

/// Cumulative cache-read token telemetry and prefix stability snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheReadTelemetry {
    pub turns_observed: usize,
    pub total_input_tokens: u64,
    pub total_cache_read_input_tokens: u64,
    pub total_cache_write_input_tokens: u64,
    pub last_cache_read_input_tokens: u64,
    pub tool_manifest_sha256: String,
    pub static_prefix_sha256: String,
    pub breakpoint_1_byte_offset: usize,
    pub breakpoint_2_message_index: usize,
    pub prefix_drift_count: usize,
}

impl CacheReadTelemetry {
    /// Ratio of cached input tokens to total prompt input tokens in `[0.0, 1.0]`.
    #[must_use]
    pub fn cache_read_ratio(&self) -> f64 {
        if self.total_input_tokens == 0 {
            return 0.0;
        }
        let ratio = self.total_cache_read_input_tokens as f64
            / self.total_input_tokens as f64;
        ratio.clamp(0.0, 1.0)
    }
}

/// Concrete dual-breakpoint layout emitted for a single provider request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptCacheLayout {
    /// Frozen L0 static prefix (System + full sorted tool manifest + pinned core skills).
    pub l0_static_prefix: String,
    /// Exact byte offset marking Breakpoint #1 (end of `l0_static_prefix`, invariant across turns).
    pub breakpoint_1_byte_offset: usize,
    /// Rolling Breakpoint #2 message index (last permanently stable append-only message).
    pub breakpoint_2_message_index: usize,
    /// Volatile per-turn context strictly placed AFTER Breakpoint #2.
    pub trailing_dynamic_block: Option<String>,
    /// Canonical SHA-256 of the lexicographically sorted tool manifest.
    pub tool_manifest_sha256: String,
    /// Canonical SHA-256 of `l0_static_prefix`.
    pub static_prefix_sha256: String,
}

/// Dual-breakpoint prompt cache fence protecting L0 static prefix stability and
/// tracking `cache_read_input_tokens` across turns.
#[derive(Clone, Debug)]
pub struct PromptCacheFence {
    l0_static_prefix: String,
    breakpoint_1_byte_offset: usize,
    tool_manifest_sha256: String,
    static_prefix_sha256: String,
    breakpoint_2_message_index: usize,
    telemetry: CacheReadTelemetry,
}

impl PromptCacheFence {
    /// Freezes the L0 static prefix (System + full lexicographically sorted
    /// tool definitions + explicit-version core skills) before Breakpoint #1.
    pub fn freeze(
        system_prompt: &str,
        tools: &[Arc<dyn AgentTool>],
        core_skills: &[CoreSkillRef],
    ) -> Result<Self, String> {
        let mut sorted_skills = core_skills.to_vec();
        for skill in &sorted_skills {
            skill.validate()?;
        }
        sorted_skills.sort_by(|a, b| {
            a.skill_id
                .cmp(&b.skill_id)
                .then_with(|| a.version.cmp(&b.version))
        });

        let (tool_manifest_json, tool_manifest_sha256) =
            canonical_agent_tool_manifest(tools);

        let mut prefix = String::new();
        prefix.push_str(system_prompt);
        if !sorted_skills.is_empty() {
            prefix.push_str("\n\n[PinnedCoreSkills]");
            for skill in &sorted_skills {
                prefix.push_str("\n- ");
                prefix.push_str(skill.skill_id.trim());
                prefix.push('@');
                prefix.push_str(skill.version.trim());
                prefix.push('\n');
                prefix.push_str(skill.content.trim());
            }
        }
        prefix.push_str("\n\n[CanonicalToolManifest]\n");
        prefix.push_str(&tool_manifest_json);

        let breakpoint_1_byte_offset = prefix.len();
        let static_prefix_sha256 = sha256_hex(prefix.as_bytes());
        let telemetry = CacheReadTelemetry {
            tool_manifest_sha256: tool_manifest_sha256.clone(),
            static_prefix_sha256: static_prefix_sha256.clone(),
            breakpoint_1_byte_offset,
            ..CacheReadTelemetry::default()
        };
        Ok(Self {
            l0_static_prefix: prefix,
            breakpoint_1_byte_offset,
            tool_manifest_sha256,
            static_prefix_sha256,
            breakpoint_2_message_index: 0,
            telemetry,
        })
    }

    /// Sorts `tools` lexicographically by tool name without trimming any tools
    /// (P0 forbids per-task top-tool pruning).
    pub fn canonicalize_tool_order(tools: &mut [Arc<dyn AgentTool>]) {
        tools.sort_by(|a, b| a.schema().name.cmp(&b.schema().name));
    }

    /// Computes a deterministic SHA-256 digest over provider-facing `rpi_ai`
    /// tool definitions (sorted lexicographically with canonical JSON parameters).
    #[must_use]
    pub fn tool_definitions_sha256(tools: &[rpi_ai::types::Tool]) -> String {
        let mut sorted: Vec<&rpi_ai::types::Tool> = tools.iter().collect();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        let payload: Vec<serde_json::Value> = sorted
            .into_iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": canonicalize_json(tool.parameters.as_value()),
                })
            })
            .collect();
        let encoded = serde_json::to_string(&payload).unwrap_or_default();
        sha256_hex(encoded.as_bytes())
    }

    #[must_use]
    pub const fn breakpoint_1_byte_offset(&self) -> usize {
        self.breakpoint_1_byte_offset
    }

    #[must_use]
    pub const fn breakpoint_2_message_index(&self) -> usize {
        self.breakpoint_2_message_index
    }

    #[must_use]
    pub fn tool_manifest_sha256(&self) -> &str {
        &self.tool_manifest_sha256
    }

    #[must_use]
    pub fn static_prefix_sha256(&self) -> &str {
        &self.static_prefix_sha256
    }

    #[must_use]
    pub const fn telemetry(&self) -> &CacheReadTelemetry {
        &self.telemetry
    }

    /// Plans one turn layout: keeps Breakpoint #1 invariant, verifies the active
    /// tool manifest hash matches the frozen L0 manifest, advances Breakpoint #2
    /// monotonically to the last permanently stable message, and places any
    /// volatile context strictly after Breakpoint #2.
    pub fn plan_turn(
        &mut self,
        stable_message_count: usize,
        trailing_dynamic_block: Option<String>,
        current_tools: &[Arc<dyn AgentTool>],
    ) -> PromptCacheLayout {
        let (_, current_hash) = canonical_agent_tool_manifest(current_tools);
        if current_hash != self.tool_manifest_sha256 {
            self.telemetry.prefix_drift_count =
                self.telemetry.prefix_drift_count.saturating_add(1);
        }
        let next_bp2 = stable_message_count.saturating_sub(1);
        if stable_message_count > 0
            && next_bp2 >= self.breakpoint_2_message_index
        {
            self.breakpoint_2_message_index = next_bp2;
        }
        self.telemetry.breakpoint_2_message_index =
            self.breakpoint_2_message_index;
        PromptCacheLayout {
            l0_static_prefix: self.l0_static_prefix.clone(),
            breakpoint_1_byte_offset: self.breakpoint_1_byte_offset,
            breakpoint_2_message_index: self.breakpoint_2_message_index,
            trailing_dynamic_block,
            tool_manifest_sha256: self.tool_manifest_sha256.clone(),
            static_prefix_sha256: self.static_prefix_sha256.clone(),
        }
    }

    /// Records provider usage tokens (`input`, `cache_read`, `cache_write`) for telemetry.
    pub const fn record_usage(
        &mut self,
        total_input_tokens: u64,
        cache_read_input_tokens: u64,
        cache_write_input_tokens: u64,
    ) {
        self.telemetry.turns_observed =
            self.telemetry.turns_observed.saturating_add(1);
        self.telemetry.total_input_tokens = self
            .telemetry
            .total_input_tokens
            .saturating_add(total_input_tokens);
        self.telemetry.total_cache_read_input_tokens = self
            .telemetry
            .total_cache_read_input_tokens
            .saturating_add(cache_read_input_tokens);
        self.telemetry.total_cache_write_input_tokens = self
            .telemetry
            .total_cache_write_input_tokens
            .saturating_add(cache_write_input_tokens);
        self.telemetry.last_cache_read_input_tokens = cache_read_input_tokens;
    }
}

/// Byte-stable UTF-8 character truncation that appends [`STABLE_TRUNCATION_SUFFIX`]
/// only when `text` strictly exceeds `max_chars`.
#[must_use]
pub fn stable_truncate_chars(text: &str, max_chars: usize) -> Option<String> {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    chars
        .next()
        .map(|_| format!("{head}{STABLE_TRUNCATION_SUFFIX}"))
}

fn canonical_agent_tool_manifest(
    tools: &[Arc<dyn AgentTool>],
) -> (String, String) {
    let mut schemas: Vec<&rpi_ai::types::Tool> =
        tools.iter().map(|tool| tool.schema()).collect();
    schemas.sort_by(|a, b| a.name.cmp(&b.name));
    let payload: Vec<serde_json::Value> = schemas
        .into_iter()
        .map(|tool| {
            serde_json::json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": canonicalize_json(tool.parameters.as_value()),
            })
        })
        .collect();
    let encoded = serde_json::to_string(&payload).unwrap_or_default();
    let digest = sha256_hex(encoded.as_bytes());
    (encoded, digest)
}

fn canonicalize_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_json(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items.iter().map(canonicalize_json).collect(),
        ),
        other => other.clone(),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
