//! Work brief injected at the end of dynamic context, never into L0.
//!
//! The same sources always produce the same bytes. Past the character budget,
//! lower-priority sections are dropped and the truncation mark is appended.

use std::path::{Path, PathBuf};

use crate::bible::{parse_character, parse_style};
use crate::novel::{parse_chapter, parse_opus};
use crate::opus_path::is_forbidden_opus_sidecar;

pub const BRIEF_CHAR_BUDGET: usize = 2000;
pub const BRIEF_TRUNCATION_MARK: &str = "…（已截断）";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BriefSources {
    pub title: String,
    pub logline: String,
    pub genre: String,
    pub tone: String,
    pub visual_style: String,
    pub aspect_ratio: String,
    pub characters: Vec<(String, String)>,
    pub chapters: Vec<(String, String)>,
    pub continuity: String,
    pub progress: String,
    pub missing: Vec<String>,
    pub damaged: Vec<String>,
}

#[must_use]
pub fn render_brief(sources: &BriefSources, budget: usize) -> String {
    let mut sections = Vec::new();
    push_section(&mut sections, identity_section(sources));
    push_section(&mut sections, list_section("缺失", &sources.missing));
    push_section(&mut sections, list_section("损坏", &sources.damaged));
    push_section(&mut sections, style_section(sources));
    push_section(&mut sections, pair_section("角色", &sources.characters));
    push_section(&mut sections, pair_section("章节", &sources.chapters));
    push_section(&mut sections, labeled_block("连续性", &sources.continuity));
    push_section(&mut sections, labeled_block("进度", &sources.progress));
    push_section(&mut sections, "最近编辑: 无记录".to_string());
    limit_brief(&sections.join("\n"), budget)
}

#[must_use]
pub fn limit_brief(full: &str, budget: usize) -> String {
    if full.chars().count() <= budget {
        return full.to_string();
    }
    let mark = BRIEF_TRUNCATION_MARK;
    let mark_len = mark.chars().count();
    if budget <= mark_len {
        return mark.chars().take(budget).collect();
    }
    let mut kept_end = 0usize;
    let room = budget.saturating_sub(mark_len);
    for (used, (index, ch)) in full.char_indices().enumerate() {
        if used == room {
            break;
        }
        kept_end = index + ch.len_utf8();
    }
    let mut cut = newline_boundary(&full[..kept_end]);
    while cut.chars().count() + mark_len > budget && !cut.is_empty() {
        cut.pop();
    }
    if !cut.is_empty()
        && !cut.ends_with('\n')
        && cut.chars().count() + 1 + mark_len <= budget
    {
        cut.push('\n');
    }
    cut.push_str(mark);
    if cut.chars().count() > budget {
        let room = budget.saturating_sub(mark_len);
        let mut shorter: String = full.chars().take(room).collect();
        shorter.push_str(mark);
        return shorter;
    }
    cut
}

pub fn load_brief_sources(folder: &Path) -> BriefSources {
    let mut sources = BriefSources::default();
    match read_text(&folder.join("opus.md")) {
        ReadText::Missing => sources.missing.push("opus.md".to_string()),
        ReadText::Damaged => sources.damaged.push("opus.md".to_string()),
        ReadText::Body(text) => {
            let card = parse_opus(&text);
            if card.front_error.is_some() {
                sources.damaged.push("opus.md".to_string());
            }
            sources.title = card.title;
            sources.logline = card.logline;
            sources.genre = card.genre;
            sources.tone = card.tone;
        }
    }
    match read_text(&folder.join("设定集").join("风格.md")) {
        ReadText::Missing => sources.missing.push("设定集/风格.md".to_string()),
        ReadText::Damaged => sources.damaged.push("设定集/风格.md".to_string()),
        ReadText::Body(text) => {
            let style = parse_style(&text);
            if style.front_error.is_some() {
                sources.damaged.push("设定集/风格.md".to_string());
            }
            sources.visual_style = style.visual_style.unwrap_or_default();
            sources.aspect_ratio = style.aspect_ratio.unwrap_or_default();
        }
    }
    for path in markdown_files(&folder.join("设定集").join("角色"), false)
    {
        match read_text(&path) {
            ReadText::Body(text) => {
                let character = parse_character(&text);
                if character.front_error.is_some() {
                    sources.damaged.push(display_relative(folder, &path));
                    continue;
                }
                let name = if character.name.is_empty() {
                    "未命名".to_string()
                } else {
                    character.name
                };
                sources.characters.push((name, character.current_state));
            }
            ReadText::Damaged => {
                sources.damaged.push(display_relative(folder, &path));
            }
            ReadText::Missing => {}
        }
    }
    for path in markdown_files(&folder.join("小说"), true) {
        match read_text(&path) {
            ReadText::Body(text) => {
                let chapter = parse_chapter(&text);
                if chapter.front_error.is_some() {
                    sources.damaged.push(display_relative(folder, &path));
                    continue;
                }
                let title = if chapter.title.is_empty() {
                    display_relative(folder, &path)
                } else {
                    chapter.title
                };
                sources.chapters.push((title, chapter.summary));
            }
            ReadText::Damaged => {
                sources.damaged.push(display_relative(folder, &path));
            }
            ReadText::Missing => {}
        }
    }
    match read_text(&folder.join("笔记").join("连续性.md")) {
        ReadText::Missing => sources.missing.push("笔记/连续性.md".to_string()),
        ReadText::Damaged => sources.damaged.push("笔记/连续性.md".to_string()),
        ReadText::Body(text) => {
            sources.continuity =
                text.lines().take(12).collect::<Vec<_>>().join("\n");
        }
    }
    match read_text(&folder.join("笔记").join("进度.md")) {
        ReadText::Missing => sources.missing.push("笔记/进度.md".to_string()),
        ReadText::Damaged => sources.damaged.push("笔记/进度.md".to_string()),
        ReadText::Body(text) => {
            sources.progress =
                text.lines().take(12).collect::<Vec<_>>().join("\n");
        }
    }
    sources.missing.sort();
    sources.damaged.sort();
    sources
}

fn identity_section(sources: &BriefSources) -> String {
    let mut lines = Vec::new();
    push_labeled(&mut lines, "作品", &sources.title);
    push_labeled(&mut lines, "一句话", &sources.logline);
    push_labeled(&mut lines, "类型", &sources.genre);
    push_labeled(&mut lines, "调性", &sources.tone);
    lines.join("\n")
}

fn style_section(sources: &BriefSources) -> String {
    let mut lines = Vec::new();
    push_labeled(&mut lines, "风格", &sources.visual_style);
    push_labeled(&mut lines, "画幅", &sources.aspect_ratio);
    lines.join("\n")
}

fn pair_section(label: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return String::new();
    }
    let mut lines = vec![format!("{label}:")];
    for (name, detail) in pairs {
        if detail.is_empty() {
            lines.push(format!("- {name}"));
        } else {
            lines.push(format!("- {name}: {detail}"));
        }
    }
    lines.join("\n")
}

fn list_section(label: &str, items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut lines = vec![format!("{label}:")];
    for item in items {
        lines.push(format!("- {item}"));
    }
    lines.join("\n")
}

fn labeled_block(label: &str, body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    format!("{label}:\n{body}")
}

fn push_labeled(lines: &mut Vec<String>, label: &str, value: &str) {
    if !value.is_empty() {
        lines.push(format!("{label}: {value}"));
    }
}

fn push_section(sections: &mut Vec<String>, section: String) {
    if !section.is_empty() {
        sections.push(section);
    }
}

fn newline_boundary(text: &str) -> String {
    if let Some(index) = text.rfind('\n')
        && index > 0
    {
        return text[..=index].trim_end_matches('\n').to_string();
    }
    text.trim_end().to_string()
}

enum ReadText {
    Missing,
    Damaged,
    Body(String),
}

fn read_text(path: &Path) -> ReadText {
    if is_forbidden_opus_sidecar(path) {
        return ReadText::Missing;
    }
    match flowy_core::fs::read_to_string(path) {
        Ok(text) => ReadText::Body(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ReadText::Missing
        }
        Err(_) => ReadText::Damaged,
    }
}

fn markdown_files(dir: &Path, nested: bool) -> Vec<PathBuf> {
    if is_forbidden_opus_sidecar(dir) {
        return Vec::new();
    }
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut listed: Vec<_> = entries.flatten().collect();
    listed.sort_by_key(flowy_core::fs::DirEntry::file_name);
    let mut files = Vec::new();
    for entry in listed {
        let path = entry.path();
        if is_forbidden_opus_sidecar(&path) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_file() && is_markdown(&path) {
            files.push(path);
        } else if nested && file_type.is_dir() {
            files.extend(markdown_files(&path, false));
        }
    }
    files
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
