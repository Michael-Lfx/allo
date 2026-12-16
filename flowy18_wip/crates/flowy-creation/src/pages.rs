//! Chapter and scene files the creation page can open.
//!
//! Only `小说/`, `剧本/`, and `opus.md` are listed. Other folders, including
//! anything named `.flowy`, stay out of the page list.

use std::path::{Path, PathBuf};

use crate::novel::{parse_chapter, parse_opus};
use crate::screenplay::parse_episode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManuscriptPage {
    pub relative: String,
    pub title: String,
    pub path: PathBuf,
}

#[must_use]
pub fn manuscript_pages(folder: &Path) -> Vec<ManuscriptPage> {
    let mut pages = Vec::new();
    push_dir(&mut pages, folder, "小说");
    push_dir(&mut pages, folder, "剧本");
    push_file(&mut pages, folder, "opus.md");
    pages
}

fn push_dir(pages: &mut Vec<ManuscriptPage>, folder: &Path, name: &str) {
    let dir = folder.join(name);
    let Ok(entries) = flowy_core::fs::read_dir(&dir) else {
        return;
    };
    let mut listed: Vec<_> = entries.filter_map(Result::ok).collect();
    listed.sort_by_key(flowy_core::fs::DirEntry::file_name);
    for entry in listed {
        if !is_markdown(&entry) {
            continue;
        }
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|text| text.to_str())
        else {
            continue;
        };
        if file_name.contains("..") || file_name.contains(['/', '\\']) {
            continue;
        }
        let relative = format!("{name}/{file_name}");
        let title = page_title(&path, file_name);
        pages.push(ManuscriptPage {
            relative,
            title,
            path,
        });
    }
}

fn push_file(pages: &mut Vec<ManuscriptPage>, folder: &Path, name: &str) {
    let path = folder.join(name);
    if !flowy_core::fs::is_file(&path) {
        return;
    }
    pages.push(ManuscriptPage {
        relative: name.to_string(),
        title: page_title(&path, name),
        path,
    });
}

fn is_markdown(entry: &flowy_core::fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_file())
        && entry.path().extension().is_some_and(|extension| {
            extension
                .to_str()
                .is_some_and(|text| text.eq_ignore_ascii_case("md"))
        })
}

fn page_title(path: &Path, file_name: &str) -> String {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|text| text.to_str())
        .unwrap_or(file_name);
    let Ok(text) = flowy_core::fs::read_to_string(path) else {
        return stem.to_string();
    };
    let parsed = if file_name == "opus.md" {
        parse_opus(&text).title
    } else if path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        == Some("剧本")
    {
        parse_episode(&text)
            .episode
            .scenes
            .into_iter()
            .find_map(|scene| {
                let title = scene.title.trim().to_string();
                (!title.is_empty()).then_some(title)
            })
            .unwrap_or_default()
    } else {
        parse_chapter(&text).title
    };
    let trimmed = parsed.trim();
    if trimmed.is_empty() {
        stem.to_string()
    } else {
        trimmed.to_string()
    }
}
