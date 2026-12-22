use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flowy_agent_core::{
    CancelToken, ContentBlock, SessionOrigin, ToolExecutionResult,
    ToolRegistry, ToolRunContext,
};
use flowy_agent_store::ContentDigest;
use flowy_core::fs;
use serde_json::{Value, json};

use super::{Check, Material};

const SOURCE: &str = "OUTSIDE_TOP\n蓝天 海面\r\n \r\n轻舟\nOUTSIDE_BOTTOM\n";

// On macOS the OS temporary directory can be an alias of /private/var.
// Start underneath the physical directory, like a validated workspace.
fn scratch() -> tempfile::TempDir {
    let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
    tempfile::tempdir_in(crate::local_path::strip_verbatim_prefix(&parent))
        .unwrap()
}

fn fixture() -> (tempfile::TempDir, Arc<Material>) {
    let dir = scratch();
    let file = dir.path().join("hidden_name.md");
    fs::write(&file, SOURCE).unwrap();
    let material = Material::bind(dir.path(), &file).unwrap();
    (dir, Arc::new(material))
}

async fn read(
    registry: &ToolRegistry,
    arguments: Value,
) -> ToolExecutionResult {
    let ctx = ToolRunContext {
        signal: CancelToken::new(),
        agent_id: None,
        project_session_id: None,
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };
    registry
        .execute("read".into(), "read_section".into(), arguments, ctx)
        .await
}

#[test]
fn material_inherits_parent_read_rules_for_the_project_and_its_ancestors() {
    let dir = scratch();
    for (relative, blocked) in [
        ("FlowyStudio/data/authorship/project", false),
        ("FlowyStudio/data/auth/project", true),
        ("FlowyStudio/data/auth", true),
    ] {
        let root = dir.path().join(relative);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("sample.txt");
        fs::write(&path, "synthetic fixture").unwrap();
        let raw = path.to_str().unwrap();
        assert_eq!(
            flowy_agent_core::tools::sensitive_credential_path_reason(
                raw, &path
            )
            .is_some(),
            blocked,
        );
        assert_eq!(
            Material::bind(&root, &path).is_none(),
            blocked,
            "{relative}"
        );
    }
}

#[test]
fn material_confines_the_explicit_file_and_rejects_ambiguous_text() {
    let dir = scratch();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let outside = dir.path().join("sibling.md");
    fs::write(&outside, "OUTSIDE").unwrap();
    assert!(Material::bind(&root, &outside).is_none());
    assert!(Material::bind(&root, &root.join("../sibling.md")).is_none());
    let linked = root.join("linked.md");
    fs::hard_link(&outside, &linked).unwrap();
    assert!(Material::bind(&root, &linked).is_none());
    fs::create_dir(root.join(".flowy")).unwrap();
    for (name, bytes) in [
        ("other.json", b"{}".to_vec()),
        (".flowy/cache.md", b"SECRET".to_vec()),
        ("invalid.txt", vec![0xff]),
        ("binary.md", b"abc\0x".to_vec()),
        ("private.txt", b"\x1b[31mx".to_vec()),
        ("huge.csv", vec![b'x'; 65_537]),
    ] {
        let path = root.join(name);
        fs::write(&path, bytes).unwrap();
        assert!(Material::bind(&root, &path).is_none(), "{name}");
    }
    fs::write(root.join("local.txt"), b"local").unwrap();
    assert!(Material::bind(&root, Path::new("local.txt")).is_none());
    #[cfg(unix)]
    {
        let alias = root.join("alias.md");
        std::os::unix::fs::symlink(&outside, &alias).unwrap();
        assert!(Material::bind(&root, &alias).is_none());
    }
}

#[test]
fn material_rejects_missing_lines_and_overlong_segments_without_clipping() {
    let dir = scratch();
    let file = dir.path().join("table.csv");
    fs::write(&file, format!("{}{}\n", "a\n".repeat(32), "文".repeat(683)))
        .unwrap();
    let material = Arc::new(Material::bind(dir.path(), &file).unwrap());
    for (start, end) in
        [(0, 1), (2, 1), (1, 33), (33, 33), (34, 34), (1, usize::MAX)]
    {
        assert!(material.section(start, end, Check::Words).is_none());
    }
    assert!(material.section(1, 32, Check::Words).is_some());
}

#[tokio::test]
async fn material_only_shares_the_selected_lines_and_reconstructs_bounded_facts()
 {
    let (_dir, material) = fixture();
    for (check, expected) in [(Check::NonemptyLines, 2), (Check::Words, 3)] {
        let section = material.section(2, 4, check).unwrap();
        let registry = section.registry(Arc::new(|| true));
        assert_eq!(registry.list(), ["read_section"]);
        assert!(registry.is_read_only("read_section"));
        assert!(!section.prompt().contains("蓝天"));
        assert!(!section.prompt().contains("hidden_name"));
        let answer = json!({"count": expected}).to_string();
        assert!(section.verified(&answer).is_none());
        let result = read(&registry, json!({})).await;
        assert_eq!(
            result.content(),
            [ContentBlock::text("蓝天 海面\n \n轻舟")]
        );
        let fact = section.verified(&answer).unwrap();
        let version =
            ContentDigest::from_bytes("蓝天 海面\n \n轻舟".as_bytes()).to_hex();
        assert_eq!(
            fact,
            json!({
                "count": expected, "start_line": 2, "end_line": 4, "version": version
            })
        );
    }
}

#[tokio::test]
async fn material_requires_one_successful_read_and_an_exact_numeric_answer() {
    let (_dir, material) = fixture();
    let section = material.section(2, 4, Check::NonemptyLines).unwrap();
    let registry = section.registry(Arc::new(|| true));
    assert_eq!(section.calls(), 0);
    assert!(!read(&registry, json!({})).await.is_error());
    assert_eq!(section.calls(), 1);
    for answer in [
        r#"{"count":3}"#,
        r#"{"count":2,"detail":"private"}"#,
        r#"{"count":0,"count":2}"#,
        r#"{"count":2} private"#,
        r#"{"count":"2"}"#,
        r#"{"count":2.0}"#,
        "[2]",
    ] {
        assert!(section.verified(answer).is_none(), "{answer}");
    }
    assert!(read(&registry, json!({})).await.is_error());
    assert_eq!(section.calls(), 2);
    assert!(section.verified(r#"{"count":2}"#).is_none());
    let other = material.section(2, 4, Check::NonemptyLines).unwrap();
    let tools = other.registry(Arc::new(|| true));
    let denied = read(&tools, json!({"path":"private"})).await;
    assert!(denied.is_error());
    assert!(!serde_json::to_string(&denied).unwrap().contains("private"));
    assert!(other.verified(r#"{"count":2}"#).is_none());
}

#[tokio::test]
async fn material_stops_on_revocation_before_read_and_before_return() {
    let (_dir, material) = fixture();
    for initially_valid in [true, false] {
        let section = material.section(2, 2, Check::Words).unwrap();
        let allowed = Arc::new(AtomicBool::new(initially_valid));
        let gate = Arc::clone(&allowed);
        let registry =
            section.registry(Arc::new(move || gate.load(Ordering::Acquire)));
        assert_eq!(
            read(&registry, json!({})).await.is_error(),
            !initially_valid
        );
        allowed.store(false, Ordering::Release);
        assert!(section.verified(r#"{"count":2}"#).is_none());
    }
}

#[tokio::test]
async fn material_checks_authority_before_reopening_after_read_lines() {
    for revoke in [true, false] {
        let (dir, material) = fixture();
        let section = material.section(2, 2, Check::Words).unwrap();
        let reads = Arc::clone(&material.reads);
        let before = reads.load(Ordering::SeqCst);
        let path = dir.path().join("hidden_name.md");
        let registry = section.registry(Arc::new(move || {
            if reads.load(Ordering::SeqCst) == before {
                return true;
            }
            if revoke {
                return false;
            }
            fs::write(&path, SOURCE.replace("TOP", "NEW")).unwrap();
            true
        }));
        assert!(read(&registry, json!({})).await.is_error());
        if revoke {
            assert_eq!(material.reads.load(Ordering::SeqCst), before + 1);
        }
        assert!(section.verified(r#"{"count":2}"#).is_none());
    }
}

#[tokio::test]
async fn material_does_not_read_a_new_file_under_the_original_name() {
    let (dir, material) = fixture();
    let section = material.section(2, 2, Check::Words).unwrap();
    let tools = section.registry(Arc::new(|| true));
    let path = dir.path().join("hidden_name.md");
    fs::rename(&path, dir.path().join("former.md")).unwrap();
    fs::write(&path, SOURCE.replace("蓝天 海面", "新稿 私密")).unwrap();
    let denied = read(&tools, json!({})).await;
    assert!(denied.is_error());
    assert!(!serde_json::to_string(&denied).unwrap().contains("私密"));
    assert!(section.verified(r#"{"count":2}"#).is_none());
}

#[tokio::test]
async fn material_rechecks_same_size_edits_and_identical_replacements_after_read()
 {
    for replace in [true, false] {
        let (dir, material) = fixture();
        let section = material.section(2, 2, Check::Words).unwrap();
        let registry = section.registry(Arc::new(|| true));
        assert!(!read(&registry, json!({})).await.is_error());
        let path = dir.path().join("hidden_name.md");
        if replace {
            fs::rename(&path, dir.path().join("former.md")).unwrap();
            fs::write(&path, SOURCE).unwrap();
        } else {
            fs::write(&path, SOURCE.replace("TOP", "NEW")).unwrap();
        }
        assert!(!material.current());
        assert!(section.verified(r#"{"count":2}"#).is_none());
    }
}
