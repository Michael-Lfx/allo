use super::Package;
use roxmltree::{Document, Node};
pub(super) fn doc(xml: &str) -> Result<Document<'_>, String> {
    Document::parse(xml).map_err(|e| e.to_string())
}
pub(super) fn child<'a, 'b>(
    n: Node<'a, 'b>,
    tag: &str,
) -> Option<Node<'a, 'b>> {
    n.children().find(|c| c.has_tag_name(tag))
}
pub(super) fn describe(
    pkg: &Package,
) -> Result<Vec<serde_json::Value>, String> {
    if !pkg.has("xl/styles.xml") {
        return Ok(vec![]);
    }
    let text = pkg.part_text("xl/styles.xml")?;
    let d = doc(&text)?;
    let Some(group) = child(d.root_element(), "cellXfs") else {
        return Ok(vec![]);
    };
    Ok(group.children().filter(Node::is_element).take(64).enumerate().map(|(id,xf)|serde_json::json!({
 "style_id":id,"font":xf.attribute("fontId"),"fill":xf.attribute("fillId"),"border":xf.attribute("borderId"),
 "number_format":xf.attribute("numFmtId"),"alignment":child(xf,"alignment").and_then(|n|n.attribute("horizontal"))
 })).collect())
}
