use super::guards::*;
use super::observer::*;
use super::*;

mod background_init;
mod card_and_session_guards;
mod concurrency_locks;
mod delivery_completeness;
mod direct_user_provenance;
mod host_route_identity;
mod isolated_memory_qa;
mod session_matter_binding;
mod session_workspace_telemetry;
mod tool_and_skill_guards;

pub(super) fn prepare_installed_bundles(root: &std::path::Path) {
    use std::path::Path;
    fn copy_tree(src: &Path, dst: &Path) {
        std::fs::create_dir(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let target = dst.join(entry.file_name());
            if kind.is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                assert!(kind.is_file());
                std::fs::write(target, std::fs::read(entry.path()).unwrap())
                    .unwrap();
            }
        }
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../flowy-skills/assets/official");
    std::fs::create_dir(root.join("skills")).unwrap();
    std::fs::create_dir(root.join("skills/installed")).unwrap();
    for skill in flowy_skills::bundled_official().unwrap() {
        copy_tree(
            &source.join(&skill.id.slug),
            &flowy_skills::install_dir(root, &skill.id),
        );
    }
}

#[test]
fn installed_fixture_matches_a_fresh_official_install() {
    let expected = tempfile::tempdir().unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let official = flowy_skills::seed_official(expected.path()).unwrap();
    prepare_installed_bundles(fixture.path());
    let files = |root: &std::path::Path| {
        fn collect(
            dir: &std::path::Path,
            root: &std::path::Path,
            files: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
        ) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    collect(&path, root, files);
                } else {
                    assert!(kind.is_file());
                    files.insert(
                        path.strip_prefix(root).unwrap().to_path_buf(),
                        std::fs::read(path).unwrap(),
                    );
                }
            }
        }
        let mut result = std::collections::BTreeMap::new();
        collect(&root.join("skills/installed"), root, &mut result);
        result
    };
    let reference = files(expected.path());
    assert!(!reference.is_empty());
    let check_fixture = || {
        let actual = files(fixture.path());
        assert_eq!(actual.len(), reference.len());
        for (path, bytes) in &reference {
            assert!(
                actual.get(path).is_some_and(|data| data == bytes),
                "missing or different: {path:?}"
            );
        }
    };
    check_fixture();
    let installed = flowy_skills::seed_official(fixture.path()).unwrap();
    assert_eq!(installed.len(), official.len());
    for (left, right) in installed.iter().zip(&official) {
        assert_eq!(left.id, right.id);
        assert_eq!(left.content_hash, right.content_hash);
    }
    check_fixture();
}
