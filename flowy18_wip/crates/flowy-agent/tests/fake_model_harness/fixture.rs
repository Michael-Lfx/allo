//! Real-engine offline harness primitives: canonical cross-OS temp workspaces,
//! scripted Wave 0 [`ModelProvider`], deterministic volume inspector, and
//! minimal OOXML `.xlsx` archive builder.

#![expect(
    dead_code,
    reason = "shared fake_model_harness fixture helpers; inspection accessors retained for regression tests"
)]
#![expect(clippy::expect_used, reason = "integration test fixture helpers")]

use std::collections::VecDeque;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use flowy_agent::scope::{ScopeError, VolumeFilesystemInspector, VolumeKind};
use flowy_agent_core::{
    ModelEventStream, ModelProvider, ModelRequest, ModelStreamEvent,
    ProviderError, TurnObserver, model_event_stream,
};

/// Cross-OS isolated scratch workspace canonicalized up-front so macOS
/// `/var -> /private/var` and Windows 8.3 short paths (`RUNNER~1`) never drift.
pub struct IsolatedWorkspace {
    root: PathBuf,
}

impl IsolatedWorkspace {
    pub fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let raw = std::env::temp_dir().join(format!(
            "flowy-w2-harness-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).expect("create isolated workspace");
        let canon = fs::canonicalize(&raw).unwrap_or(raw);
        let clean = flowy_agent::strip_verbatim_prefix(&canon);
        Self { root: clean }
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.root.join(rel)
    }
}

impl Drop for IsolatedWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Deterministic volume inspector for cross-OS fail-closed volume probe tests.
#[derive(Clone, Copy, Debug)]
pub struct FixedVolumeInspector {
    pub kind: VolumeKind,
    pub fs_name: &'static str,
}

impl FixedVolumeInspector {
    pub const fn local_default() -> Self {
        #[cfg(windows)]
        {
            Self {
                kind: VolumeKind::Ntfs,
                fs_name: "NTFS",
            }
        }
        #[cfg(target_os = "macos")]
        {
            Self {
                kind: VolumeKind::Apfs,
                fs_name: "apfs",
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            Self {
                kind: VolumeKind::Ext4,
                fs_name: "ext4",
            }
        }
    }
}

impl VolumeFilesystemInspector for FixedVolumeInspector {
    fn inspect_filesystem(
        &self,
        _canonical_path: &Path,
    ) -> Result<(VolumeKind, String), ScopeError> {
        Ok((self.kind, self.fs_name.to_owned()))
    }
}

/// Recorded provider invocation metadata for prompt-cache and retry assertions.
#[derive(Clone, Debug)]
pub struct RecordedProviderCall {
    pub model: String,
    pub system_prompt: String,
    pub message_count: usize,
}

/// One scripted response emitted by [`ScriptedModelProvider`].
#[derive(Clone, Debug)]
pub enum ScriptedReply {
    Events(Vec<Result<ModelStreamEvent, ProviderError>>),
    Fail(ProviderError),
}

impl ScriptedReply {
    pub fn text(body: impl Into<String>, cached_tokens: u64) -> Self {
        Self::Events(vec![
            Ok(ModelStreamEvent::TextDelta(body.into())),
            Ok(ModelStreamEvent::Usage {
                input_tokens: 1_000,
                output_tokens: 64,
                cached_input_tokens: cached_tokens,
            }),
            Ok(ModelStreamEvent::Completed {
                stop_reason: "stop".to_owned(),
            }),
        ])
    }

    pub fn tool_call(
        call_id: impl Into<String>,
        name: impl Into<String>,
        arguments: serde_json::Value,
        cached_tokens: u64,
    ) -> Self {
        Self::Events(vec![
            Ok(ModelStreamEvent::ToolCallDelta {
                call_id: call_id.into(),
                name: name.into(),
                arguments_delta: arguments.to_string(),
            }),
            Ok(ModelStreamEvent::Usage {
                input_tokens: 1_000,
                output_tokens: 48,
                cached_input_tokens: cached_tokens,
            }),
            Ok(ModelStreamEvent::Completed {
                stop_reason: "tool_use".to_owned(),
            }),
        ])
    }
}

/// Offline [`ModelProvider`] test double driving 100% real engine loops.
#[derive(Debug)]
pub struct ScriptedModelProvider {
    queue: Mutex<VecDeque<ScriptedReply>>,
    recorded: Mutex<Vec<RecordedProviderCall>>,
    fallback: ScriptedReply,
}

impl ScriptedModelProvider {
    pub fn new(replies: Vec<ScriptedReply>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::from(replies)),
            recorded: Mutex::new(Vec::new()),
            fallback: ScriptedReply::text("done", 800),
        })
    }

    pub fn calls(&self) -> Vec<RecordedProviderCall> {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn call_count(&self) -> usize {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[async_trait]
impl ModelProvider for ScriptedModelProvider {
    fn provider_name(&self) -> &'static str {
        "fake-scripted"
    }

    async fn stream_completion(
        &self,
        request: ModelRequest,
    ) -> Result<ModelEventStream, ProviderError> {
        if request.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(RecordedProviderCall {
                model: request.model.as_str().to_owned(),
                system_prompt: request.system_prompt,
                message_count: request.messages.len(),
            });
        let next = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| self.fallback.clone());
        match next {
            ScriptedReply::Events(events) => Ok(model_event_stream(events)),
            ScriptedReply::Fail(err) => Err(err),
        }
    }
}

pub struct NoopObserver;
impl TurnObserver for NoopObserver {}

/// Builds a minimal real OOXML `.xlsx` ZIP archive for deterministic verifier tests.
pub fn build_minimal_xlsx(
    date1904: bool,
    sheet_rows_xml: &str,
    shared_strings: &[&str],
) -> Vec<u8> {
    let wb_pr = if date1904 {
        r#"<workbookPr date1904="1"/>"#
    } else {
        r#"<workbookPr date1904="0"/>"#
    };
    let workbook_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  {wb_pr}
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#
    );
    let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="2">
    <xf numFmtId="0"/>
    <xf numFmtId="14"/>
  </cellXfs>
</styleSheet>"#;
    let sheet_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>{sheet_rows_xml}</sheetData>
</worksheet>"#
    );

    let mut entries: Vec<(&str, String)> = vec![
        ("xl/workbook.xml", workbook_xml),
        ("xl/_rels/workbook.xml.rels", rels_xml.to_owned()),
        ("xl/styles.xml", styles_xml.to_owned()),
        ("xl/worksheets/sheet1.xml", sheet_xml),
    ];
    if !shared_strings.is_empty() {
        let mut items = String::new();
        for text in shared_strings {
            items.push_str("<si><t>");
            items.push_str(text);
            items.push_str("</t></si>");
        }
        entries.push((
            "xl/sharedStrings.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{}" uniqueCount="{}">{items}</sst>"#,
                shared_strings.len(),
                shared_strings.len()
            ),
        ));
    }

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in &entries {
            zip.start_file(*name, options)
                .expect("start xlsx zip entry");
            zip.write_all(body.as_bytes())
                .expect("write xlsx zip entry");
        }
        zip.finish().expect("finish xlsx zip");
    }
    cursor.into_inner()
}

/// Creates a cross-OS directory link (Unix symlink, Windows NTFS junction without admin rights).
pub fn create_cross_os_dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
            .expect("create unix directory symlink");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("cmd.exe")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("invoke mklink /J");
        assert!(
            out.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
