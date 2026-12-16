//! Speaker names from `设定集/角色`, in file order.

use std::path::{Path, PathBuf};

use flowy_creation::parse_character;

#[must_use]
pub fn speakers_from_folder(folder: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for path in markdown_files(&folder.join("设定集").join("角色")) {
        let Ok(text) = flowy_core::fs::read_to_string(&path) else {
            continue;
        };
        let card = parse_character(&text);
        if card.front_error.is_none() && !card.name.trim().is_empty() {
            names.push(card.name);
        }
    }
    names
}

fn markdown_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut listed: Vec<_> = entries.flatten().collect();
    listed.sort_by_key(flowy_core::fs::DirEntry::file_name);
    listed
        .into_iter()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry.path().extension().is_some_and(|extension| {
                    extension
                        .to_str()
                        .is_some_and(|text| text.eq_ignore_ascii_case("md"))
                })
        })
        .map(|entry| entry.path())
        .collect()
}
