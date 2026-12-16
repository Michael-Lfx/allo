use std::path::PathBuf;

use flowy_creation::{CatalogGuard, RemovalMode, load_catalog, remove_opus};

fn temp_dir(name: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "flowy-creation-removal-{}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::exists(&path).unwrap_or(false) {
        std::fs::remove_dir_all(&path)?;
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

fn indexed_opus(root: &std::path::Path) -> Result<(PathBuf, PathBuf), String> {
    let folder = root.join("雨夜");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    std::fs::write(
        folder.join("opus.md"),
        "---\nschema_version: 1\nid: opus-3k7m9q2x\ntitle: 雨夜\n---\n",
    )
    .map_err(|error| error.to_string())?;
    let catalog = root.join("catalog.json");
    let mut guard =
        CatalogGuard::open(&catalog).map_err(|error| error.to_string())?;
    guard
        .catalog_mut()
        .adopt_folder(&folder)
        .map_err(|error| error.to_string())?;
    guard
        .catalog_mut()
        .bind_session("opus-3k7m9q2x", "sess-1")
        .map_err(|error| error.to_string())?;
    guard.commit().map_err(|error| error.to_string())?;
    Ok((catalog, folder))
}

#[test]
fn index_removal_leaves_the_folder_and_resumes_after_a_crash() {
    let root = temp_dir("index").unwrap();
    let (catalog, folder) = indexed_opus(&root).unwrap();
    let journal = root.join("creation-delete.json");
    std::fs::write(
        &journal,
        format!(
            "{{\"schema_version\":1,\"opus_id\":\"opus-3k7m9q2x\",\"mode\":\"index_only\",\"folder\":\"{}\"}}\n",
            folder.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let loaded = load_catalog(&catalog).unwrap();
    assert_eq!(loaded.works().len(), 1);
    let guard = CatalogGuard::open(&catalog).unwrap();
    drop(guard);
    let loaded = load_catalog(&catalog).unwrap();
    assert_eq!(loaded.works(), []);
    assert!(flowy_core::fs::is_file(folder.join("opus.md")));
    assert!(!flowy_core::fs::exists(&journal).unwrap_or(true));
}

#[test]
fn recycle_removal_drops_the_folder_and_the_index() {
    let root = temp_dir("recycle").unwrap();
    let (catalog, folder) = indexed_opus(&root).unwrap();
    remove_opus(&catalog, "opus-3k7m9q2x", RemovalMode::RecycleFolder).unwrap();
    let loaded = load_catalog(&catalog).unwrap();
    assert_eq!(loaded.works(), []);
    assert!(!flowy_core::fs::exists(&folder).unwrap_or(true));
    assert!(
        !flowy_core::fs::exists(root.join("creation-delete.json"))
            .unwrap_or(true)
    );
}
