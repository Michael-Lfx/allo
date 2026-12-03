//! Bounded, local-only capture of failed provider SSE streams.
//!
//! Successful streams are represented by their normalized conversation events.
//! A malformed stream has no equivalent normalized form, so retain the raw
//! bytes locally for diagnosis without copying every successful response.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use uuid::Uuid;

const MAX_CAPTURE_BYTES: usize = 256 * 1024;
const DIAGNOSTIC_DIRECTORY: &str = "diagnostics/failed-provider-sse";
pub(crate) const MALFORMED_ARGS_EXCERPT_RADIUS_CHARS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct MalformedArgsExcerpt {
    pub(crate) tool: String,
    pub(crate) call_id: String,
    pub(crate) total_chars: usize,
    pub(crate) error_line: usize,
    pub(crate) error_column: usize,
    pub(crate) excerpt: String,
}

impl MalformedArgsExcerpt {
    /// Extract a UTF-8 char-boundary safe window of ~500 Unicode scalar values
    /// before and after `serde_json::Error`'s `(line, column)` location.
    pub(crate) fn from_parse_error(
        tool: &str,
        call_id: &str,
        raw: &str,
        error: &serde_json::Error,
    ) -> Self {
        let error_line = error.line();
        let error_column = error.column();
        let excerpt = extract_error_window(
            raw,
            error_line,
            error_column,
            MALFORMED_ARGS_EXCERPT_RADIUS_CHARS,
        );
        Self {
            tool: tool.to_owned(),
            call_id: call_id.to_owned(),
            total_chars: raw.chars().count(),
            error_line,
            error_column,
            excerpt,
        }
    }
}

fn extract_error_window(raw: &str, line: usize, column: usize, radius_chars: usize) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut line_start = 0usize;
    let target_newlines = line.saturating_sub(1);
    if target_newlines > 0 {
        let mut seen = 0usize;
        for (idx, byte) in raw.bytes().enumerate() {
            if byte == b'\n' {
                seen += 1;
                if seen == target_newlines {
                    line_start = idx + 1;
                    break;
                }
            }
        }
        if seen < target_newlines {
            line_start = raw.len();
        }
    }
    let raw_pivot = line_start
        .saturating_add(column.saturating_sub(1))
        .min(raw.len());
    let mut pivot = raw_pivot;
    while pivot > 0 && !raw.is_char_boundary(pivot) {
        pivot -= 1;
    }

    let start = if radius_chars == 0 {
        pivot
    } else {
        raw[..pivot]
            .char_indices()
            .rev()
            .nth(radius_chars - 1)
            .map(|(idx, _)| idx)
            .unwrap_or(0)
    };
    let end = raw[pivot..]
        .char_indices()
        .nth(radius_chars)
        .map(|(idx, _)| pivot + idx)
        .unwrap_or(raw.len());

    raw[start..end].to_owned()
}

#[derive(Clone, Debug)]
pub(crate) struct FailedSseCaptureContext {
    directory: PathBuf,
    provider: &'static str,
    model: String,
    turn_id: Option<String>,
}

impl FailedSseCaptureContext {
    pub(crate) fn for_openai_compatible(model: &str, turn_id: Option<String>) -> Self {
        Self {
            directory: nomi_config::data_dir().join(DIAGNOSTIC_DIRECTORY),
            provider: "openai-compatible",
            model: model.to_owned(),
            turn_id,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_directory(
        directory: PathBuf,
        provider: &'static str,
        model: impl Into<String>,
        turn_id: Option<String>,
    ) -> Self {
        Self {
            directory,
            provider,
            model: model.into(),
            turn_id,
        }
    }
}

pub(crate) struct FailedSseCapture {
    context: FailedSseCaptureContext,
    bytes: Vec<u8>,
    truncated: bool,
}

impl FailedSseCapture {
    pub(crate) fn new(context: FailedSseCaptureContext) -> Self {
        Self {
            context,
            bytes: Vec::new(),
            truncated: false,
        }
    }

    pub(crate) fn record(&mut self, chunk: &[u8]) {
        let remaining = MAX_CAPTURE_BYTES.saturating_sub(self.bytes.len());
        let take = remaining.min(chunk.len());
        self.bytes.extend_from_slice(&chunk[..take]);
        self.truncated |= take < chunk.len();
    }

    pub(crate) fn persist(
        &self,
        reason: &str,
        malformed_args_excerpt: Option<&MalformedArgsExcerpt>,
    ) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.context.directory).map_err(|error| {
            format!(
                "create failed-SSE diagnostic directory {}: {error}",
                self.context.directory.display()
            )
        })?;

        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or_default();
        let stem = format!(
            "{timestamp_ms}-{}-{}",
            safe_filename_component(self.context.turn_id.as_deref().unwrap_or("unattributed")),
            Uuid::now_v7()
        );
        let sse_path = self.context.directory.join(format!("{stem}.sse"));
        let metadata_path = self.context.directory.join(format!("{stem}.json"));

        write_new_file(&sse_path, &self.bytes)?;
        let metadata = FailedSseMetadata {
            format: "nomi.failed-provider-sse.v1",
            provider: self.context.provider,
            model: &self.context.model,
            turn_id: self.context.turn_id.as_deref(),
            failure_reason: reason,
            captured_at_unix_ms: timestamp_ms,
            captured_bytes: self.bytes.len(),
            byte_limit: MAX_CAPTURE_BYTES,
            truncated: self.truncated,
            sse_file: sse_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default(),
            malformed_args_excerpt,
        };
        let metadata_bytes = serde_json::to_vec_pretty(&metadata)
            .map_err(|error| format!("serialize failed-SSE metadata: {error}"))?;
        write_new_file(&metadata_path, &metadata_bytes)?;

        Ok(sse_path)
    }
}

#[derive(Serialize)]
struct FailedSseMetadata<'a> {
    format: &'static str,
    provider: &'static str,
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_id: Option<&'a str>,
    failure_reason: &'a str,
    captured_at_unix_ms: u128,
    captured_bytes: usize,
    byte_limit: usize,
    truncated: bool,
    sse_file: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    malformed_args_excerpt: Option<&'a MalformedArgsExcerpt>,
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension(format!("{}.tmp", Uuid::now_v7()));
    std::fs::write(&temporary, bytes)
        .map_err(|error| format!("write failed-SSE diagnostic {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!(
            "publish failed-SSE diagnostic {} -> {}: {error}",
            temporary.display(),
            path.display()
        )
    })
}

fn safe_filename_component(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        .take(64)
        .collect();
    if filtered.is_empty() {
        "unattributed".to_owned()
    } else {
        filtered
    }
}

#[cfg(test)]
mod tests {
    use super::{FailedSseCapture, FailedSseCaptureContext, MAX_CAPTURE_BYTES};

    #[test]
    fn persists_exact_bytes_and_bounded_metadata() {
        let directory = std::env::temp_dir().join(format!("nomi-failed-sse-{}", uuid::Uuid::now_v7()));
        let context = FailedSseCaptureContext::with_directory(
            directory.clone(),
            "test-provider",
            "test-model",
            Some("turn-1".into()),
        );
        let mut capture = FailedSseCapture::new(context);
        let prefix = b"data: first\n\ndata: second\n\n";
        let overflow = vec![b'x'; MAX_CAPTURE_BYTES];
        capture.record(prefix);
        capture.record(&overflow);

        let sse_path = capture
            .persist("malformed tool arguments", None)
            .expect("capture persists");
        assert_eq!(
            std::fs::read(&sse_path).expect("read persisted SSE"),
            [prefix.as_slice(), &overflow[..MAX_CAPTURE_BYTES - prefix.len()]].concat()
        );

        let metadata_path = sse_path.with_extension("json");
        let metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(&metadata_path).expect("read persisted metadata"),
        )
        .expect("metadata JSON");
        assert_eq!(metadata["provider"], "test-provider");
        assert_eq!(metadata["turn_id"], "turn-1");
        assert_eq!(metadata["failure_reason"], "malformed tool arguments");
        assert_eq!(metadata["captured_bytes"], MAX_CAPTURE_BYTES);
        assert_eq!(metadata["truncated"], true);
        assert!(metadata.get("malformed_args_excerpt").is_none());

        std::fs::remove_dir_all(directory).expect("remove test diagnostics");
    }

    #[test]
    fn malformed_args_excerpt_centers_on_error_column_with_multibyte_cjk_safety() {
        let prefix = "边界层黏性底层分析".repeat(90); // 810 CJK chars (2430 UTF-8 bytes)
        let suffix = "激波干扰控制方法说明".repeat(90); // 900 CJK chars (2700 UTF-8 bytes)
        let broken = format!(r#"{{"before":"{prefix}", broken_unquoted_key: "{suffix}"}}"#);
        let parse_err = serde_json::from_str::<serde_json::Value>(&broken)
            .expect_err("unquoted key must fail JSON parse");

        let excerpt = super::MalformedArgsExcerpt::from_parse_error(
            "ls_patch_activities",
            "call_cjk",
            &broken,
            &parse_err,
        );

        assert_eq!(excerpt.tool, "ls_patch_activities");
        assert_eq!(excerpt.call_id, "call_cjk");
        assert_eq!(excerpt.total_chars, broken.chars().count());
        assert_eq!(excerpt.error_line, parse_err.line());
        assert_eq!(excerpt.error_column, parse_err.column());
        assert!(
            excerpt.excerpt.contains("broken_unquoted_key"),
            "excerpt must preserve the broken token at error_column: {}",
            excerpt.excerpt
        );
        let excerpt_chars = excerpt.excerpt.chars().count();
        assert!(
            excerpt_chars <= super::MALFORMED_ARGS_EXCERPT_RADIUS_CHARS * 2 + 1,
            "excerpt must be bounded to ~+-500 chars, got {excerpt_chars}"
        );
        assert!(
            excerpt_chars >= 900,
            "excerpt should capture ~500 chars on both sides when available, got {excerpt_chars}"
        );
    }

    #[test]
    fn persists_malformed_args_excerpt_in_metadata_even_when_sse_is_truncated() {
        let directory = std::env::temp_dir().join(format!(
            "nomi-failed-sse-excerpt-{}",
            uuid::Uuid::now_v7()
        ));
        let context = FailedSseCaptureContext::with_directory(
            directory.clone(),
            "openai-compatible",
            "test-model",
            Some("turn-excerpt".into()),
        );
        let mut capture = FailedSseCapture::new(context);
        let overflow = vec![b'a'; MAX_CAPTURE_BYTES + 1024];
        capture.record(&overflow);

        let raw = r#"{"ops":[{"prompt":"边界层"}, bad_key: 1]}"#;
        let parse_err = serde_json::from_str::<serde_json::Value>(raw).unwrap_err();
        let excerpt = super::MalformedArgsExcerpt::from_parse_error(
            "ls_patch_activities",
            "call_1",
            raw,
            &parse_err,
        );

        let sse_path = capture
            .persist("malformed JSON arguments", Some(&excerpt))
            .expect("capture persists");
        let metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(sse_path.with_extension("json")).expect("read persisted metadata"),
        )
        .expect("metadata JSON");

        assert_eq!(metadata["truncated"], true);
        assert_eq!(metadata["malformed_args_excerpt"]["tool"], "ls_patch_activities");
        assert_eq!(metadata["malformed_args_excerpt"]["call_id"], "call_1");
        assert_eq!(
            metadata["malformed_args_excerpt"]["total_chars"],
            raw.chars().count()
        );
        assert_eq!(
            metadata["malformed_args_excerpt"]["error_column"],
            parse_err.column()
        );
        assert!(
            metadata["malformed_args_excerpt"]["excerpt"]
                .as_str()
                .is_some_and(|s| s.contains("bad_key"))
        );

        std::fs::remove_dir_all(directory).expect("remove test diagnostics");
    }
}
