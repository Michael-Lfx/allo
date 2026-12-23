use std::path::Path;

use flowy_creation::{
    BRIEF_CHAR_BUDGET, BRIEF_TRUNCATION_MARK, BriefSources, CatalogGuard,
    OpusAvailability, TextSave, content_hash, project_opus_library,
    render_brief, save_text,
};

fn temp_dir(name: &str) -> std::io::Result<std::path::PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "flowy-creation-library-{}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::exists(&path).unwrap_or(false) {
        std::fs::remove_dir_all(&path)?;
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

#[test]
fn a_missing_folder_stays_in_the_shelf() {
    let root = temp_dir("missing").unwrap();
    let catalog = root.join("catalog.json");
    let folder = root.join("gone");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("opus.md"),
        "---\nschema_version: 1\nid: opus-3k7m9q2x\ntitle: 雨夜\n---\n",
    )
    .unwrap();
    let mut guard = CatalogGuard::open(&catalog).unwrap();
    guard.catalog_mut().adopt_folder(&folder).unwrap();
    guard.commit().unwrap();
    drop(guard);
    std::fs::remove_dir_all(&folder).unwrap();
    let entries = project_opus_library(&catalog).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].availability, OpusAvailability::MissingFolder);
    assert_eq!(entries[0].char_count, 0);
    assert_eq!(entries[0].opus_id, "opus-3k7m9q2x");
    assert!(entries[0].library_listed);
    assert!(entries[0].creation_listed);
}

#[test]
fn unlisting_a_work_keeps_the_folder_and_the_catalog_row() {
    let root = temp_dir("unlist").unwrap();
    let catalog = root.join("catalog.json");
    let folder = root.join("雨夜");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("opus.md"),
        "---\nschema_version: 1\nid: opus-3k7m9q2x\ntitle: 雨夜\n---\n",
    )
    .unwrap();
    let mut guard = CatalogGuard::open(&catalog).unwrap();
    guard.catalog_mut().adopt_folder(&folder).unwrap();
    guard.commit().unwrap();
    drop(guard);

    flowy_creation::unlist_opus_from_library(&catalog, "opus-3k7m9q2x")
        .unwrap();
    let entries = project_opus_library(&catalog).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].library_listed);
    assert!(entries[0].creation_listed);
    assert_eq!(entries[0].availability, OpusAvailability::Present);
    assert!(flowy_core::fs::is_file(folder.join("opus.md")));

    let mut guard = CatalogGuard::open(&catalog).unwrap();
    guard.catalog_mut().adopt_folder(&folder).unwrap();
    guard.commit().unwrap();
    drop(guard);
    let listed = project_opus_library(&catalog).unwrap();
    assert!(listed[0].library_listed);
}

#[test]
fn unlisting_a_studio_project_keeps_the_library_work() {
    let root = temp_dir("unlist-studio").unwrap();
    let catalog = root.join("catalog.json");
    let folder = root.join("雨夜");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("opus.md"),
        "---\nschema_version: 1\nid: opus-3k7m9q2x\ntitle: 雨夜\n---\n",
    )
    .unwrap();
    let mut guard = CatalogGuard::open(&catalog).unwrap();
    guard.catalog_mut().adopt_folder(&folder).unwrap();
    guard.commit().unwrap();
    drop(guard);

    flowy_creation::unlist_opus_from_creation(&catalog, "opus-3k7m9q2x")
        .unwrap();
    let entries = project_opus_library(&catalog).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].library_listed);
    assert!(!entries[0].creation_listed);
    assert!(flowy_core::fs::is_file(folder.join("opus.md")));

    flowy_creation::list_opus_in_creation(&catalog, "opus-3k7m9q2x").unwrap();
    let restored = project_opus_library(&catalog).unwrap();
    assert!(restored[0].creation_listed);

    flowy_creation::unlist_opus_from_library(&catalog, "opus-3k7m9q2x")
        .unwrap();
    flowy_creation::unlist_opus_from_creation(&catalog, "opus-3k7m9q2x")
        .unwrap();
    let reachable = project_opus_library(&catalog).unwrap();
    assert!(reachable[0].library_listed);
    assert!(!reachable[0].creation_listed);
}

#[test]
fn manuscript_chars_follow_the_chapter_file() {
    let root = temp_dir("chars").unwrap();
    let catalog = root.join("catalog.json");
    let folder = root.join("雨夜");
    std::fs::create_dir_all(folder.join("小说")).unwrap();
    std::fs::write(
        folder.join("opus.md"),
        "---\nschema_version: 1\nid: opus-3k7m9q2x\ntitle: 雨夜\nlogline: 书店还开着\n---\n",
    )
    .unwrap();
    std::fs::write(folder.join("小说").join("第一章.md"), "甲乙丙").unwrap();
    let mut guard = CatalogGuard::open(&catalog).unwrap();
    guard.catalog_mut().adopt_folder(&folder).unwrap();
    guard.commit().unwrap();
    drop(guard);
    let entries = project_opus_library(&catalog).unwrap();
    assert_eq!(entries[0].availability, OpusAvailability::Present);
    assert_eq!(entries[0].logline, "书店还开着");
    let before = entries[0].char_count;
    std::fs::write(folder.join("小说").join("第一章.md"), "甲乙丙丁").unwrap();
    let again = project_opus_library(&catalog).unwrap();
    assert!(again[0].char_count > before);
    assert!(again[0].updated_unix_ms > 0);
}

#[test]
fn save_refuses_a_changed_base() {
    let root = temp_dir("save").unwrap();
    let path = root.join("第一章.md");
    std::fs::write(&path, "甲").unwrap();
    let stored = save_text(&path, "乙", &content_hash("甲")).unwrap();
    assert_eq!(
        stored,
        TextSave::Stored {
            hash: content_hash("乙")
        }
    );
    let stale = save_text(Path::new(&path), "丙", &content_hash("甲")).unwrap();
    assert_eq!(
        stale,
        TextSave::Stale {
            latest: "乙".to_string(),
            latest_hash: content_hash("乙"),
        }
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "乙");
}

#[test]
fn ten_continuations_fit_and_the_eleventh_is_marked_truncated() {
    for index in 0..10 {
        let sources = BriefSources {
            title: format!("作品{index}"),
            logline: "续写下一场".to_string(),
            ..BriefSources::default()
        };
        let brief = render_brief(&sources, BRIEF_CHAR_BUDGET);
        assert!(brief.contains(&format!("作品{index}")));
        assert!(!brief.contains(BRIEF_TRUNCATION_MARK));
    }
    let sources = BriefSources {
        continuity: "续".repeat(2500),
        ..BriefSources::default()
    };
    let brief = render_brief(&sources, BRIEF_CHAR_BUDGET);
    assert!(brief.contains(BRIEF_TRUNCATION_MARK));
    assert!(brief.chars().count() <= BRIEF_CHAR_BUDGET);
}
