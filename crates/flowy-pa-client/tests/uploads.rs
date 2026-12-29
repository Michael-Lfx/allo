use flowy_pa_client::uploads::Uploads;
use std::fs;
use uuid::Uuid;

fn id() -> String {
    Uuid::now_v7().to_string()
}

#[test]
fn a_selection_authorizes_one_upload_in_its_window_and_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("原稿.md");
    fs::write(&path, "alpha").unwrap();
    let files = Uploads::new(dir.path());
    let selected = files.select("main", "epoch1", &path).unwrap();
    assert_eq!(selected.name, "原稿.md");
    let selection = &selected.selection_id;
    let upload = id();
    for (window, epoch) in [("other", "epoch1"), ("main", "epoch2")] {
        assert_eq!(
            files
                .accept(window, epoch, &upload, selection)
                .unwrap_err()
                .code(),
            "FORBIDDEN"
        );
    }
    let accepted = files.accept("main", "epoch1", &upload, selection).unwrap();
    assert_eq!(
        serde_json::to_value(&accepted).unwrap(),
        serde_json::json!({
            "name": "原稿.md", "uploadId": upload, "state": "accepted", "parseState": "parsed"
        })
    );
    assert!(files.accept("main", "epoch1", &id(), selection).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "alpha");
}

#[test]
fn published_asset_keeps_its_actual_parent_revision_and_digest() {
    let asset = flowy_pa_harness::Asset {
        id: "a".into(),
        task: "task".into(),
        revision: 2,
        name: "shenzhen.HTML".into(),
        sha256:
            "2edfa6f0d80637670d1e006eb6d0833b9fec0bc1ced14c435b7748e63db2d1c0"
                .into(),
    };
    let public =
        flowy_pa_client::uploads::AssetRef::new("revision-parent", &asset);
    assert_eq!(
        serde_json::to_value(public).unwrap(),
        serde_json::json!({
            "assetId": "a", "parentId":"revision-parent", "taskId": "task", "revision":"2",
            "name":"shenzhen.HTML", "mediaType":"text/html",
            "sha256":"2edfa6f0d80637670d1e006eb6d0833b9fec0bc1ced14c435b7748e63db2d1c0"
        })
    );
}

#[test]
fn retry_checks_the_upload_before_the_expired_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.txt");
    fs::write(&path, "alpha").unwrap();
    let upload = id();
    let files = Uploads::new(dir.path());
    let selected = files.select("main", "epoch1", &path).unwrap();
    let accepted = files
        .accept("main", "epoch1", &upload, &selected.selection_id)
        .unwrap();
    drop(files);
    fs::write(&path, "beta").unwrap();
    let reopened = Uploads::new(dir.path());
    assert_eq!(
        reopened.accept("main", "epoch2", &upload, &selected.selection_id),
        Ok(accepted)
    );
    let replacement = reopened.select("main", "epoch2", &path).unwrap();
    assert_eq!(
        reopened
            .accept("main", "epoch2", &upload, &replacement.selection_id)
            .unwrap_err()
            .code(),
        "INPUT_CONFLICT"
    );

    assert!(
        reopened
            .accept("main", "epoch2", &id(), &replacement.selection_id)
            .is_ok()
    );
}

#[test]
fn changed_source_rejects_only_that_file_and_keeps_original_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let files = Uploads::new(dir.path());
    let path = dir.path().join("pending.txt");
    fs::write(&path, b"alpha").unwrap();
    let selected = files.select("main", "epoch", &path).unwrap();
    fs::write(&path, b"updated").unwrap();
    let upload = id();
    assert_eq!(
        files
            .accept("main", "epoch", &upload, &selected.selection_id)
            .unwrap_err()
            .code(),
        "ASSET_CHANGED"
    );
    assert_eq!(
        serde_json::to_value(files.get(&upload).unwrap()).unwrap()["state"],
        "failed"
    );
    let retry = files.select("main", "epoch", &path).unwrap();
    assert!(
        files
            .accept("main", "epoch", &id(), &retry.selection_id)
            .is_ok()
    );
    assert_eq!(fs::read(&path).unwrap(), b"updated");
}

#[test]
fn upload_ids_are_not_paths_and_selection_requires_an_ordinary_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let files = Uploads::new(dir.path());
    assert!(files.select("main", "epoch", dir.path()).is_err());
    assert!(
        files
            .select("main", "epoch", std::path::Path::new("a.txt"))
            .is_err()
    );
    let path = dir.path().join("a.txt");
    fs::write(&path, b"alpha").unwrap();
    let selected = files.select("main", "epoch", &path).unwrap();
    for invalid in [
        "../a.txt",
        r"C:\a.txt",
        "00000000-0000-7000-0000-000000000000",
    ] {
        assert_eq!(
            files
                .accept("main", "epoch", invalid, &selected.selection_id)
                .unwrap_err()
                .code(),
            "INVALID_INPUT"
        );
    }
    assert!(
        files
            .accept("main", "epoch", &id(), &selected.selection_id)
            .is_ok()
    );
    let big = dir.path().join("large.txt");
    fs::File::create(&big)
        .unwrap()
        .set_len(100 * 1024 * 1024 + 1)
        .unwrap();
    assert_eq!(
        files.select("main", "epoch", &big).unwrap_err().code(),
        "UNSUPPORTED"
    );
    assert_eq!(fs::read(&path).unwrap(), b"alpha");
}
