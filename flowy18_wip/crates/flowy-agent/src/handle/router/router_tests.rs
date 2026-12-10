use super::*;
use crate::{AgentHandle, LlmConfig};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn router_prompt_and_dispatch_schema_enforce_turn_discipline_and_ro_limits() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-router-prompt-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();

    let prompt = build_router_system_prompt(&handle.inner, &router_id, false);
    assert!(prompt.contains("ONE short opening acknowledgement sentence"));
    assert!(prompt.contains("do NOT poll `query_work_status` repeatedly"));
    assert!(prompt.contains("start with 1-2 targeted web_search calls"));
    assert!(prompt.contains("5-8 dated, sourced items"));
    assert!(prompt.contains("at most 1-3 high-value pages"));
    assert!(prompt.contains("`web_search` and `web_fetch`"));
    assert!(prompt.contains(
        "`read_only` Workers otherwise only have `read_file`/`glob`/`grep`"
    ));
    assert!(prompt.contains(
        "Reading an existing Word (.docx), Excel (.xlsx), or PowerPoint (.pptx) file is `read_only`"
    ));
    assert!(
        prompt.contains("Do not prescribe shell, Python, pandoc, or unzip")
    );

    let tool = dispatch_work_tool(Arc::downgrade(&handle.inner), router_id);
    assert!(
        tool.parameters["properties"].get("web_access").is_none(),
        "dispatch_work no longer takes web_access"
    );
    let mode_desc = tool.parameters["properties"]["mode"]["description"]
        .as_str()
        .expect("mode description must exist");
    assert!(mode_desc.contains("web_search"));
    assert!(mode_desc.contains("read_file"));
    assert!(mode_desc.contains("no shell/curl"));
    assert!(mode_desc.contains("read_write"));
    assert!(mode_desc.contains(
        "Reading an existing .docx, .xlsx, or .pptx file is `read_only`"
    ));
    let brief_desc = tool.parameters["properties"]["brief"]["description"]
        .as_str()
        .expect("brief description must exist");
    assert!(brief_desc.contains("call read_file"));

    drop(handle);
    let _ = std::fs::remove_dir_all(dir);
}
