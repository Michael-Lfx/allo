use super::{render, schema};
use serde_json::json;

#[test]
fn calendar_preflight_and_typed_values() {
    let mut args = json!({"path":"test.xlsx","sheets":[{"name":"明细","columns":[{"header":"订单时间","format":"time"},{"header":"持续时间","format":"duration"},{"header":"日期时间","format":"datetime"}],"rows":[[{"time":"09:05"},{"duration":"36:20:00"},{"datetime":"2024-02-29T10:30:05"}]]}]});
    let build = |a| schema::parse(a).map(|(_, m)| render::render(&m));
    assert!(build(args.clone()).unwrap().is_ok());
    args["sheets"][0]["rows"][0][0] = json!({"time":"24:00"});
    assert!(build(args.clone()).err().unwrap().contains("A2"));
    args["sheets"][0]["columns"][0]["format"] = json!("text");
    args["sheets"][0]["rows"][0][0] = json!("09:05");
    assert!(
        format!("{:?}", build(args).unwrap().err())
            .contains("XLSX_TEXT_FAKE_DATE")
    );
}

#[test]
fn office_formula_matrix() {
    let cases = [
        ("SUMIFS(B2:B4,A2:A4,\"SKU*\",B2:B4,\">1\")", "5"),
        ("COUNTIFS(A2:A4,\"SKU*\",B2:B4,\"<3\")", "1"),
        ("AVERAGEIF(A2:A4,\"SKU*\",B2:B4)", "2.5"),
        ("AVERAGEIFS(B2:B4,A2:A4,\"SKU*\")", "2.5"),
        ("IF(AND(B2=2,NOT(B3=4)),\"正常\",\"异常\")", "正常"),
        ("IFERROR(1/0,5)", "5"),
        ("IF(B2=2,\"001\",\"002\")", "001"),
        ("OR(B2>0,B3<0)", "1"),
        ("COUNT(B2:B4)", "3"),
        ("COUNTBLANK(B2:B5)", "1"),
        ("SMALL(B2:B4,2)", "3"),
        ("MEDIAN(B2:B4)", "3"),
        ("YEAR(DATE(2024,2,29))", "2024"),
        ("MONTH(DATE(2024,2,29))", "2"),
        ("DAY(DATE(2024,2,29))", "29"),
        ("HOUR(TIME(9,5,6))", "9"),
        ("MINUTE(TIME(9,5,6))", "5"),
        ("SECOND(TIME(9,5,6))", "6"),
        ("VLOOKUP(\"SKU01\",A2:B4,2,FALSE)", "2"),
        ("XLOOKUP(\"SKU02\",A2:A4,B2:B4)", "3"),
        ("INDEX(A2:A4,MATCH(3,B2:B4,0))", "SKU02"),
        ("ROUNDUP(1.1,0)", "2"),
        ("ROUNDDOWN(1.9,0)", "1"),
        ("INT(2.5)", "2"),
        ("MOD(7,3)", "1"),
        ("COUNTIF(A2:A4,\"08:00-09:00\")", "1"),
        ("SUMIF(A2:A4,A4,B2:B4)", "7"),
    ];
    for (idx, (expr, expected)) in cases.into_iter().enumerate() {
        let args = json!({"path":"test.xlsx","sheets":[{"name":"日报","columns":[{"header":"商品"},{"header":"数量","format":"number"},{"header":"结果"}],"rows":[["SKU01",2,{"formula":format!("={expr}")}],["SKU02",3],["08:00-09:00",7]]}]});
        let (_, m) = schema::parse(args).unwrap();
        let output =
            render::render(&m).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
        if let Some(dir) = std::env::var_os("FLOWY_EXCEL_TEST_OUTPUT") {
            std::fs::write(
                std::path::PathBuf::from(dir)
                    .join(format!("formula-{idx}.xlsx")),
                &output.bytes,
            )
            .unwrap();
        }
        assert_eq!(
            output
                .anchors
                .iter()
                .find(|a| a.anchor == "日报!C2")
                .unwrap()
                .value,
            expected,
            "{expr}"
        );
    }
}

#[test]
fn native_charts_include_formula_results_and_layout() {
    let charts=["pie","column","line"].into_iter().enumerate().map(|(i,kind)|json!({"kind":kind,"at":format!("E{}",i*20+2),"series":[{"name":"销售额","categories":"A2:A3","values":"C2:C3","color":"#FF3322"}],"labels":true})).collect::<Vec<_>>();
    let args = json!({"path":"test.xlsx","styles":{"title":{"bold":true,"size":16,"border":true,"background":"#DDDDDD"},"total":{"align":"right","bold":true}},"sheets":[{"name":"日报","columns":[{"header":"品类"},{"header":"单价","format":"currency"},{"header":"金额","format":"currency"}],"rows":[["女装",15,{"formula":"=B2*2"}],["童装",12,{"formula":"=B3*3"}],["合计",null,{"formula":"=SUM(C2:C3)"}]],"layout":{"merges":["A4:B4"],"autofit":true,"freeze_columns":1,"row_styles":{"1":"title"},"ranges":[{"range":"A4:C4","style":"total"}],"charts":charts,"conditional_formats":[{"range":"C2:C3","kind":"data_bar"},{"range":"B2:B3","kind":"color_scale"}]}}]});
    let (_, model) = schema::parse(args).unwrap();
    let out = render::render(&model).unwrap();
    crate::verify::validate_edit_candidate(&out.bytes, "xlsx").unwrap();
    if let Some(dir) = std::env::var_os("FLOWY_EXCEL_TEST_OUTPUT") {
        std::fs::write(
            std::path::PathBuf::from(dir).join("charts.xlsx"),
            out.bytes,
        )
        .unwrap();
    }
}

/// Mirrors the failed sales turns, including the original mixed time buckets.
#[test]
fn sales_day_all_hours_preflight() {
    let rows=(0..24).map(|hour|json!([{"time":format!("{hour:02}:05:00")},hour, 10+hour,{"formula":format!("=C{}*2",hour+2)}])).collect::<Vec<_>>();
    let totals=(0..24).map(|hour|json!([hour,{"formula":format!("=SUMIF('销售明细'!$B$2:$B$500,A{},'销售明细'!$D$2:$D$500)",hour+2)}])).collect::<Vec<_>>();
    let args = json!({"path":"today.xlsx","validate_only":true,"sheets":[
 {"name":"销售明细","columns":[{"header":"时间","format":"time"},{"header":"小时","format":"integer"},{"header":"单价","format":"currency"},{"header":"金额","format":"currency"}],"rows":rows},
 {"name":"分时段分析","columns":[{"header":"小时","format":"integer"},{"header":"销售额","format":"currency"}],"rows":totals,
 "total_row":[null,{"formula":"=SUM(B2:B25)"}],
 "layout":{"charts":[{"at":"D1","kind":"line","series":[{"name":"销售额","categories":"A2:A25","values":"B2:B25"}]}]}}]});
    let (_, model) = schema::parse(args).unwrap();
    let baseline = render::render(&model).unwrap();
    let anchor = baseline
        .anchors
        .iter()
        .find(|p| p.anchor == "分时段分析!B26")
        .unwrap();
    assert_eq!(anchor.value, "1032");
    if let Some(dir) = std::env::var_os("FLOWY_EXCEL_TEST_OUTPUT") {
        let root = std::path::PathBuf::from(dir);
        std::fs::write(root.join("sales.xlsx"), baseline.bytes).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..10 {
            std::hint::black_box(render::render(&model).unwrap());
        }
        eprintln!("sales_day warm mean {:?}", start.elapsed() / 10);
    }
}

#[test]
fn invalid_layout_never_reaches_guarded_write() {
    let args = json!({"path":"bad.xlsx","sheets":[{"name":"Data","columns":[{"header":"x"},{"header":"y"}],"rows":[["keep","value"]],"layout":{"merges":["A2:B2"]}}]});
    let (_, m) = schema::parse(args).unwrap();
    assert!(format!("{:?}", render::render(&m).err()).contains("hide data"));
}

#[test]
fn agent_cannot_request_dynamic_sources_or_cyclic_inputs() {
    for expr in [
        "=INDIRECT(\"A1\")",
        "=TODAY()",
        "=IF(1=1,1,A2)",
        "=SUM(A1:A60000)",
        "=XLOOKUP(1,B2:B3,C2:D3)",
    ] {
        let args = json!({"path":"bad.xlsx","sheets":[{"name":"Data","columns":[{"header":"input"}],"rows":[[{"formula":expr}]]}]});
        let (_, m) = schema::parse(args).unwrap();
        assert!(render::render(&m).is_err(), "{expr}");
    }
}
