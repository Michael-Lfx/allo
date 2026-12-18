//! Deterministic script reading.
//!
//! The project session still rewrites prose. This module only turns a saved
//! screenplay into segments and reference-image prompts the studio can store.

use flowy_creation::{BlockLine, IssueLevel, parse_chapter, parse_episode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSegment {
    pub title: String,
    pub description: String,
    pub duration_secs: u32,
    pub scene_name: Option<String>,
    pub character_names: Vec<String>,
    /// The next shot should keep the previous shot's faces, wardrobe, and light.
    pub continues: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionSlot {
    pub name: String,
    pub ordinal: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub prompt: &'static str,
}

const PRESETS: &[StylePreset] = &[
    StylePreset {
        id: "ink",
        label: "墨线",
        prompt: "clean ink-line illustration, consistent costume colors, soft studio light",
    },
    StylePreset {
        id: "daylight",
        label: "日光",
        prompt: "natural daylight, restrained color, the same faces and rooms across shots",
    },
    StylePreset {
        id: "night",
        label: "夜戏",
        prompt: "night interior, warm practical lights, consistent wardrobe and set dressing",
    },
];

#[must_use]
pub const fn style_presets() -> &'static [StylePreset] {
    PRESETS
}

#[must_use]
pub fn script_blocks_extract(source: &str) -> bool {
    parse_episode(source)
        .parse_issues
        .iter()
        .any(|issue| issue.level == IssueLevel::Error)
}

#[must_use]
pub fn draft_segments(source: &str) -> Vec<DraftSegment> {
    let doc = parse_episode(source);
    let mut drafted = Vec::new();
    for scene in &doc.episode.scenes {
        let mut lines = Vec::new();
        let mut names = Vec::new();
        for block in &scene.blocks {
            for line in &block.lines {
                match line {
                    BlockLine::Action(text) => {
                        lines.push(text.trim().to_string());
                    }
                    BlockLine::Cue(cue) => {
                        if !names.iter().any(|name| name == &cue.speaker) {
                            names.push(cue.speaker.clone());
                        }
                        if let Some(utterance) = cue.utterance.as_deref() {
                            lines.push(format!(
                                "{}说：「{utterance}」",
                                cue.speaker
                            ));
                        }
                    }
                    BlockLine::Directive(_) => {}
                }
            }
        }
        let description = lines.join("\n");
        let title = if scene.title.trim().is_empty() {
            format!("段落 {}", drafted.len() + 1)
        } else {
            scene.title.trim().to_string()
        };
        let scene_name = scene
            .header_value("地点")
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let continues =
            drafted.last().is_some_and(|previous: &DraftSegment| {
                previous.scene_name == scene_name
            });
        drafted.push(DraftSegment {
            title,
            description: description.clone(),
            duration_secs: duration_for(&description),
            scene_name,
            character_names: names,
            continues,
        });
    }
    if drafted.is_empty() {
        drafted.extend(prose_segments(&parse_chapter(source).body));
    }
    drafted
}

const SHOT_CHARS: usize = 180;
const MAX_SHOTS: usize = 8;

fn prose_segments(body: &str) -> Vec<DraftSegment> {
    let mut drafted = Vec::new();
    let mut scene_name: Option<String> = None;
    let mut current = String::new();
    let mut current_scene: Option<String> = None;
    for paragraph in body.split("\n\n") {
        let Some(prose) = take_prose(paragraph, &mut scene_name) else {
            continue;
        };
        let scene_changed = current_scene != scene_name;
        let combined = current
            .chars()
            .count()
            .saturating_add(prose.chars().count());
        let last_slot = drafted.len().saturating_add(1) >= MAX_SHOTS;
        if !current.is_empty()
            && (scene_changed || combined > SHOT_CHARS)
            && !last_slot
        {
            push_shot(
                &mut drafted,
                std::mem::take(&mut current),
                current_scene.clone(),
            );
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(&prose);
        current_scene.clone_from(&scene_name);
    }
    if !current.is_empty() {
        push_shot(&mut drafted, current, current_scene);
    }
    drafted
}

fn push_shot(
    drafted: &mut Vec<DraftSegment>,
    description: String,
    scene_name: Option<String>,
) {
    let continues = drafted
        .last()
        .is_some_and(|shot| shot.scene_name == scene_name);
    let index = drafted.len();
    drafted.push(DraftSegment {
        title: format!("段落 {}", index + 1),
        duration_secs: duration_for(&description),
        scene_name,
        character_names: prose_names(&description),
        continues,
        description,
    });
}

fn take_prose(
    paragraph: &str,
    scene_name: &mut Option<String>,
) -> Option<String> {
    let paragraph = paragraph.trim();
    if paragraph.is_empty() {
        return None;
    }
    let mut lines = paragraph.lines();
    let first = lines.next()?.trim();
    if let Some(value) = first.strip_prefix("地点：") {
        let value = value.trim();
        if !value.is_empty() {
            *scene_name = Some(value.to_string());
        }
        let rest = lines.collect::<Vec<_>>().join("\n");
        let rest = rest.trim().trim_matches('*').trim();
        if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }
    } else {
        let prose = paragraph.trim_matches('*').trim();
        (!prose.is_empty()).then(|| prose.to_string())
    }
}

fn prose_names(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut names = Vec::new();
    for (index, ch) in chars.iter().enumerate() {
        if !matches!(ch, '说' | '道' | '问' | '喊' | '叫') {
            continue;
        }
        let mut begin = index;
        while begin > 0 && is_name_char(chars[begin - 1]) && index - begin < 4 {
            begin -= 1;
        }
        if index - begin < 2 {
            continue;
        }
        let name: String = chars[begin..index].iter().collect();
        if is_pronoun(&name) || names.iter().any(|existing| existing == &name) {
            continue;
        }
        names.push(name);
    }
    names
}

fn is_han(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

fn is_name_char(ch: char) -> bool {
    is_han(ch) && !matches!(ch, '说' | '道' | '问' | '喊' | '叫')
}

fn is_pronoun(name: &str) -> bool {
    matches!(name, "他们" | "她们" | "我们" | "你们" | "自己" | "大家")
}

#[must_use]
pub fn cue_lines(description: &str) -> Vec<String> {
    description
        .lines()
        .filter_map(|line| {
            let start = line.find('「')?;
            let end = line[start + '「'.len_utf8()..].find('」')?;
            let spoken = line
                [start + '「'.len_utf8()..start + '「'.len_utf8() + end]
                .trim();
            if spoken.is_empty() {
                None
            } else {
                Some(spoken.to_string())
            }
        })
        .collect()
}

#[must_use]
pub fn bind_mentions(prompt: &str, slots: &[MentionSlot]) -> String {
    let mut rendered = prompt.to_string();
    for slot in slots {
        let needle = format!("@{}", slot.name);
        let replacement = format!("@image{} {}", slot.ordinal, slot.name);
        rendered = rendered.replace(&needle, &replacement);
    }
    rendered
}

#[must_use]
pub fn reference_prompt(
    kind: &str,
    name: &str,
    appearance: &str,
    style: &str,
) -> String {
    let look = appearance.trim();
    let prefix = style.trim();
    let body = match kind {
        "scene" => format!(
            "empty set of {name}, no people, foreground middle-ground and background, {look}"
        ),
        "prop" => format!(
            "single prop {name} on a plain background, no people, {look}"
        ),
        _ => format!(
            "character sheet of {name}: front-face close-up plus front, side, and back full-body views, same face and outfit, {look}"
        ),
    };
    if prefix.is_empty() {
        body
    } else {
        format!("{prefix}. {body}")
    }
}

fn duration_for(text: &str) -> u32 {
    let units = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    (units / 5).clamp(8, 15)
}
