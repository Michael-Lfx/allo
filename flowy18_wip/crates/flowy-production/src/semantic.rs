//! Semantic cast and storyboard records produced by a text model.
//!
//! The model call stays in the host. This module only checks the JSON,
//! writes the bible cards, and replaces one episode's storyboard.

use serde_json::Value;

use crate::error::StoreError;
use crate::store::{ProductionStore, SegmentDraft};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookVariant {
    pub name: String,
    pub styling: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonCard {
    pub name: String,
    pub role: String,
    pub appearance: String,
    pub styling: String,
    pub variants: Vec<LookVariant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceCard {
    pub location: String,
    pub time: String,
    pub space: String,
    pub light: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropCard {
    pub name: String,
    pub kind: String,
    pub look: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastSheet {
    pub people: Vec<PersonCard>,
    pub places: Vec<PlaceCard>,
    pub props: Vec<PropCard>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardShot {
    pub title: String,
    pub description: String,
    pub atmosphere: String,
    pub video_prompt: String,
    pub duration_secs: u32,
    pub shot_type: String,
    pub angle: String,
    pub movement: String,
    pub scene: Option<String>,
    pub characters: Vec<String>,
    pub props: Vec<String>,
}

const PROP_LIMIT: usize = 3;

/// Pull a JSON object out of a model reply, including fenced output.
pub fn json_object(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    let stripped = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(value) = serde_json::from_str::<Value>(stripped) {
        return as_object(value);
    }
    let start = stripped.find('{').ok_or_else(|| "json".to_string())?;
    let end = stripped.rfind('}').ok_or_else(|| "json".to_string())?;
    let slice = stripped
        .get(start..=end)
        .ok_or_else(|| "json".to_string())?;
    as_object(serde_json::from_str(slice).map_err(|_| "json".to_string())?)
}

fn as_object(value: Value) -> Result<Value, String> {
    if value.as_object().is_some() {
        Ok(value)
    } else {
        Err("json".to_string())
    }
}

#[must_use]
pub fn parse_cast(value: &Value) -> CastSheet {
    let mut people = Vec::new();
    for item in array(value, "characters") {
        let Some(name) = clean_name(field(item, &["name"])) else {
            continue;
        };
        let card = PersonCard {
            name,
            role: field(item, &["role"]),
            appearance: field(item, &["appearance", "look"]),
            styling: field(item, &["styling", "costume"]),
            variants: parse_variants(item),
        };
        merge_person(&mut people, card);
    }
    let mut places = Vec::new();
    for item in array(value, "scenes") {
        let Some(location) = clean_name(field(item, &["location", "name"]))
        else {
            continue;
        };
        let card = PlaceCard {
            location,
            time: field(item, &["time"]),
            space: field(item, &["prompt", "space", "description"]),
            light: field(item, &["lighting", "light"]),
        };
        if !places.iter().any(|place: &PlaceCard| {
            place.location == card.location && place.time == card.time
        }) {
            places.push(card);
        }
    }
    let mut props = Vec::new();
    for item in array(value, "props") {
        if props.len() >= PROP_LIMIT {
            break;
        }
        let Some(name) = clean_name(field(item, &["name"])) else {
            continue;
        };
        if props.iter().any(|prop: &PropCard| prop.name == name) {
            continue;
        }
        props.push(PropCard {
            name,
            kind: field(item, &["type", "kind"]),
            look: field(item, &["description", "look"]),
        });
    }
    CastSheet {
        people,
        places,
        props,
    }
}

#[must_use]
pub fn parse_board(value: &Value) -> Vec<BoardShot> {
    let mut shots = Vec::new();
    for item in array(value, "segments") {
        let description = field(item, &["description"]);
        if description.is_empty() {
            continue;
        }
        let scene = clean_name(field(item, &["scene", "location"]));
        let title = {
            let given = field(item, &["title"]);
            if given.is_empty() {
                format!("段落 {}", shots.len().saturating_add(1))
            } else {
                given
            }
        };
        let video_prompt = {
            let given = field(item, &["video_prompt", "prompt"]);
            if given.is_empty() {
                description.clone()
            } else {
                given
            }
        };
        shots.push(BoardShot {
            title,
            video_prompt,
            atmosphere: field(item, &["atmosphere"]),
            duration_secs: duration_secs(item.get("duration")),
            shot_type: or_default(field(item, &["shot_type"]), "中景"),
            angle: or_default(field(item, &["angle"]), "平视"),
            movement: or_default(field(item, &["movement"]), "固定"),
            scene,
            characters: name_list(item.get("characters")),
            props: name_list(item.get("props")),
            description,
        });
    }
    shots
}

/// Replace video prompts when a later pass returns one prompt per segment.
pub fn apply_video_prompts(shots: &mut [BoardShot], value: &Value) {
    let mut items = array(value, "prompts");
    if items.is_empty() {
        items = array(value, "segments");
    }
    for (index, item) in items.iter().enumerate() {
        let prompt = field(item, &["video_prompt", "prompt"]);
        if prompt.is_empty() {
            continue;
        }
        let slot = match item.get("number").and_then(Value::as_u64) {
            Some(number) if number >= 1 => {
                usize::try_from(number - 1).unwrap_or(index)
            }
            _ => index,
        };
        if let Some(shot) = shots.get_mut(slot) {
            shot.video_prompt = prompt;
        }
    }
}

/// Drop an unbacked character that the latest cast did not keep and that
/// still looks like a speech-verb fragment.
pub fn discard_stale_characters(
    store: &ProductionStore,
    keep: &[String],
) -> Result<usize, StoreError> {
    let assets = store.assets()?;
    let mut removed = 0_usize;
    for asset in assets {
        if asset.kind != "character"
            || keep.iter().any(|name| name == &asset.name)
        {
            continue;
        }
        if crate::draft::is_character_name(&asset.name) {
            continue;
        }
        if store.bible_backed(&asset.bible_id)? {
            continue;
        }
        store.delete_bible(&asset.bible_id)?;
        removed = removed.saturating_add(1);
    }
    Ok(removed)
}

pub fn save_cast(
    store: &ProductionStore,
    sheet: &CastSheet,
) -> Result<usize, StoreError> {
    let mut count = 0_usize;
    let assets = store.assets()?;
    for person in &sheet.people {
        let rel = bible_rel("character", &person.name);
        let previous = existing_body(store, &assets, "character", &person.name);
        let body = person_body(&previous, person);
        let id = store.upsert_bible("character", &person.name, &rel)?;
        let path = assets
            .iter()
            .find(|asset| asset.bible_id == id)
            .map(|asset| asset.file_rel.clone())
            .unwrap_or(rel);
        store.write_rel(&path, body.as_bytes())?;
        for variant in &person.variants {
            store.upsert_styling(&id, &variant.name, &variant.styling)?;
        }
        count = count.saturating_add(1);
    }
    for place in &sheet.places {
        let name = place_label(&place.location, &place.time);
        let rel = bible_rel("scene", &name);
        let body = format!(
            "# {name}\n\n空间：{}\n\n光影：{}\n",
            place.space, place.light
        );
        let id = store.upsert_bible("scene", &name, &rel)?;
        let path = assets
            .iter()
            .find(|asset| asset.bible_id == id)
            .map(|asset| asset.file_rel.clone())
            .unwrap_or(rel);
        store.write_rel(&path, body.as_bytes())?;
        count = count.saturating_add(1);
    }
    for prop in &sheet.props {
        let rel = bible_rel("prop", &prop.name);
        let body = format!(
            "# {}\n\n类型：{}\n\n外观：{}\n",
            prop.name, prop.kind, prop.look
        );
        let id = store.upsert_bible("prop", &prop.name, &rel)?;
        let path = assets
            .iter()
            .find(|asset| asset.bible_id == id)
            .map(|asset| asset.file_rel.clone())
            .unwrap_or(rel);
        store.write_rel(&path, body.as_bytes())?;
        count = count.saturating_add(1);
    }
    let keep: Vec<String> = sheet
        .people
        .iter()
        .map(|person| person.name.clone())
        .collect();
    discard_stale_characters(store, &keep)?;
    Ok(count)
}

pub fn save_cast_kind(
    store: &ProductionStore,
    sheet: &CastSheet,
    kind: &str,
) -> Result<usize, StoreError> {
    match kind {
        "characters" | "character" => {
            let mut only = sheet.clone();
            only.places.clear();
            only.props.clear();
            save_cast(store, &only)
        }
        "scenes" | "scene" => {
            let mut only = sheet.clone();
            only.people.clear();
            only.props.clear();
            save_places_and_props(store, &only)
        }
        "props" | "prop" => {
            let mut only = sheet.clone();
            only.people.clear();
            only.places.clear();
            save_places_and_props(store, &only)
        }
        _ => save_cast(store, sheet),
    }
}

fn save_places_and_props(
    store: &ProductionStore,
    sheet: &CastSheet,
) -> Result<usize, StoreError> {
    let mut count = 0_usize;
    let assets = store.assets()?;
    for place in &sheet.places {
        let name = place_label(&place.location, &place.time);
        let rel = bible_rel("scene", &name);
        let body = format!(
            "# {name}\n\n空间：{}\n\n光影：{}\n",
            place.space, place.light
        );
        let id = store.upsert_bible("scene", &name, &rel)?;
        let path = assets
            .iter()
            .find(|asset| asset.bible_id == id)
            .map(|asset| asset.file_rel.clone())
            .unwrap_or(rel);
        store.write_rel(&path, body.as_bytes())?;
        count = count.saturating_add(1);
    }
    for prop in &sheet.props {
        let rel = bible_rel("prop", &prop.name);
        let body = format!(
            "# {}\n\n类型：{}\n\n外观：{}\n",
            prop.name, prop.kind, prop.look
        );
        let id = store.upsert_bible("prop", &prop.name, &rel)?;
        let path = assets
            .iter()
            .find(|asset| asset.bible_id == id)
            .map(|asset| asset.file_rel.clone())
            .unwrap_or(rel);
        store.write_rel(&path, body.as_bytes())?;
        count = count.saturating_add(1);
    }
    Ok(count)
}

pub fn save_board(
    store: &ProductionStore,
    episode_id: &str,
    shots: &[BoardShot],
) -> Result<usize, StoreError> {
    store.clear_board(episode_id)?;
    let assets = store.assets()?;
    let mut previous_scene: Option<String> = None;
    for (index, shot) in shots.iter().enumerate() {
        let scene_id = shot.scene.as_ref().and_then(|name| {
            find_asset(&assets, "scene", name)
                .map(|asset| asset.bible_id.clone())
        });
        let join = if shot.scene.is_some() && shot.scene == previous_scene {
            "continue"
        } else {
            "independent"
        };
        let number = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        let id = store.insert_segment(&SegmentDraft {
            episode_id,
            number,
            title: &shot.title,
            shot_type: &shot.shot_type,
            angle: &shot.angle,
            movement: &shot.movement,
            description: &shot.description,
            atmosphere: &shot.atmosphere,
            video_prompt: &shot.video_prompt,
            duration_secs: shot.duration_secs,
            scene_bible_id: scene_id.as_deref(),
            join_mode: join,
        })?;
        for name in &shot.characters {
            if let Some(asset) = find_asset(&assets, "character", name) {
                store.bind_segment(&id, &asset.bible_id, "character")?;
            }
        }
        for name in &shot.props {
            if let Some(asset) = find_asset(&assets, "prop", name) {
                store.bind_segment(&id, &asset.bible_id, "prop")?;
            }
        }
        if let Some(scene) = scene_id {
            store.bind_segment(&id, &scene, "scene")?;
        }
        previous_scene.clone_from(&shot.scene);
    }
    Ok(shots.len())
}

#[must_use]
pub fn bible_rel(kind: &str, name: &str) -> String {
    match kind {
        "scene" | "place" => format!("设定集/地点/{name}.md"),
        "prop" => format!("设定集/道具/{name}.md"),
        _ => format!("设定集/角色/{name}.md"),
    }
}

#[must_use]
pub fn bible_field(markdown: &str, label: &str) -> String {
    section(markdown, label).unwrap_or_default()
}

#[must_use]
pub fn visual_notes(markdown: &str) -> String {
    let mut notes = Vec::new();
    for label in ["样貌", "妆造", "空间", "光影", "外观"] {
        if let Some(text) = section(markdown, label)
            && !text.is_empty()
        {
            notes.push(text);
        }
    }
    notes.join(" ")
}

#[must_use]
pub fn stored_picture(markdown: &str) -> Option<String> {
    section(markdown, "成图").filter(|text| !text.is_empty())
}

#[must_use]
pub fn write_picture(markdown: &str, prompt: &str) -> String {
    let prompt = prompt
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let block = format!("成图：{prompt}");
    if let Some(start) = markdown.find("成图：") {
        let tail = markdown.get(start..).unwrap_or("");
        let end = tail
            .find("\n\n")
            .map_or(markdown.len(), |offset| start.saturating_add(offset));
        let mut next = String::new();
        next.push_str(markdown.get(..start).unwrap_or(""));
        next.push_str(&block);
        next.push_str(markdown.get(end..).unwrap_or(""));
        next
    } else {
        let trimmed = markdown.trim_end();
        if trimmed.is_empty() {
            format!("{block}\n")
        } else {
            format!("{trimmed}\n\n{block}\n")
        }
    }
}

#[must_use]
pub fn image_prompt(
    kind: &str,
    name: &str,
    markdown: &str,
    style: &str,
) -> String {
    if let Some(picture) = stored_picture(markdown) {
        styled(style, &picture)
    } else {
        crate::draft::reference_prompt(
            kind,
            name,
            &visual_notes(markdown),
            style,
        )
    }
}

fn styled(style: &str, body: &str) -> String {
    let prefix = style.trim();
    if prefix.is_empty() {
        body.to_string()
    } else {
        format!("{prefix}. {body}")
    }
}

#[must_use]
pub fn place_label(location: &str, time: &str) -> String {
    let time = time.trim();
    if time.is_empty() {
        location.to_string()
    } else {
        format!("{location} · {time}")
    }
}

#[must_use]
pub fn screen_rel(script_rel: &str) -> String {
    let stem = std::path::Path::new(script_rel)
        .file_stem()
        .and_then(|text| text.to_str())
        .unwrap_or("episode");
    let stem = stem.trim_end_matches("-screen");
    format!("剧本/{stem}-screen.md")
}

#[must_use]
pub fn screenplay_text(reply: &str) -> Option<String> {
    let stripped = reply
        .trim()
        .trim_start_matches("```markdown")
        .trim_start_matches("```md")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if stripped.chars().count() < 40 {
        None
    } else {
        Some(stripped.to_string())
    }
}

fn person_body(previous: &str, person: &PersonCard) -> String {
    let styling = if person.styling.trim().is_empty() {
        section(previous, "妆造").unwrap_or_default()
    } else {
        person.styling.clone()
    };
    let role = if person.role.trim().is_empty() {
        section(previous, "定位").unwrap_or_default()
    } else {
        person.role.clone()
    };
    let appearance = if person.appearance.trim().is_empty() {
        section(previous, "样貌").unwrap_or_default()
    } else {
        person.appearance.clone()
    };
    let mut body = format!(
        "# {}\n\n定位：{role}\n\n样貌：{appearance}\n\n妆造：{styling}\n",
        person.name
    );
    let extra = variant_text(previous, person);
    if !extra.is_empty() {
        body.push('\n');
        body.push_str("其他造型：");
        body.push_str(&extra);
        body.push('\n');
    }
    body
}

fn variant_text(previous: &str, person: &PersonCard) -> String {
    if person.variants.is_empty() {
        return section(previous, "其他造型").unwrap_or_default();
    }
    person
        .variants
        .iter()
        .map(|variant| format!("{}：{}", variant.name, variant.styling))
        .collect::<Vec<_>>()
        .join("\n")
}

fn existing_body(
    store: &ProductionStore,
    assets: &[crate::store::AssetRow],
    kind: &str,
    name: &str,
) -> String {
    let Some(asset) = assets
        .iter()
        .find(|asset| asset.kind == kind && asset.name == name)
    else {
        return String::new();
    };
    store
        .read_rel(&asset.file_rel)
        .map_or(String::new(), |bytes| {
            String::from_utf8_lossy(&bytes).into_owned()
        })
}

fn find_asset<'a>(
    assets: &'a [crate::store::AssetRow],
    kind: &str,
    name: &str,
) -> Option<&'a crate::store::AssetRow> {
    let wanted = normalize_name(name);
    assets.iter().find(|asset| {
        (asset.kind == kind && normalize_name(&asset.name) == wanted)
            || (kind == "scene"
                && asset.kind == "scene"
                && (normalize_name(&asset.name) == wanted
                    || asset.name.split_once('·').is_some_and(
                        |(location, _)| normalize_name(location) == wanted,
                    )))
    })
}

fn merge_person(people: &mut Vec<PersonCard>, card: PersonCard) {
    if let Some(existing) =
        people.iter_mut().find(|person| person.name == card.name)
    {
        if existing.role.is_empty() {
            existing.role = card.role;
        }
        if existing.appearance.is_empty() {
            existing.appearance = card.appearance;
        }
        if existing.styling.is_empty() {
            existing.styling = card.styling;
        }
        for variant in card.variants {
            if !existing
                .variants
                .iter()
                .any(|item| item.name == variant.name)
            {
                existing.variants.push(variant);
            }
        }
        return;
    }
    people.push(card);
}

fn parse_variants(item: &Value) -> Vec<LookVariant> {
    let mut variants = Vec::new();
    for entry in array(item, "stylings") {
        if variants.len() >= 4 {
            break;
        }
        let Some(name) = clean_name(field(entry, &["name"])) else {
            continue;
        };
        let styling = field(entry, &["styling", "costume", "description"]);
        if styling.is_empty()
            || variants
                .iter()
                .any(|variant: &LookVariant| variant.name == name)
        {
            continue;
        }
        variants.push(LookVariant { name, styling });
    }
    variants
}

fn array<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(Vec::new(), |items| items.iter().collect())
}

fn field(value: &Value, keys: &[&str]) -> String {
    if let Some(text) = value.as_str() {
        return text.trim().to_string();
    }
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

#[must_use]
pub fn name_list(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for item in items {
        let Some(name) = clean_name(field(item, &["name"])) else {
            continue;
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn clean_name(raw: String) -> Option<String> {
    let name = normalize_name(&raw);
    if name.chars().count() < 1 || name.chars().count() > 24 {
        return None;
    }
    if name.contains(['/', '\\', ':']) {
        return None;
    }
    Some(name)
}

fn normalize_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let head = trimmed.split(['（', '(']).next().unwrap_or(trimmed).trim();
    head.split_whitespace().collect::<Vec<_>>().join("")
}

fn duration_secs(value: Option<&Value>) -> u32 {
    let raw = value.and_then(Value::as_u64).unwrap_or(12);
    u32::try_from(raw).unwrap_or(12).clamp(8, 15)
}

fn or_default(value: String, fallback: &str) -> String {
    if value.is_empty() {
        fallback.to_string()
    } else {
        value
    }
}

fn section(markdown: &str, label: &str) -> Option<String> {
    let marker = format!("{label}：");
    let start = markdown.find(&marker)?;
    let rest = markdown.get(start + marker.len()..)?;
    let end = rest.find("\n\n").unwrap_or(rest.len());
    Some(rest.get(..end)?.trim().to_string())
}
