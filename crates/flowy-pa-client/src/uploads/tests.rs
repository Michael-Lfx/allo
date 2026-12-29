use super::Uploads;
use flowy_pa_harness::{Harness, Input, InputKind};
use std::{fs, path::Path};

fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn workspace(root: &Path) -> Harness {
    let model = rpi_ai::Model::new(
        "local",
        "Local",
        rpi_ai::Api::Other("local".into()),
        "local",
        "",
    );
    Harness::open(
        root,
        "local-workspace",
        model,
        rpi_agent::stream_fn(|_, _, _| panic!("no model call permitted")),
    )
    .unwrap()
}

fn attachment(files: &Uploads, path: &Path, body: &[u8]) -> String {
    fs::write(path, body).unwrap();
    let selected = files.select("main", "epoch", path).unwrap();
    let upload = id();
    files
        .accept("main", "epoch", &upload, &selected.selection_id)
        .unwrap();
    upload
}

fn message(upload: &str) -> Input {
    Input {
        input_id: id(),
        task_id: None,
        expected_revision: None,
        kind: InputKind::Message,
        text: String::new(),
        upload_ids: vec![upload.into()],
        wait_id: None,
    }
}

#[tokio::test]
async fn same_named_uploads_reopen_only_from_their_accepted_messages() {
    let dir = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let files = Uploads::new(dir.path());
    let h = workspace(dir.path());
    let name = "资料.txt";
    let path_a = a.path().join(name);
    let path_b = b.path().join(name);
    let first = attachment(&files, &path_a, b"alpha");
    let second = attachment(&files, &path_b, b"beta");
    assert!(files.library(&h, None).unwrap().is_empty());
    let one = files
        .submit(&h, message(&first), true)
        .unwrap()
        .message_id
        .unwrap();
    let two = files
        .submit(&h, message(&second), true)
        .unwrap()
        .message_id
        .unwrap();
    assert_eq!(fs::read(&path_a).unwrap(), b"alpha");
    assert_eq!(fs::read(&path_b).unwrap(), b"beta");
    drop(h);
    drop(files);
    drop(a);
    drop(b);
    let files = Uploads::new(dir.path());
    let h = workspace(dir.path());
    let filtered = files.library(&h, Some("资料.TXT")).unwrap();
    assert_eq!(filtered.len(), 2);
    assert!(files.library(&h, Some("other")).unwrap().is_empty());
    let from_a = files.open(&h, &one, &first).unwrap();
    let from_b = files.open(&h, &two, &second).unwrap();
    let mismatch = files.open(&h, &one, &second).unwrap_err().code();
    println!(
        "observed_uploads {}",
        serde_json::json!({
            "first":from_a.text,"second":from_b.text,"mismatch":mismatch
        })
    );
    assert_eq!(from_a.text, "alpha");
    assert_eq!(from_b.text, "beta");
    assert_eq!(mismatch, "NOT_FOUND");
    assert_eq!(
        files.open(&h, &two, &first).unwrap_err().code(),
        "NOT_FOUND"
    );
    assert_eq!(from_a.reference.upload_id, first);
    assert_eq!(from_b.reference.upload_id, second);
    assert_eq!(from_a.reference.name, name);
    assert_eq!(from_b.reference.name, name);
    assert_eq!(h.snapshot().unwrap().messages.len(), 2);
}

#[tokio::test]
async fn preview_limit_is_independent_of_intake_and_model_size() {
    let dir = tempfile::tempdir().unwrap();
    let h = workspace(dir.path());
    let files = Uploads::new(dir.path());
    let path = dir.path().join("notes.txt");
    let limit = 2 * 1024 * 1024;
    for size in [limit - 1, limit, limit + 1] {
        let upload = attachment(&files, &path, &vec![b'a'; size]);
        let source = files
            .submit(&h, message(&upload), true)
            .unwrap()
            .message_id
            .unwrap();
        let preview = files.open(&h, &source, &upload);
        if size > limit {
            assert_eq!(preview.unwrap_err().code(), "PREVIEW_LIMIT");
        } else {
            assert_eq!(preview.unwrap().text.len(), size);
        }
    }
}

#[tokio::test]
async fn no_markup_or_unsupported_bytes_are_sent_to_the_reading_pane() {
    let dir = tempfile::tempdir().unwrap();
    let h = workspace(dir.path());
    let files = Uploads::new(dir.path());
    let html=attachment(&files,&dir.path().join("plan.html"),b"<body><p>alpha</p><script>bad()</script><img src='https://invalid.test/'><p hidden>hidden</p></body>");
    let source = files
        .submit(&h, message(&html), true)
        .unwrap()
        .message_id
        .unwrap();
    assert_eq!(files.open(&h, &source, &html).unwrap().text, "alpha");
    for (name, body, state) in [
        ("x.bin", b"opaque".as_slice(), "unsupported"),
        ("x.md", b"\xff".as_slice(), "failed"),
    ] {
        let upload = attachment(&files, &dir.path().join(name), body);
        let accepted = files.get(&upload).unwrap();
        assert_eq!(
            serde_json::to_value(accepted).unwrap()["parseState"],
            state
        );
        let source = files
            .submit(&h, message(&upload), true)
            .unwrap()
            .message_id
            .unwrap();
        assert_eq!(
            files.open(&h, &source, &upload).unwrap_err().code(),
            "UNSUPPORTED"
        );
    }
}

#[tokio::test]
async fn cancellation_cannot_publish_a_draft_or_remove_a_linked_upload() {
    let dir = tempfile::tempdir().unwrap();
    let h = workspace(dir.path());
    let files = Uploads::new(dir.path());
    let path = dir.path().join("plan.md");
    fs::write(&path, "alpha").unwrap();
    let selection = files.select("main", "e1", &path).unwrap();
    let draft = id();
    files
        .accept("main", "e1", &draft, &selection.selection_id)
        .unwrap();
    let cancelled = files.cancel(&h, &draft).unwrap();
    assert_eq!(
        serde_json::to_value(&cancelled).unwrap()["state"],
        "cancelled"
    );
    drop(files);
    let files = Uploads::new(dir.path());
    assert_eq!(
        files.accept("main", "e2", &draft, &selection.selection_id),
        Ok(cancelled)
    );
    assert!(files.submit(&h, message(&draft), true).is_err());
    assert!(files.library(&h, None).unwrap().is_empty());
    assert!(h.snapshot().unwrap().messages.is_empty());
    assert_eq!(fs::read(&path).unwrap(), b"alpha");
    let kept = attachment(&files, &path, b"beta");
    let source = files
        .submit(&h, message(&kept), true)
        .unwrap()
        .message_id
        .unwrap();
    assert_eq!(files.cancel(&h, &kept).unwrap_err().code(), "FORBIDDEN");
    assert_eq!(files.open(&h, &source, &kept).unwrap().text, "beta");
}

#[tokio::test]
async fn a_missing_or_changed_copy_never_falls_back_to_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let h = workspace(dir.path());
    let files = Uploads::new(dir.path());
    let path = dir.path().join("plan.md");
    let upload = attachment(&files, &path, b"alpha");
    let input = message(&upload);
    let source = files
        .submit(&h, input.clone(), true)
        .unwrap()
        .message_id
        .unwrap();
    let copy = dir.path().join("uploads").join(&upload);
    assert_eq!(fs::read(&copy).unwrap(), b"alpha");
    fs::write(&copy, b"other").unwrap();
    assert_eq!(
        files.open(&h, &source, &upload).unwrap_err().code(),
        "ASSET_CHANGED"
    );
    assert!(files.submit(&h, message(&upload), true).is_err());
    fs::remove_file(&copy).unwrap();
    assert_eq!(files.get(&upload).unwrap_err().code(), "NOT_FOUND");
    assert_eq!(
        files.open(&h, &source, &upload).unwrap_err().code(),
        "NOT_FOUND"
    );
    assert_eq!(
        files.submit(&h, input, true).unwrap().message_id.as_deref(),
        Some(source.as_str())
    );
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
    assert_eq!(fs::read(&path).unwrap(), b"alpha");
}

#[tokio::test]
async fn only_a_failed_intake_can_reuse_the_draft_on_a_new_message() {
    use flowy_pa_harness::InputError;
    let dir = tempfile::tempdir().unwrap();
    let h = workspace(dir.path());
    let files = Uploads::new(dir.path());
    let upload = attachment(&files, &dir.path().join("one.md"), b"alpha");
    let mut invalid = message(&upload);
    invalid.task_id = Some(id());
    invalid.expected_revision = Some("1".to_owned());
    assert_eq!(files.submit(&h, invalid, true), Err(InputError::NotFound));
    assert!(files.library(&h, None).unwrap().is_empty());
    let intended = message(&upload);
    let receipt = files.submit(&h, intended.clone(), true).unwrap();
    assert_eq!(files.submit(&h, intended.clone(), false), Ok(receipt));
    let mut changed = intended;
    changed.text.push_str("different");
    assert_eq!(files.submit(&h, changed, true), Err(InputError::Conflict));
    let denied = files.submit(&h, message(&upload), true).unwrap_err();
    assert_eq!(denied.intake(), "notAccepted");
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
    assert_eq!(files.library(&h, None).unwrap().len(), 1);
}

#[tokio::test]
async fn cancelling_while_a_copy_finishes_never_republishes_the_draft() {
    use super::UploadState;
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let files = Uploads::new(dir.path());
    let h = workspace(dir.path());
    let path = dir.path().join("large.txt");
    let original = vec![b'a'; 8 * 1024 * 1024];
    fs::write(&path, &original).unwrap();
    let selected = files.select("main", "epoch", &path).unwrap();
    let upload = id();
    std::thread::scope(|scope| {
        let receiver = scope.spawn(|| {
            files.accept("main", "epoch", &upload, &selected.selection_id)
        });
        let start = Instant::now();
        let initial = loop {
            if let Ok(found) = files.get(&upload) {
                break found;
            }
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::yield_now();
        };
        let cancelled = files.cancel(&h, &upload).unwrap();
        let reply = receiver.join().unwrap().unwrap();
        println!(
            "copy initial={:?} reply={:?} final={:?}",
            initial.state, reply.state, cancelled.state
        );
        assert_eq!(cancelled.state, UploadState::Cancelled);
        assert_eq!(files.get(&upload).unwrap(), cancelled);
        assert_eq!(
            files.accept("main", "epoch", &upload, &selected.selection_id),
            Ok(cancelled)
        );
    });
    assert!(files.library(&h, None).unwrap().is_empty());
    assert!(files.submit(&h, message(&upload), true).is_err());
    assert_eq!(fs::read(path).unwrap(), original);
}
