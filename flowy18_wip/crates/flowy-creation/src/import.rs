//! Turn a plain manuscript into a novel folder.
//!
//! Chapter breaks follow a heading line (`第N章`, `序章`, `Chapter N`, and the
//! same line under a Markdown heading). A document with no chapter heading
//! becomes one chapter, so a delivered file can still become a work. This
//! module does not read conversation artifacts or register the folder.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::id::IdPrefix;
use crate::normalize::normalize_on_save;
use crate::opus_path::is_forbidden_opus_sidecar;

const MAX_IMPORTED_CHAPTERS: usize = 2_000;
const NUMERALS: &str = "零〇一二两三四五六七八九十百千万";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedChapter {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenNovel {
    pub folder: PathBuf,
    pub title: String,
    pub chapter_count: usize,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ImportFault {
    #[error("parent must be an absolute directory outside .flowy")]
    Parent,
    #[error("the manuscript has no text")]
    Empty,
    #[error("the manuscript has too many chapters")]
    TooMany,
    #[error("could not write the opus folder")]
    Write,
}

#[must_use]
pub fn split_manuscript(
    text: &str,
    fallback_title: &str,
) -> Vec<ImportedChapter> {
    let normalized = normalize_newlines(text);
    let fallback = collapse_ws(fallback_title);
    let fallback = if fallback.is_empty() {
        "正文".to_owned()
    } else {
        clip_chars(&fallback, 80)
    };
    let mut splitter = Splitter {
        fallback: &fallback,
        chapters: Vec::new(),
        title: None,
        body: String::new(),
        saw_heading: false,
    };
    for line in normalized.split('\n') {
        match classify_line(line) {
            LineKind::Volume => {}
            LineKind::Chapter(heading) => splitter.start_heading(&heading),
            LineKind::Prose => splitter.push_prose(line),
        }
    }
    if splitter.saw_heading {
        splitter.finish_chapter();
        return splitter.chapters;
    }
    let body = normalized.trim();
    if body.is_empty() {
        return Vec::new();
    }
    vec![ImportedChapter {
        title: fallback,
        body: body.to_owned(),
    }]
}

pub fn write_imported_novel(
    parent: &Path,
    title: &str,
    text: &str,
) -> Result<WrittenNovel, ImportFault> {
    check_parent(parent)?;
    let work_title = clip_chars(&collapse_ws(title), 120);
    let work_title = if work_title.is_empty() {
        String::from("未命名作品")
    } else {
        work_title
    };
    let chapters = split_manuscript(text, &work_title);
    if chapters.is_empty() {
        return Err(ImportFault::Empty);
    }
    if chapters.len() > MAX_IMPORTED_CHAPTERS {
        return Err(ImportFault::TooMany);
    }
    let claimed = claim_folder(parent, &work_title)?;
    if let Err(error) = write_tree(&claimed.folder, &claimed.title, &chapters) {
        let _ = flowy_core::fs::remove_dir_all(&claimed.folder);
        return Err(error);
    }
    Ok(WrittenNovel {
        folder: claimed.folder,
        title: claimed.title,
        chapter_count: chapters.len(),
    })
}

struct Claimed {
    folder: PathBuf,
    title: String,
}

struct Splitter<'a> {
    fallback: &'a str,
    chapters: Vec<ImportedChapter>,
    title: Option<String>,
    body: String,
    saw_heading: bool,
}

enum LineKind {
    Volume,
    Chapter(String),
    Prose,
}

impl Splitter<'_> {
    fn start_heading(&mut self, heading: &str) {
        if !self.saw_heading && self.title_only_preface() {
            self.body.clear();
            self.title = None;
        } else {
            self.finish_chapter();
        }
        self.saw_heading = true;
        let title = clip_chars(&collapse_ws(heading), 80);
        self.title = Some(if title.is_empty() {
            self.fallback.to_owned()
        } else {
            title
        });
    }

    fn push_prose(&mut self, line: &str) {
        if self.title.is_none()
            && line.trim().is_empty()
            && self.body.is_empty()
        {
            return;
        }
        if self.title.is_none() {
            self.title = Some(self.fallback.to_owned());
        }
        self.body.push_str(line);
        self.body.push('\n');
    }

    fn finish_chapter(&mut self) {
        let Some(title) = self.title.take() else {
            self.body.clear();
            return;
        };
        let body = self.body.trim_end().to_owned();
        self.body.clear();
        if body.trim().is_empty() {
            return;
        }
        self.chapters.push(ImportedChapter { title, body });
    }

    fn title_only_preface(&self) -> bool {
        let mut lines = self
            .body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        let Some(only) = lines.next() else {
            return true;
        };
        if lines.next().is_some() {
            return false;
        }
        strip_markup(only) == self.fallback || only == self.fallback
    }
}

fn classify_line(line: &str) -> LineKind {
    let trimmed = line.trim();
    if trimmed.is_empty() || is_list_item(trimmed) {
        return LineKind::Prose;
    }
    let heading = strip_markup(trimmed);
    if heading.chars().count() > 100 {
        return LineKind::Prose;
    }
    if is_volume(&heading) {
        return LineKind::Volume;
    }
    if is_chapter(&heading) {
        return LineKind::Chapter(heading);
    }
    LineKind::Prose
}

fn is_list_item(line: &str) -> bool {
    line.starts_with("- ") || line.starts_with("* ") || line.starts_with("+ ")
}

fn strip_markup(line: &str) -> String {
    let mut text = line.trim();
    if let Some(rest) = text.strip_prefix('#') {
        text = rest.trim_start_matches('#').trim();
    }
    if let Some(inner) = text
        .strip_prefix("**")
        .and_then(|value| value.strip_suffix("**"))
    {
        text = inner.trim();
    } else if let Some(inner) = text
        .strip_prefix("__")
        .and_then(|value| value.strip_suffix("__"))
    {
        text = inner.trim();
    }
    text.to_owned()
}

fn is_volume(line: &str) -> bool {
    if line.chars().count() > 80 {
        return false;
    }
    is_numbered(line, &['卷', '部', '集', '篇']) || is_volume_roll(line)
}

fn is_volume_roll(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix('卷') else {
        return false;
    };
    let Some(after) = after_numerals(rest.trim_start()) else {
        return false;
    };
    opens_subtitle(after)
}

fn is_chapter(line: &str) -> bool {
    is_numbered(line, &['章', '节', '回'])
        || is_keyword(line)
        || is_english_chapter(line)
}

fn is_keyword(line: &str) -> bool {
    for word in ["番外", "序章", "楔子", "终章", "尾声"] {
        if let Some(rest) = line.strip_prefix(word) {
            return opens_subtitle(rest);
        }
    }
    false
}

fn is_english_chapter(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("chapter") {
        if !rest.starts_with(|ch: char| ch.is_whitespace()) {
            return false;
        }
        let rest = rest.trim_start();
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return false;
        }
        return rest.get(digits..).is_some_and(opens_subtitle);
    }
    for word in ["prologue", "epilogue"] {
        if let Some(rest) = lower.strip_prefix(word) {
            return opens_subtitle(rest);
        }
    }
    false
}

fn is_numbered(line: &str, marks: &[char]) -> bool {
    let line = line.trim_start();
    let line = line.strip_prefix("正文").map_or(line, str::trim_start);
    let Some(rest) = line.strip_prefix('第') else {
        return false;
    };
    let Some(after) = after_numerals(rest.trim_start()) else {
        return false;
    };
    let after = after.trim_start();
    let Some(mark) = after.chars().next() else {
        return false;
    };
    if !marks.contains(&mark) {
        return false;
    }
    opens_subtitle(after.split_at(mark.len_utf8()).1)
}

fn after_numerals(text: &str) -> Option<&str> {
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii_digit() || NUMERALS.contains(ch) {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    (end > 0).then_some(&text[end..])
}

fn opens_subtitle(rest: &str) -> bool {
    match rest.chars().next() {
        None => true,
        Some(ch) if ch.is_whitespace() => true,
        Some(ch) => {
            matches!(ch, ':' | '：' | '、' | '-' | '—' | '–' | '.' | '。')
        }
    }
}

fn check_parent(parent: &Path) -> Result<(), ImportFault> {
    if !parent.is_absolute() || is_forbidden_opus_sidecar(parent) {
        return Err(ImportFault::Parent);
    }
    match flowy_core::fs::metadata(parent) {
        Ok(meta) if meta.is_dir() => Ok(()),
        _ => Err(ImportFault::Parent),
    }
}

fn claim_folder(parent: &Path, title: &str) -> Result<Claimed, ImportFault> {
    let base = safe_name(title, "未命名作品", 54);
    for n in 1..=99 {
        let name = if n == 1 {
            base.clone()
        } else {
            format!("{base} ({n})")
        };
        let folder = parent.join(&name);
        if is_forbidden_opus_sidecar(&folder) || !folder.starts_with(parent) {
            return Err(ImportFault::Parent);
        }
        match flowy_core::fs::create_dir(&folder) {
            Ok(()) => {
                let titled = if n == 1 {
                    title.to_owned()
                } else {
                    format!("{title} ({n})")
                };
                return Ok(Claimed {
                    folder,
                    title: titled,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            }
            Err(_) => return Err(ImportFault::Write),
        }
    }
    Err(ImportFault::Write)
}

fn write_tree(
    folder: &Path,
    title: &str,
    chapters: &[ImportedChapter],
) -> Result<(), ImportFault> {
    flowy_core::fs::create_dir_all(folder.join("设定集").join("角色"))
        .map_err(|_| ImportFault::Write)?;
    flowy_core::fs::create_dir_all(folder.join("笔记"))
        .map_err(|_| ImportFault::Write)?;
    let opus = format!(
        "---\nschema_version: 1\ntitle: {}\n---\n",
        yaml_scalar(title)
    );
    let outcome = normalize_on_save(&opus, IdPrefix::Opus)
        .map_err(|_| ImportFault::Write)?;
    write_durable(&folder.join("opus.md"), &outcome.text)?;
    write_durable(
        &folder.join("设定集").join("风格.md"),
        "---\nschema_version: 1\n---\n\n画幅: 16:9\n",
    )?;
    write_durable(&folder.join("笔记").join("连续性.md"), "# 连续性\n")?;
    write_durable(
        &folder.join("笔记").join("进度.md"),
        "# 进度\n\n从一份文稿收成作品。续写时改 `小说/` 里的章节，不要另交一份文档。\n",
    )?;
    write_chapters(folder, chapters)
}

fn write_chapters(
    folder: &Path,
    chapters: &[ImportedChapter],
) -> Result<(), ImportFault> {
    let novel = folder.join("小说");
    flowy_core::fs::create_dir_all(&novel).map_err(|_| ImportFault::Write)?;
    let width = chapters.len().to_string().len().max(2);
    let mut used = HashSet::new();
    for (offset, chapter) in chapters.iter().enumerate() {
        let name =
            chapter_file_name(offset + 1, width, &chapter.title, &mut used);
        let path = novel.join(&name);
        if !path.starts_with(&novel) {
            return Err(ImportFault::Write);
        }
        let source = format!(
            "---\nschema_version: 1\ntitle: {}\n---\n\n{}\n",
            yaml_scalar(&chapter.title),
            chapter.body.trim_end()
        );
        let outcome = normalize_on_save(&source, IdPrefix::Chapter)
            .map_err(|_| ImportFault::Write)?;
        write_durable(&path, &outcome.text)?;
    }
    Ok(())
}

fn chapter_file_name(
    index: usize,
    width: usize,
    title: &str,
    used: &mut HashSet<String>,
) -> String {
    let stem = safe_name(title, "章节", 40);
    let mut name = format!("{index:0width$}-{stem}.md");
    let mut extra = 2_usize;
    while !used.insert(name.clone()) {
        name = format!("{index:0width$}-{stem}-{extra}.md");
        extra += 1;
        if extra > 50 {
            break;
        }
    }
    name
}

fn write_durable(path: &Path, text: &str) -> Result<(), ImportFault> {
    flowy_core::persistence::atomic_write_durable(path, text.as_bytes())
        .map_err(|_| ImportFault::Write)
}

fn safe_name(title: &str, fallback: &str, limit: usize) -> String {
    let mut name = String::new();
    for ch in title.chars().take(limit) {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || ch.is_control()
        {
            name.push('·');
        } else {
            name.push(ch);
        }
    }
    let name = name.trim().trim_matches('.').to_owned();
    if name.is_empty() || name == ".flowy" || windows_reserved(&name) {
        fallback.to_owned()
    } else {
        name
    }
}

fn windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn yaml_scalar(value: &str) -> String {
    let plain = !value.is_empty()
        && value.chars().all(|ch| {
            ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '·')
        });
    if plain {
        value.to_owned()
    } else {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn normalize_newlines(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}
