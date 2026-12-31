//! Vertical skills: 1.7.7 builtin directors plus local user/hub packs.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::domain::WorkflowKind;
use crate::error::{VimaxError, VimaxResult};
use crate::layout::session_root;

const REQUIREMENT_HEADER: &str = "[VERTICAL_SKILLS]";
/// Idea-driven films with an empty picker get the 1.7.7 default directors.
pub const DEFAULT_SHORT_DRAMA_SKILL_ID: &str = "builtin:short-drama";
pub const SCENE_DIRECTING_SKILL_ID: &str = "builtin:scene-directing";

const BUILTIN_SKILLS: &[(&str, &str)] = &[
    (
        "short-drama",
        include_str!("../skills/builtin/short-drama/SKILL.md"),
    ),
    (
        "scene-directing",
        include_str!("../skills/builtin/scene-directing/SKILL.md"),
    ),
    (
        "female-drama",
        include_str!("../skills/builtin/female-drama/SKILL.md"),
    ),
    (
        "revenge-rise",
        include_str!("../skills/builtin/revenge-rise/SKILL.md"),
    ),
    (
        "costume-romance",
        include_str!("../skills/builtin/costume-romance/SKILL.md"),
    ),
    (
        "urban-ceo",
        include_str!("../skills/builtin/urban-ceo/SKILL.md"),
    ),
    (
        "xianxia-romance",
        include_str!("../skills/builtin/xianxia-romance/SKILL.md"),
    ),
    (
        "horror-suspense",
        include_str!("../skills/builtin/horror-suspense/SKILL.md"),
    ),
    (
        "fight-fx",
        include_str!("../skills/builtin/fight-fx/SKILL.md"),
    ),
    (
        "character-bible",
        include_str!("../skills/builtin/character-bible/SKILL.md"),
    ),
    (
        "scene-bible",
        include_str!("../skills/builtin/scene-bible/SKILL.md"),
    ),
    (
        "script-to-board",
        include_str!("../skills/builtin/script-to-board/SKILL.md"),
    ),
    (
        "replica-ref",
        include_str!("../skills/builtin/replica-ref/SKILL.md"),
    ),
    (
        "multi-shot-cut",
        include_str!("../skills/builtin/multi-shot-cut/SKILL.md"),
    ),
    (
        "tail-to-head",
        include_str!("../skills/builtin/tail-to-head/SKILL.md"),
    ),
    (
        "luxury-tvc",
        include_str!("../skills/builtin/luxury-tvc/SKILL.md"),
    ),
    (
        "wes-anderson",
        include_str!("../skills/builtin/wes-anderson/SKILL.md"),
    ),
    (
        "product-demo",
        include_str!("../skills/builtin/product-demo/SKILL.md"),
    ),
    (
        "travel-master",
        include_str!("../skills/builtin/travel-master/SKILL.md"),
    ),
    (
        "music-visual",
        include_str!("../skills/builtin/music-visual/SKILL.md"),
    ),
    (
        "documentary-observational",
        include_str!("../skills/builtin/documentary-observational/SKILL.md"),
    ),
];

#[derive(Clone, Debug)]
pub struct SkillOverlay {
    pub user_requirement: String,
    pub style: String,
    pub applied_skill_ids: Vec<String>,
}

#[derive(Clone, Debug)]
struct ParsedSkill {
    id: String,
    name: String,
    display_name: String,
    description: String,
    requirement_overlay: String,
    style_overlay: String,
    playbook: String,
}

/// Catalog row for the home skill hub.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub source: String,
}

/// Idea-driven films with no explicitly chosen skill get the built-in
/// short-drama director plus in-frame scene craft.
#[must_use]
pub fn default_idea2video_skill_ids() -> Vec<String> {
    vec![
        DEFAULT_SHORT_DRAMA_SKILL_ID.to_string(),
        SCENE_DIRECTING_SKILL_ID.to_string(),
    ]
}

#[must_use]
pub fn plan_skill_ids(
    workflow: WorkflowKind,
    selected: &[String],
) -> Vec<String> {
    if selected.is_empty() && workflow == WorkflowKind::Idea2Video {
        default_idea2video_skill_ids()
    } else {
        selected.to_vec()
    }
}

#[must_use]
pub fn compose_for_plan(
    workflow: WorkflowKind,
    skill_ids: &[String],
    base_requirement: &str,
    base_style: &str,
) -> SkillOverlay {
    let skills = resolve_skills(skill_ids, None);
    compose_overlays(workflow, &skills, base_requirement, base_style)
}

/// Same as [`compose_for_plan`], also loading user/hub packs next to the session.
#[must_use]
pub fn compose_for_plan_at(
    working: &Path,
    workflow: WorkflowKind,
    skill_ids: &[String],
    base_requirement: &str,
    base_style: &str,
) -> SkillOverlay {
    let skills = resolve_skills(skill_ids, Some(working));
    compose_overlays(workflow, &skills, base_requirement, base_style)
}

#[must_use]
pub fn list_skills(video_root: &Path) -> Vec<String> {
    list_skill_catalog(video_root)
        .into_iter()
        .map(|skill| {
            if skill.display_name.trim().is_empty() {
                skill.name
            } else {
                skill.display_name
            }
        })
        .collect()
}

#[must_use]
pub fn list_skill_catalog(video_root: &Path) -> Vec<SkillSummary> {
    let mut rows = BUILTIN_SKILLS
        .iter()
        .map(|(name, raw)| {
            let parsed = parse_skill(name, raw);
            SkillSummary {
                id: parsed.id,
                name: parsed.name,
                display_name: parsed.display_name,
                description: parsed.description,
                source: "builtin".into(),
            }
        })
        .collect::<Vec<_>>();
    for folder in ["user", "hub"] {
        let dir = video_root.join("vimax").join("skills").join(folder);
        let Ok(entries) = flowy_core::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = skill_file(&entry.path());
            let Some(path) = path else {
                continue;
            };
            let Ok(raw) = flowy_core::fs::read_to_string(&path) else {
                continue;
            };
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .or_else(|| {
                    path.parent()
                        .and_then(|parent| parent.file_name())
                        .and_then(|stem| stem.to_str())
                })
                .unwrap_or("skill");
            let mut parsed = parse_skill(name, &raw);
            parsed.id = format!("{folder}:{name}");
            if rows.iter().any(|row| row.id == parsed.id) {
                continue;
            }
            rows.push(SkillSummary {
                id: parsed.id,
                name: parsed.name,
                display_name: parsed.display_name,
                description: parsed.description,
                source: folder.into(),
            });
        }
    }
    rows
}

/// Create a local user skill pack.
pub fn create_skill(
    video_root: &Path,
    name: &str,
    description: &str,
    playbook: &str,
) -> VimaxResult<SkillSummary> {
    let slug = slug_name(name);
    if slug.is_empty() {
        return Err(VimaxError::InvalidParams("skill name required".into()));
    }
    let dir = video_root.join("vimax").join("skills").join("user");
    flowy_core::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{slug}.md"));
    let body = format!(
        "---\nname: {slug}\ndisplay-name: {name}\ndescription: {description}\n---\n\n{playbook}\n"
    );
    flowy_core::fs::write(&path, body.as_bytes())?;
    Ok(SkillSummary {
        id: format!("user:{slug}"),
        name: slug,
        display_name: name.to_string(),
        description: description.to_string(),
        source: "user".into(),
    })
}

/// Pack a local skill as a `.vimaxskill` zip for cloud publish.
pub fn pack_skill(
    video_root: &Path,
    skill_id: &str,
    dest: &Path,
) -> VimaxResult<PathBuf> {
    let raw = skill_markdown(video_root, skill_id)?;
    if let Some(parent) = dest.parent() {
        flowy_core::fs::create_dir_all(parent)?;
    }
    let file = flowy_core::fs::create(dest)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("SKILL.md", options)
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    use std::io::Write as _;
    zip.write_all(raw.as_bytes())
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    if let Some(dir) = skill_dir(video_root, skill_id) {
        pack_dir_files(&mut zip, &dir, options)?;
    }
    zip.finish()
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    Ok(dest.to_path_buf())
}

fn skill_dir(video_root: &Path, skill_id: &str) -> Option<PathBuf> {
    let name = skill_id
        .trim()
        .trim_start_matches("user:")
        .trim_start_matches("hub:")
        .trim_start_matches("builtin:");
    for folder in ["user", "hub"] {
        let dir = video_root
            .join("vimax")
            .join("skills")
            .join(folder)
            .join(name);
        if flowy_core::fs::is_dir(&dir) {
            return Some(dir);
        }
    }
    None
}

fn pack_dir_files(
    zip: &mut zip::ZipWriter<std::fs::File>,
    dir: &Path,
    options: zip::write::SimpleFileOptions,
) -> VimaxResult<()> {
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut count = 1_usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !flowy_core::fs::is_file(&path) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str())
        else {
            continue;
        };
        if name.eq_ignore_ascii_case("SKILL.md") {
            continue;
        }
        count += 1;
        if count > 100 {
            return Err(VimaxError::InvalidParams(
                "skill has too many files to pack".into(),
            ));
        }
        let bytes = flowy_core::fs::read(&path)?;
        if bytes.len() > 5 * 1024 * 1024 {
            return Err(VimaxError::InvalidParams(
                "skill file too large to pack".into(),
            ));
        }
        zip.start_file(name, options)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        use std::io::Write as _;
        zip.write_all(&bytes)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
    }
    Ok(())
}

/// Read the playbook body for a local skill id.
pub fn skill_playbook(
    video_root: &Path,
    skill_id: &str,
) -> VimaxResult<String> {
    let raw = skill_markdown(video_root, skill_id)?;
    let name = skill_id
        .trim()
        .trim_start_matches("user:")
        .trim_start_matches("hub:")
        .trim_start_matches("builtin:");
    Ok(parse_skill(name, &raw).playbook)
}

fn skill_markdown(video_root: &Path, skill_id: &str) -> VimaxResult<String> {
    let name = skill_id
        .trim()
        .trim_start_matches("user:")
        .trim_start_matches("hub:")
        .trim_start_matches("builtin:");
    for folder in ["user", "hub"] {
        let dir = video_root.join("vimax").join("skills").join(folder);
        if let Some(path) = skill_file(&dir.join(format!("{name}.md")))
            .or_else(|| skill_file(&dir.join(name)))
        {
            return Ok(flowy_core::fs::read_to_string(&path)?);
        }
    }
    Err(VimaxError::InvalidParams("skill not found".into()))
}

/// Import a skill markdown, folder, or `.vimaxskill` pack into the user pack.
pub fn import_skill(
    video_root: &Path,
    source: &Path,
) -> VimaxResult<SkillSummary> {
    let raw = if flowy_core::fs::is_dir(source) {
        let skill = source.join("SKILL.md");
        flowy_core::fs::read_to_string(&skill)?
    } else if source.extension().and_then(|ext| ext.to_str()).is_some_and(
        |ext| {
            ext.eq_ignore_ascii_case("vimaxskill")
                || ext.eq_ignore_ascii_case("zip")
        },
    ) {
        read_skill_pack(source)?
    } else {
        flowy_core::fs::read_to_string(source)?
    };
    let name = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("imported");
    let parsed = parse_skill(name, &raw);
    create_skill(
        video_root,
        if parsed.display_name.trim().is_empty() {
            name
        } else {
            &parsed.display_name
        },
        &parsed.description,
        if parsed.playbook.trim().is_empty() {
            &raw
        } else {
            &parsed.playbook
        },
    )
}

/// Delete a local user skill.
pub fn delete_skill(video_root: &Path, skill_id: &str) -> VimaxResult<()> {
    let name = skill_id
        .trim()
        .trim_start_matches("user:")
        .trim_start_matches("hub:");
    let dir = video_root.join("vimax").join("skills").join("user");
    let file = dir.join(format!("{name}.md"));
    let folder = dir.join(name);
    if flowy_core::fs::is_file(&file) {
        flowy_core::fs::remove_file(&file)?;
    }
    if flowy_core::fs::is_dir(&folder) {
        flowy_core::fs::remove_dir_all(&folder)?;
    }
    Ok(())
}

/// Copy a user skill into the local hub folder (1.7.7 local publish).
pub fn publish_skill_local(
    video_root: &Path,
    skill_id: &str,
) -> VimaxResult<SkillSummary> {
    let name = skill_id.trim().trim_start_matches("user:");
    let user = video_root.join("vimax").join("skills").join("user");
    let hub = video_root.join("vimax").join("skills").join("hub");
    flowy_core::fs::create_dir_all(&hub)?;
    let source = skill_file(&user.join(format!("{name}.md")))
        .or_else(|| skill_file(&user.join(name)))
        .ok_or_else(|| VimaxError::InvalidParams("skill not found".into()))?;
    let dest = hub.join(format!("{name}.md"));
    flowy_core::fs::copy(&source, &dest)?;
    let raw = flowy_core::fs::read_to_string(&dest)?;
    let parsed = parse_skill(name, &raw);
    Ok(SkillSummary {
        id: format!("hub:{name}"),
        name: parsed.name,
        display_name: parsed.display_name,
        description: parsed.description,
        source: "hub".into(),
    })
}

fn resolve_skills(
    skill_ids: &[String],
    working: Option<&Path>,
) -> Vec<ParsedSkill> {
    let mut out = Vec::new();
    for raw_id in skill_ids {
        let needle = raw_id
            .trim()
            .trim_start_matches("builtin:")
            .trim_start_matches("user:")
            .trim_start_matches("hub:");
        if needle.is_empty() {
            continue;
        }
        if let Some((name, raw)) = BUILTIN_SKILLS.iter().find(|(name, raw)| {
            *name == needle || parse_skill(name, raw).display_name == needle
        }) {
            out.push(parse_skill(name, raw));
            continue;
        }
        if let Some(working) = working
            && let Some(parsed) = load_disk_skill(working, needle)
        {
            out.push(parsed);
        }
    }
    out
}

fn load_disk_skill(working: &Path, needle: &str) -> Option<ParsedSkill> {
    let vimax = vimax_root(working)?;
    for folder in ["user", "hub"] {
        let dir = vimax.join("skills").join(folder);
        for candidate in [
            dir.join(format!("{needle}.md")),
            dir.join(needle).join("SKILL.md"),
            dir.join(needle),
        ] {
            if let Some(path) = skill_file(&candidate)
                && let Ok(raw) = flowy_core::fs::read_to_string(&path)
            {
                let mut parsed = parse_skill(needle, &raw);
                parsed.id = format!("{folder}:{needle}");
                return Some(parsed);
            }
        }
    }
    None
}

fn vimax_root(working: &Path) -> Option<PathBuf> {
    let session = session_root(working);
    session
        .parent()
        .and_then(|working_dir| working_dir.parent())
        .map(Path::to_path_buf)
}

fn skill_file(path: &Path) -> Option<PathBuf> {
    if flowy_core::fs::is_file(path) {
        return Some(path.to_path_buf());
    }
    let nested = path.join("SKILL.md");
    if flowy_core::fs::is_file(&nested) {
        return Some(nested);
    }
    None
}

fn slug_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    cleaned.trim_matches('-').to_string()
}

fn compose_overlays(
    _workflow: WorkflowKind,
    skills: &[ParsedSkill],
    base_requirement: &str,
    base_style: &str,
) -> SkillOverlay {
    let mut applied = Vec::new();
    let mut req_blocks = Vec::new();
    let mut style_parts = Vec::new();
    let base_style = base_style.trim();
    if !base_style.is_empty() {
        style_parts.push(base_style.to_string());
    }
    for skill in skills {
        applied.push(skill.id.clone());
        let mut block = format!(
            "### {} ({})\n{}",
            skill.display_name,
            skill.id,
            skill.description.trim()
        );
        let req = skill.requirement_overlay.trim();
        if !req.is_empty() {
            block.push_str("\n\n");
            block.push_str(req);
        }
        let playbook = skill.playbook.trim();
        if !playbook.is_empty() {
            block.push_str("\n\n");
            block.push_str(playbook);
        }
        req_blocks.push(block);
        let style = skill.style_overlay.trim();
        if !style.is_empty() && !style_parts.iter().any(|item| item == style) {
            style_parts.push(style.to_string());
        }
    }
    let mut user_requirement = base_requirement.trim().to_string();
    if !req_blocks.is_empty() {
        let skills_section = format!(
            "{REQUIREMENT_HEADER}\nFollow these vertical director skills when planning story, shots, assets, and QA:\n\n{}",
            req_blocks.join("\n\n---\n\n")
        );
        if user_requirement.is_empty() {
            user_requirement = skills_section;
        } else if user_requirement.contains(REQUIREMENT_HEADER) {
            user_requirement = replace_or_append_skills_block(
                &user_requirement,
                &skills_section,
            );
        } else {
            user_requirement =
                format!("{user_requirement}\n\n{skills_section}");
        }
    }
    SkillOverlay {
        user_requirement,
        style: style_parts.join(" | "),
        applied_skill_ids: applied,
    }
}

fn replace_or_append_skills_block(existing: &str, new_section: &str) -> String {
    if let Some(idx) = existing.find(REQUIREMENT_HEADER) {
        let prefix = existing[..idx].trim_end();
        if prefix.is_empty() {
            new_section.to_string()
        } else {
            format!("{prefix}\n\n{new_section}")
        }
    } else {
        format!("{}\n\n{new_section}", existing.trim_end())
    }
}

fn parse_skill(name: &str, raw: &str) -> ParsedSkill {
    let (front, playbook) = split_frontmatter(raw);
    ParsedSkill {
        id: format!("builtin:{name}"),
        name: name.to_string(),
        display_name: yaml_scalar(front, "display-name")
            .unwrap_or_else(|| name.to_string()),
        description: yaml_folded(front, "description").unwrap_or_default(),
        requirement_overlay: yaml_block(front, "requirement-overlay")
            .unwrap_or_default(),
        style_overlay: yaml_block(front, "style-overlay")
            .or_else(|| yaml_scalar(front, "style-overlay"))
            .unwrap_or_default(),
        playbook: playbook.trim().to_string(),
    }
}

fn read_skill_pack(source: &Path) -> VimaxResult<String> {
    let file = flowy_core::fs::open(source)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        let name = entry.name().replace('\\', "/");
        if name.eq_ignore_ascii_case("SKILL.md")
            || name.ends_with("/SKILL.md")
            || Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            let mut raw = String::new();
            use std::io::Read as _;
            entry
                .read_to_string(&mut raw)
                .map_err(|error| VimaxError::msg(error.to_string()))?;
            return Ok(raw);
        }
    }
    Err(VimaxError::InvalidParams(
        "skill pack missing SKILL.md".into(),
    ))
}

fn split_frontmatter(raw: &str) -> (&str, &str) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed.strip_prefix("---") else {
        return ("", trimmed);
    };
    let rest = rest.trim_start_matches(['\r', '\n']);
    if let Some(end) = rest.find("\n---") {
        let front = &rest[..end];
        let playbook = rest[end + 4..].trim_start_matches(['\r', '\n', '-']);
        (front, playbook)
    } else {
        (rest, "")
    }
}

fn yaml_scalar(front: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    for line in front.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix(&prefix) {
            let value = value.trim().trim_matches('"');
            if value == ">" || value == "|" || value == ">-" || value == "|-" {
                return yaml_folded(front, key);
            }
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn yaml_folded(front: &str, key: &str) -> Option<String> {
    yaml_block(front, key)
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn yaml_block(front: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    let mut lines = front.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if !trimmed.starts_with(&prefix) {
            continue;
        }
        let after = trimmed[prefix.len()..].trim();
        if after != "|" && after != "|-" && after != ">" && after != ">-" {
            if after.is_empty() {
                continue;
            }
            return Some(after.trim_matches('"').to_string());
        }
        let mut block = Vec::new();
        for next in lines.by_ref() {
            if next.starts_with(' ')
                || next.starts_with('\t')
                || next.trim().is_empty()
            {
                block.push(next.trim());
            } else {
                break;
            }
        }
        let text = block.join("\n").trim().to_string();
        return if text.is_empty() { None } else { Some(text) };
    }
    None
}
