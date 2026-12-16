use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_creation::{OpusKind, is_stable_id, load_catalog};
use flowy_creation_tools::index_imported_novel;

fn temp_root(name: &str) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "flowy-creation-index-{}-{seq}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::metadata(&path).is_ok() {
        flowy_core::fs::remove_dir_all(&path)?;
    }
    flowy_core::fs::create_dir_all(&path)?;
    Ok(path)
}

#[test]
fn an_imported_novel_is_indexed_without_a_session()
-> Result<(), Box<dyn std::error::Error>> {
    let root = temp_root("index")?;
    let parent = root.join("opuses");
    flowy_core::fs::create_dir_all(&parent)?;
    let catalog = root.join("creation").join("catalog.json");
    let indexed =
        index_imported_novel(&catalog, &parent, "雾港", "第一章\n船出港。\n")?;
    assert_eq!(indexed.kind, OpusKind::Novel);
    assert_eq!(indexed.chapter_count, 1);
    assert_eq!(indexed.title, "雾港");
    assert!(is_stable_id(&indexed.opus_id));
    let loaded = load_catalog(&catalog)?;
    let bound = loaded.works().iter().any(|work| {
        work.opus_id() == indexed.opus_id && work.session_id().is_some()
    });
    assert!(!bound);
    assert!(loaded.works().iter().any(|work| {
        work.opus_id() == indexed.opus_id && work.session_id().is_none()
    }));
    flowy_core::fs::remove_dir_all(root)?;
    Ok(())
}
