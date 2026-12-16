use std::path::PathBuf;

use flowy_creation::{
    ChapterMove, SaveMode, TextSave, commit_text, content_hash, load_draft,
    manuscript_pages, parse_episode, reorder_chapters, resume_reorder,
    save_text, shelf_window, write_draft,
};

fn temp_dir(name: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "flowy-creation-files-{}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::exists(&path).unwrap_or(false) {
        std::fs::remove_dir_all(&path)?;
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

const SCENE: &str = "## 门口 {#sc-ab12cd34}\n\n地点: 门口\n";

#[test]
fn renaming_chapters_keeps_the_scene_id() {
    let root = temp_dir("reorder").unwrap();
    let journal = std::env::temp_dir().join(format!(
        "flowy-reorder-{}-{}.json",
        std::process::id(),
        "reorder"
    ));
    let _ = std::fs::remove_file(&journal);
    std::fs::write(root.join("第一章.md"), SCENE).unwrap();
    std::fs::write(root.join("第二章.md"), "第二场\n").unwrap();
    reorder_chapters(
        &root,
        &journal,
        &[
            ChapterMove {
                from: "第一章.md".to_string(),
                to: "第二章.md".to_string(),
            },
            ChapterMove {
                from: "第二章.md".to_string(),
                to: "第一章.md".to_string(),
            },
        ],
    )
    .unwrap();
    let moved = std::fs::read_to_string(root.join("第二章.md")).unwrap();
    let episode = parse_episode(&moved);
    assert_eq!(
        episode.episode.scenes[0].anchor.as_deref(),
        Some("sc-ab12cd34")
    );
    assert!(!flowy_core::fs::is_file(&journal));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_crash_mid_rename_resumes_from_the_journal() {
    let root = temp_dir("resume").unwrap();
    let journal = std::env::temp_dir()
        .join(format!("flowy-reorder-{}-resume.json", std::process::id()));
    std::fs::write(root.join("a.md"), "A").unwrap();
    std::fs::write(root.join("b.md"), "B").unwrap();
    std::fs::write(
        &journal,
        r#"{"phase":"to_staging","steps":[{"from":"a.md","staging":"reorder-tmp-0-a.md","to":"b.md"},{"from":"b.md","staging":"reorder-tmp-1-b.md","to":"a.md"}]}"#,
    )
    .unwrap();
    std::fs::rename(root.join("a.md"), root.join("reorder-tmp-0-a.md"))
        .unwrap();
    assert!(resume_reorder(&root, &journal).unwrap());
    assert_eq!(std::fs::read_to_string(root.join("b.md")).unwrap(), "A");
    assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), "B");
    assert!(!flowy_core::fs::is_file(&journal));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_stale_save_keeps_the_file_until_the_user_overwrites() {
    let root = temp_dir("save").unwrap();
    let path = root.join("chapter.md");
    std::fs::write(&path, "原文").unwrap();
    let stale = save_text(&path, "我的版本", "not-the-hash").unwrap();
    assert!(matches!(stale, TextSave::Stale { .. }));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "原文");
    let stored =
        commit_text(&path, "我的版本", "ignored", SaveMode::Overwrite).unwrap();
    assert_eq!(
        stored,
        TextSave::Stored {
            hash: content_hash("我的版本")
        }
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_draft_journal_restores_text_and_refuses_a_flowy_sidecar() {
    let root = temp_dir("draft").unwrap();
    let journal = root.join("draft.json");
    write_draft(&journal, "未保存", "hash-1").unwrap();
    let loaded = load_draft(&journal).unwrap().unwrap();
    assert_eq!(loaded.text, "未保存");
    assert_eq!(loaded.base_hash, "hash-1");
    let sidecar = root.join(".flowy").join("draft.json");
    assert!(write_draft(&sidecar, "x", "y").is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn manuscript_pages_list_chapters_scenes_and_the_card() {
    let root = temp_dir("pages").unwrap();
    std::fs::create_dir_all(root.join("小说")).unwrap();
    std::fs::create_dir_all(root.join("剧本")).unwrap();
    std::fs::write(
        root.join("小说").join("01.md"),
        "---\ntitle: 雨夜\n---\n正文\n",
    )
    .unwrap();
    std::fs::write(root.join("小说").join("note.txt"), "skip").unwrap();
    std::fs::write(
        root.join("剧本").join("第一集.md"),
        "## 门口 {#sc-ab12cd34}\n\n地点: 门口\n",
    )
    .unwrap();
    std::fs::write(root.join("opus.md"), "---\ntitle: 雨夜重逢\n---\n")
        .unwrap();
    let pages = manuscript_pages(&root);
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0].relative, "小说/01.md");
    assert_eq!(pages[0].title, "雨夜");
    assert_eq!(pages[1].relative, "剧本/第一集.md");
    assert_eq!(pages[1].title, "门口");
    assert_eq!(pages[2].relative, "opus.md");
    assert_eq!(pages[2].title, "雨夜重逢");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_shelf_window_stays_inside_the_list() {
    assert_eq!(shelf_window(1000, 40, 20), (40, 60));
    assert_eq!(shelf_window(10, 80, 20), (10, 10));
    assert_eq!(shelf_window(0, 0, 20), (0, 0));
}
