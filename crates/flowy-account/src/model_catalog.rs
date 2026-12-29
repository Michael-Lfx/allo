use crate::error::AuthError;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CloudModel {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub max_tokens: u64,
    #[serde(default)]
    pub credit_rate: f64,
    /// Catalog-declared minimum plan tier; `0` means unrestricted.
    #[serde(default)]
    pub min_tier_level: i32,
    /// Catalog-declared vision support; `None` defers to local tier defaults.
    #[serde(default)]
    pub supports_vision: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AvailableModels {
    pub cloud: Vec<CloudModel>,
    pub effective_model_tier: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAvailableModels {
    cloud: Vec<RawCloudModel>,
    #[serde(default)]
    effective_model_tier: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCloudModel {
    #[serde(flatten)]
    model: CloudModel,
    #[serde(default)]
    extra: Value,
}

pub fn parse_available_models(
    value: &Value,
) -> Result<AvailableModels, AuthError> {
    let raw: RawAvailableModels = serde_json::from_value(value.clone())
        .map_err(|_| AuthError::Server("model catalog decode failed".into()))?;
    let mut seen = std::collections::HashMap::<String, usize>::new();
    let mut cloud = Vec::<CloudModel>::new();
    for entry in raw.cloud {
        let mut model = entry.model;
        if model.id.trim().is_empty() {
            continue;
        }
        if let Value::String(extra) = entry.extra {
            if let Ok(value) = serde_json::from_str::<Value>(&extra) {
                apply_extra(&mut model, &value);
            }
        } else {
            apply_extra(&mut model, &entry.extra);
        }
        if let Some(&index) = seen.get(&model.id) {
            let first = &cloud[index];
            if first.min_tier_level != model.min_tier_level
                || first.endpoint != model.endpoint
                || first.supports_vision != model.supports_vision
            {
                return Err(AuthError::Server(
                    "conflicting model permissions".into(),
                ));
            }
            continue;
        }
        seen.insert(model.id.clone(), cloud.len());
        cloud.push(model);
    }
    Ok(AvailableModels {
        cloud,
        effective_model_tier: raw.effective_model_tier,
    })
}

fn apply_extra(model: &mut CloudModel, extra: &Value) {
    if let Some(value) = extra.get("context_window").and_then(Value::as_u64) {
        model.context_window = value;
    }
    if let Some(value) = extra.get("max_tokens").and_then(Value::as_u64) {
        model.max_tokens = value;
    }
    if let Some(value) = extra.get("credit_rate").and_then(Value::as_f64) {
        model.credit_rate = value;
    }
    if let Some(vision) = parse_extra_vision(extra) {
        model.supports_vision = Some(vision);
    }
}

fn parse_extra_vision(extra: &Value) -> Option<bool> {
    if let Some(flag) = extra
        .get("supports_vision")
        .or_else(|| extra.get("supportsVision"))
        .and_then(Value::as_bool)
    {
        return Some(flag);
    }
    if let Some(flag) = extra.get("vision").and_then(Value::as_bool) {
        return Some(flag);
    }
    if let Some(modalities) = extra
        .get("input_modalities")
        .or_else(|| extra.get("inputModalities"))
        .and_then(Value::as_array)
    {
        let has_image = modalities.iter().any(|entry| {
            entry
                .as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("image"))
        });
        return Some(has_image);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::parse_available_models;
    use serde_json::json;

    // Structural fixture: only the first entry is from the documented cloud sample.
    // Remaining IDs are synthetic and never used in production.
    fn fixture() -> serde_json::Value {
        serde_json::from_str(r#"{
            "cloud": [
                {"id":"AIPC-deepseek-v4-flash","name":"Deepseek-v4-flash","endpoint":"https://server.flowyaipc.com/claw/v1","minTierLevel":1,"extra":"{\"context_window\":1000000,\"max_tokens\":384000,\"credit_rate\":0.5}"},
                {"id":"fixture-2"}, {"id":"fixture-3"}, {"id":"fixture-4"},
                {"id":"fixture-5"}, {"id":"fixture-6"}, {"id":"fixture-7"},
                {"id":"fixture-8"}, {"id":"fixture-9"}, {"id":"fixture-10"},
                {"id":"fixture-11"}, {"id":"fixture-12"}
            ], "auto": [{"id":"AIPC-auto-fixture"}], "effectiveModelTier": 0
        }"#).unwrap()
    }

    #[test]
    fn parses_cloud_models_and_extra_fields() {
        let catalog = parse_available_models(&fixture()).unwrap();
        assert_eq!(catalog.cloud.len(), 12);
        assert_eq!(catalog.cloud[0].id, "AIPC-deepseek-v4-flash");
        assert_eq!(catalog.cloud[0].context_window, 1_000_000);
        assert_eq!(catalog.cloud[0].max_tokens, 384_000);
        assert_eq!(catalog.cloud[0].credit_rate, 0.5);
        assert_eq!(catalog.cloud[0].min_tier_level, 1);
        assert_eq!(catalog.cloud[1].min_tier_level, 0);
    }

    #[test]
    fn ignores_auto_and_missing_ids_without_panicking() {
        let value = json!({"auto": [{"id":"AIPC-auto-test"}], "cloud": [{"name":"missing"}, {"id":"ok"}]});
        let catalog = parse_available_models(&value).unwrap();
        assert_eq!(catalog.cloud.len(), 1);
        assert_eq!(catalog.cloud[0].id, "ok");
    }

    #[test]
    fn missing_cloud_is_not_a_successful_empty_snapshot() {
        assert!(parse_available_models(&json!({"auto": []})).is_err());
        assert!(parse_available_models(&json!({"cloud": null})).is_err());
        assert_eq!(
            parse_available_models(&json!({"cloud": []}))
                .unwrap()
                .cloud
                .as_slice(),
            []
        );
    }

    #[test]
    fn object_extra_and_duplicate_ids_preserve_first_server_entry() {
        let value = json!({"cloud":[
            {"id":"one","name":"first","extra":{"context_window":42,"max_tokens":12,"credit_rate":0.25}},
            {"id":"one","name":"duplicate"}
        ]});
        let catalog = parse_available_models(&value).unwrap();
        assert_eq!(catalog.cloud.len(), 1);
        assert_eq!(catalog.cloud[0].name, "first");
        assert_eq!(catalog.cloud[0].context_window, 42);
        assert_eq!(catalog.cloud[0].max_tokens, 12);
        assert_eq!(catalog.cloud[0].credit_rate, 0.25);
    }

    #[test]
    fn conflicting_permissions_cannot_hide_behind_a_duplicate_id() {
        let model = json!({"id":"one","endpoint":"https://example.test","minTierLevel":1,"supportsVision":true});
        for (key, changed) in [
            ("minTierLevel", json!(2)),
            ("endpoint", json!("https://example.invalid")),
            ("extra", json!({"supports_vision":false})),
        ] {
            let mut duplicate = model.clone();
            duplicate[key] = changed;
            for pair in [json!([model, duplicate]), json!([duplicate, model])] {
                assert!(
                    parse_available_models(&json!({"cloud":pair})).is_err(),
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn missing_fields_use_defaults() {
        let catalog = parse_available_models(&json!({"cloud":[{}]})).unwrap();
        assert_eq!(catalog.cloud.as_slice(), []);
    }

    #[test]
    fn parses_vision_capability_from_extra_and_top_level() {
        let payload = json!({
            "cloud": [
                { "id": "m-none" },
                { "id": "m-sv-true", "extra": "{\"supports_vision\":true}" },
                { "id": "m-sv-false", "extra": { "supports_vision": false, "input_modalities": ["text", "image"] } },
                { "id": "m-vision-true", "extra": { "vision": true } },
                { "id": "m-vision-false", "extra": { "vision": false } },
                { "id": "m-mod-img", "extra": { "input_modalities": ["text", "IMAGE"] } },
                { "id": "m-mod-text", "extra": { "input_modalities": ["text"] } },
                { "id": "m-mod-empty", "extra": { "input_modalities": [] } },
                { "id": "m-top-true", "supportsVision": true },
                { "id": "m-top-override", "supportsVision": true, "extra": { "supports_vision": false } }
            ]
        });
        let catalog = parse_available_models(&payload).unwrap();
        let vision_of = |id: &str| {
            catalog
                .cloud
                .iter()
                .find(|m| m.id == id)
                .expect("model present")
                .supports_vision
        };
        assert_eq!(vision_of("m-none"), None);
        assert_eq!(vision_of("m-sv-true"), Some(true));
        assert_eq!(vision_of("m-sv-false"), Some(false));
        assert_eq!(vision_of("m-vision-true"), Some(true));
        assert_eq!(vision_of("m-vision-false"), Some(false));
        assert_eq!(vision_of("m-mod-img"), Some(true));
        assert_eq!(vision_of("m-mod-text"), Some(false));
        assert_eq!(vision_of("m-mod-empty"), Some(false));
        assert_eq!(vision_of("m-top-true"), Some(true));
        assert_eq!(vision_of("m-top-override"), Some(false));
    }
}
