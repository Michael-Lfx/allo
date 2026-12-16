use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_creation::{
    ImportFault, is_stable_id, manuscript_pages, parse_chapter,
    split_manuscript, write_imported_novel,
};

fn temp_root(name: &str) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "flowy-creation-import-{}-{seq}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::metadata(&path).is_ok() {
        flowy_core::fs::remove_dir_all(&path)?;
    }
    flowy_core::fs::create_dir_all(&path)?;
    Ok(path)
}

#[test]
fn headings_split_and_a_plain_document_stays_one_chapter() {
    let chapters = split_manuscript(
        "雾港\n\n第一卷\n# 第一章 夜航\n船出港。\n\n第二章\n\n**第二章**\n他回头。\n\nChapter 3\nEnd.\n",
        "雾港",
    );
    assert_eq!(chapters.len(), 3);
    assert_eq!(
        chapters.first().map(|chapter| chapter.title.as_str()),
        Some("第一章 夜航")
    );
    assert_eq!(
        chapters.first().map(|chapter| chapter.body.as_str()),
        Some("船出港。")
    );
    assert_eq!(
        chapters.get(1).map(|chapter| chapter.title.as_str()),
        Some("第二章")
    );
    assert_eq!(
        chapters.get(1).map(|chapter| chapter.body.as_str()),
        Some("他回头。")
    );
    assert_eq!(
        chapters.get(2).map(|chapter| chapter.title.as_str()),
        Some("Chapter 3")
    );
    assert_eq!(
        chapters.get(2).map(|chapter| chapter.body.as_str()),
        Some("End.")
    );

    let plain = split_manuscript("第一章写完了。\n他离开了。", "雾港");
    assert_eq!(plain.len(), 1);
    assert_eq!(
        plain.first().map(|chapter| chapter.title.as_str()),
        Some("雾港")
    );
    assert_eq!(
        plain.first().map(|chapter| chapter.body.as_str()),
        Some("第一章写完了。\n他离开了。")
    );
    assert_eq!(split_manuscript(" \n\n", "雾港").len(), 0);
}

#[test]
fn write_numbers_chapters_and_suffixes_the_next_folder()
-> Result<(), Box<dyn std::error::Error>> {
    let parent = temp_root("write")?;
    let first = write_imported_novel(
        &parent,
        "雾港",
        "第一章\n船出港。\n\n第二章\n他回头。\n",
    )?;
    assert_eq!(first.chapter_count, 2);
    assert_eq!(first.title, "雾港");
    let pages = manuscript_pages(&first.folder);
    assert_eq!(pages.len(), 3);
    let chapter = flowy_core::fs::read_to_string(&pages[0].path)?;
    let parsed = parse_chapter(&chapter);
    assert_eq!(parsed.title, "第一章");
    assert_eq!(parsed.body.trim(), "船出港。");
    assert!(parsed.id.as_deref().is_some_and(is_stable_id));
    assert!(
        flowy_core::fs::metadata(first.folder.join("笔记").join("进度.md"))
            .is_ok()
    );
    let second = write_imported_novel(&parent, "雾港", "没有章节，只有一段。")?;
    assert_eq!(second.title, "雾港 (2)");
    assert_eq!(second.chapter_count, 1);
    assert_ne!(first.folder, second.folder);
    flowy_core::fs::remove_dir_all(parent)?;
    Ok(())
}

#[test]
fn a_relative_parent_and_too_many_chapters_are_refused()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        write_imported_novel(std::path::Path::new("relative"), "雾港", "正文"),
        Err(ImportFault::Parent)
    );
    let parent = temp_root("many")?;
    let mut text = String::new();
    for n in 1..=2_001 {
        writeln!(text, "第{n}章\n字")?;
    }
    assert_eq!(
        write_imported_novel(&parent, "雾港", &text),
        Err(ImportFault::TooMany)
    );
    let mut count = 0_usize;
    for entry in flowy_core::fs::read_dir(&parent)? {
        let _ = entry?;
        count += 1;
    }
    assert_eq!(count, 0);
    flowy_core::fs::remove_dir_all(parent)?;
    Ok(())
}
