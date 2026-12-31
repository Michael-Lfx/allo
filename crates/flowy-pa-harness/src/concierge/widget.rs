use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn only(v: &Value, keys: &str) -> bool {
    v.as_object().is_some_and(|o| {
        o.keys().all(|k| keys.split_whitespace().any(|s| s == k))
    })
}
fn one(v: &Value, values: &str) -> bool {
    v.as_str()
        .is_some_and(|s| values.split_whitespace().any(|x| x == s))
}
fn label(v: &Value) -> bool {
    v.is_string()
        || (only(v, "string")
            && one(
                &v["string"],
                "send dismiss typeOwn addOwn typeAnswer optional connect notNow deviceConnectNote share shareLocationTitle",
            ))
}
fn https(v: &Value) -> bool {
    v.as_str()
        .and_then(|url| url.strip_prefix("https://"))
        .is_some_and(|s| !s.is_empty() && !s.starts_with('/'))
}
fn component(v: &Value) -> bool {
    let optional =
        |key: &str, check: fn(&Value) -> bool| v.get(key).is_none_or(check);
    if !optional("icon", |t| {
        one(
            t,
            "moon heart steps flame run map-pin clock calendar info alert",
        )
    }) || !optional("href", |t| {
        https(t)
            || t.as_str()
                .and_then(|s| s.strip_prefix("maps://"))
                .is_some_and(|s| !s.is_empty())
    }) || !optional("align", |t| one(t, "start center end stretch"))
        || !optional("caption", label)
        || !optional("unit", label)
    {
        return false;
    }
    match v["component"].as_str().unwrap_or_default() {
        "Text" => {
            only(v, "id component text variant tone icon href")
                && label(&v["text"])
                && optional("variant", |t| {
                    one(t, "h1 h2 h3 h4 h5 caption body")
                })
                && optional("tone", |t| one(t, "info warning success"))
        }
        "Stat" => {
            only(v, "id component label value unit caption range icon")
                && label(&v["label"])
                && (v["value"].is_string() || v["value"].is_number())
                && optional("range", |r| {
                    only(r, "low high")
                        && r["low"]
                            .as_f64()
                            .zip(r["high"].as_f64())
                            .is_some_and(|(a, b)| a <= b)
                })
        }
        "Chart" => {
            only(v, "id component kind points unit caption")
                && v["kind"] == "bar"
                && v["points"].as_array().is_some_and(|p| {
                    (1..=14).contains(&p.len())
                        && p.iter().all(|b| {
                            only(b, "label value highlight")
                                && b["label"].is_string()
                                && b["value"].is_number()
                                && b.get("highlight")
                                    .is_none_or(|h| one(h, "accent warning"))
                        })
                })
        }
        "Progress" => {
            only(v, "id component value max label")
                && v["value"].is_number()
                && optional("max", Value::is_number)
                && optional("label", label)
        }
        "Image" => {
            only(v, "id component url description fit variant")
                && https(&v["url"])
                && optional("description", label)
                && optional("fit", |t| {
                    one(t, "contain cover fill none scaleDown")
                })
                && optional("variant", |t| {
                    one(
                        t,
                        "icon avatar smallFeature mediumFeature largeFeature header",
                    )
                })
        }
        "List" => {
            only(v, "id component children direction align")
                && v["children"].is_array()
                && optional("direction", |t| one(t, "vertical horizontal"))
        }
        "Row" | "Column" => {
            only(
                v,
                if v["component"] == "Row" {
                    "id component children justify align icon href"
                } else {
                    "id component children justify align"
                },
            ) && v["children"].is_array()
                && optional("justify", |t| {
                    one(
                        t,
                        "center end spaceAround spaceBetween spaceEvenly start stretch",
                    )
                })
        }
        _ => false,
    }
}
// Validate disconnected components too. Cache the presence of a link so a
// shared subtree cannot multiply traversal work or nest two click targets.
fn visit<'a>(
    id: &'a str,
    nodes: &HashMap<&'a str, &'a Value>,
    seen: &mut HashSet<&'a str>,
    done: &mut HashMap<&'a str, bool>,
) -> Option<bool> {
    if let Some(value) = done.get(id) {
        return Some(*value);
    }
    if !seen.insert(id) {
        return None;
    }
    let node = nodes.get(id)?;
    let own = node.get("href").is_some();
    let mut nested = false;
    if let Some(children) = node["children"].as_array() {
        for child in children {
            nested |= visit(child.as_str()?, nodes, seen, done)?;
        }
    }
    if own && nested {
        return None;
    }
    done.insert(id, own || nested);
    Some(own || nested)
}
pub(super) fn valid(args: &Value) -> bool {
    let ui = &args["ui"];
    if !only(args, "ui text")
        || !only(ui, "components")
        || ui.to_string().encode_utf16().count() > 8000
        || args["text"].as_str().is_none_or(|s| {
            s.trim().is_empty() || s.encode_utf16().count() > 2000
        })
    {
        return false;
    }
    let mut nodes = HashMap::new();
    let Some(items) = ui["components"].as_array() else {
        return false;
    };
    for node in items {
        let Some(id) = node["id"].as_str() else {
            return false;
        };
        if id.is_empty() || nodes.insert(id, node).is_some() || !component(node)
        {
            return false;
        }
    }
    let mut seen = HashSet::new();
    let mut done = HashMap::new();
    nodes.contains_key("root")
        && nodes
            .keys()
            .all(|id| visit(id, &nodes, &mut seen, &mut done).is_some())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn card_graph_is_static_bounded_and_unambiguous() {
        let base = json!({"ui":{"components":[{"id":"root","component":"Row","children":["item"]},{"id":"item","component":"Text","text":"hi"}]},"text":"hi"});
        assert!(valid(&base));
        for bad in [
            json!({"id":"item","component":"Row","children":["root"]}),
            json!({"id":"item","component":"List","children":["unknown"]}),
            json!({"id":"item","component":"Image","url":"file:///data"}),
            json!({"id":"item","component":"Text","text":{"path":"/data"}}),
            json!({"id":"item","component":"Text","text":"x","bind":{}}),
            json!({"id":"root","component":"Text","text":"x"}),
            json!({"id":"item","component":"Button","child":"root"}),
        ] {
            let mut x = base.clone();
            x["ui"]["components"][1] = bad;
            assert!(!valid(&x));
        }
        let mut x = base.clone();
        x["text"] = json!("🎉".repeat(1001));
        assert!(!valid(&x));
        let mut x = base.clone();
        x["ui"]["components"][0]["href"] = json!("https://example.org");
        x["ui"]["components"][1]["href"] = json!("maps://?q=A");
        assert!(!valid(&x));
    }
}
