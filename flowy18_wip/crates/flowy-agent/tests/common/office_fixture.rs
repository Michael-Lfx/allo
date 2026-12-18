//! Test-only producer of deterministic files. Verification and publication
//! still use the actual Worker tools and the session's real output directory.
use flowy_agent_core::{
    ToolCallArgs, ToolDefinition, ToolExecutionResult, ToolExposure,
    ToolProvider, ToolProviderContext, ToolRegistry, ToolRunContext,
};
use serde_json::{Value, json};
use std::{io::Write, path::Path, sync::Arc};

pub struct OfficeFixture;
impl ToolProvider for OfficeFixture {
    fn id(&self) -> &'static str {
        "office-fixture"
    }
    fn register_tools(
        &self,
        _: &ToolProviderContext<'_>,
        registry: &ToolRegistry,
    ) {
        let schema = json!({
            "type":"object","required":["path"],
            "properties":{"path":{"type":"string"},"title":{"type":"string"},
                "slides":{"type":"array","items":{"type":"string"}}}
        });
        let def = ToolDefinition::new(
            "fixture_office_output",
            "Prepare test input",
            schema,
            |args: ToolCallArgs, ctx: ToolRunContext| {
                Box::pin(async move { prepare(args, ctx) })
            },
        );
        registry.register(Arc::new(def.with_exposure(ToolExposure::Eager)));
    }
}

fn prepare(args: ToolCallArgs, ctx: ToolRunContext) -> ToolExecutionResult {
    let root = ctx.output_root.or_else(|| ctx.cwd.map(Into::into)).unwrap();
    let file = args.arguments["path"].as_str().unwrap();
    assert_eq!(Path::new(file).file_name().unwrap(), file);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join(file);
    let anchors = match path.extension().unwrap().to_str().unwrap() {
        "pptx" => {
            let slides: Vec<String> =
                serde_json::from_value(args.arguments["slides"].clone())
                    .unwrap();
            let title = args.arguments["title"].as_str().unwrap();
            super::deck::write_deck(&path, title, &slides).unwrap();
            json!([{"anchor":"S0-title","value":title}])
        }
        "xlsx" => sales(&path),
        "docx" => report(&path),
        _ => panic!("unsupported fixture"),
    };
    ToolExecutionResult::success_value(json!({"path":path,"anchors":anchors}))
}

fn sales(path: &Path) -> Value {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("明细").unwrap();
    sheet.write_string(0, 0, "金额").unwrap();
    sheet.write_number(1, 0, 20).unwrap();
    sheet.write_number(2, 0, 30).unwrap();
    book.save(path).unwrap();
    json!([{"anchor":"A1","value":"金额"},{"anchor":"A2","value":"20"},{"anchor":"A3","value":"30"}])
}
fn report(path: &Path) -> Value {
    let mut file = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    file.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    file.write_all(r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:bookmarkStart w:id="0" w:name="summary"/><w:r><w:t>季度经营报告</w:t></w:r></w:p><w:p><w:r><w:t>本季度经营概况</w:t></w:r></w:p><w:p><w:r><w:t>下季度工作计划</w:t></w:r></w:p></w:body></w:document>"#.as_bytes()).unwrap();
    file.finish().unwrap();
    json!([{"anchor":"summary","value":"季度经营报告"}])
}
