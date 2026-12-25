use std::path::Path;
use std::sync::Mutex;

use flowy_media_compose::{ClipInput, resolve_ffmpeg};
use flowy_media_jobs::{
    MediaPort, PortFault, PortResponse, aspect_pixels, pump_all, timeline_for,
};
use flowy_production::{ProductionStore, TaskFault, TaskStage};
use serde_json::{Value, json};

struct Script {
    posts: Mutex<u32>,
    downloads: Mutex<u32>,
    fail_post: bool,
    fail_download: bool,
    fail_downloads: Mutex<u32>,
    status: u16,
}

#[expect(
    clippy::expect_used,
    reason = "the scripted port records counts for the test"
)]
impl MediaPort for Script {
    fn post_json(
        &self,
        path: &str,
        _body: &Value,
    ) -> Result<PortResponse, PortFault> {
        *self.posts.lock().expect("posts") += 1;
        if self.fail_post {
            return Err(PortFault::Transport);
        }
        if path.contains("/images/") {
            return Ok(PortResponse {
                status: 200,
                bytes: br#"{"output":{"results":[{"url":"https://cdn.example/a.png"}]}}"#.to_vec(),
            });
        }
        Ok(PortResponse {
            status: self.status,
            bytes: br#"{"code":200,"data":{"id":9}}"#.to_vec(),
        })
    }

    fn get(&self, _path: &str) -> Result<PortResponse, PortFault> {
        Ok(PortResponse {
            status: 200,
            bytes: br#"{"code":200,"data":{"id":9,"status":4,"credits_consumed":2,"result":{"content":{"video_url":"https://cdn.example/a.mp4"}}}}"#.to_vec(),
        })
    }

    fn delete(&self, _path: &str) -> Result<PortResponse, PortFault> {
        Ok(PortResponse {
            status: 200,
            bytes: Vec::new(),
        })
    }

    fn put_bytes(
        &self,
        _url: &str,
        _headers: &[(String, String)],
        _bytes: &[u8],
    ) -> Result<(), PortFault> {
        Ok(())
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, PortFault> {
        *self.downloads.lock().expect("downloads") += 1;
        if self.fail_download {
            return Err(PortFault::Transport);
        }
        let mut left = self.fail_downloads.lock().expect("fail_downloads");
        if *left > 0 {
            *left -= 1;
            drop(left);
            return Err(PortFault::Transport);
        }
        drop(left);
        if std::path::Path::new(url)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        {
            Ok(b"png".to_vec())
        } else {
            Ok(b"mp4".to_vec())
        }
    }
}

#[expect(clippy::expect_used, reason = "test helper opens an in-memory studio")]
fn store() -> ProductionStore {
    ProductionStore::open_memory(Path::new("作品")).expect("store")
}

#[test]
fn a_recorded_video_lands_in_the_opus_folder() {
    let store = store();
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01.md")
        .expect("ep");
    let segment = store
        .insert_segment(&flowy_production::SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚说：「站住。」",
            atmosphere: "",
            video_prompt: "@林晚 walks",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    store
        .enqueue_payload(
            "video",
            Some(&episode),
            Some(&segment),
            None,
            &json!({
                "model": "flowy/doubao-seedance-1-0-pro",
                "prompt": "rain",
                "duration": 8,
                "aspect_ratio": "9:16",
                "resolution": "720p",
                "generate_audio": true
            })
            .to_string(),
            false,
        )
        .expect("queue");
    let port = Script {
        posts: Mutex::new(0),
        downloads: Mutex::new(0),
        fail_post: false,
        fail_download: false,
        fail_downloads: Mutex::new(0),
        status: 200,
    };
    pump_all(&store, &port, None).expect("submit");
    pump_all(&store, &port, None).expect("poll");
    pump_all(&store, &port, None).expect("download");
    let tasks = store.open_tasks().expect("open");
    assert!(
        tasks.iter().all(|task| task.stage == TaskStage::Completed)
            || tasks.is_empty()
    );
    let takes = store.takes(&segment).expect("takes");
    assert_eq!(takes.len(), 1);
    assert!(takes[0].is_primary);
    assert!(
        store
            .read_rel(&takes[0].rel_path)
            .expect("bytes")
            .starts_with(b"mp4")
    );
    assert_eq!(*port.posts.lock().expect("posts"), 1);
}

#[test]
fn a_lost_submit_is_not_sent_again() {
    let store = store();
    store
        .enqueue_payload(
            "video",
            None,
            None,
            None,
            r#"{"model":"m","prompt":"rain"}"#,
            false,
        )
        .expect("queue");
    let port = Script {
        posts: Mutex::new(0),
        downloads: Mutex::new(0),
        fail_post: true,
        fail_download: false,
        fail_downloads: Mutex::new(0),
        status: 200,
    };
    pump_all(&store, &port, None).expect("pump");
    pump_all(&store, &port, None).expect("again");
    let task = &store.open_tasks().expect("tasks")[0];
    assert_eq!(task.fault, Some(TaskFault::SubmissionUnknown));
    assert_eq!(*port.posts.lock().expect("posts"), 1);
}

#[test]
fn credits_stop_the_batch() {
    let store = store();
    store
        .enqueue_payload(
            "video",
            None,
            None,
            None,
            r#"{"model":"m","prompt":"rain"}"#,
            false,
        )
        .expect("queue");
    let port = Script {
        posts: Mutex::new(0),
        downloads: Mutex::new(0),
        fail_post: false,
        fail_download: false,
        fail_downloads: Mutex::new(0),
        status: 402,
    };
    pump_all(&store, &port, None).expect("pump");
    let task = &store.open_tasks().expect("tasks")[0];
    assert_eq!(task.error_text.as_deref(), Some("insufficient_credits"));
    assert_eq!(task.stage, TaskStage::Failed);
}

#[test]
fn a_failed_download_can_resume() {
    let store = store();
    let task = store
        .enqueue_payload(
            "video",
            None,
            None,
            None,
            r#"{"prompt":"rain"}"#,
            false,
        )
        .expect("queue");
    store
        .note_result_url(&task, "https://cdn.example/a.mp4")
        .expect("url");
    store
        .fail_task(&task, TaskFault::DeliveryFailed, "legacy")
        .expect("fail");
    store.requeue_download(&task).expect("recover");
    let port = Script {
        posts: Mutex::new(0),
        downloads: Mutex::new(0),
        fail_post: false,
        fail_download: false,
        fail_downloads: Mutex::new(0),
        status: 200,
    };
    pump_all(&store, &port, None).expect("download");
    assert_eq!(store.task(&task).expect("task").stage, TaskStage::Completed);
    assert_eq!(*port.posts.lock().expect("posts"), 0);
    assert_eq!(*port.downloads.lock().expect("downloads"), 1);
}

#[test]
fn a_transient_download_failure_is_retried() {
    let store = store();
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01.md")
        .expect("ep");
    let segment = store
        .insert_segment(&flowy_production::SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚说：「站住。」",
            atmosphere: "",
            video_prompt: "@林晚 walks",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    store
        .enqueue_payload(
            "video",
            Some(&episode),
            Some(&segment),
            None,
            r#"{"prompt":"rain"}"#,
            false,
        )
        .expect("queue");
    let port = Script {
        posts: Mutex::new(0),
        downloads: Mutex::new(0),
        fail_post: false,
        fail_download: false,
        fail_downloads: Mutex::new(1),
        status: 200,
    };
    pump_all(&store, &port, None).expect("submit");
    pump_all(&store, &port, None).expect("poll");
    pump_all(&store, &port, None).expect("first download");
    let waiting = store.open_tasks().expect("open");
    assert_eq!(waiting[0].stage, TaskStage::Downloading);
    pump_all(&store, &port, None).expect("second download");
    assert_eq!(store.takes(&segment).expect("takes").len(), 1);
    assert_eq!(*port.downloads.lock().expect("downloads"), 2);
}

#[test]
fn a_stored_download_failure_resumes_without_a_new_submit() {
    let store = store();
    let task = store
        .enqueue_payload(
            "video",
            None,
            None,
            None,
            r#"{"prompt":"rain"}"#,
            false,
        )
        .expect("queue");
    store
        .note_result_url(&task, "https://cdn.example/a.mp4")
        .expect("url");
    store
        .fail_task(&task, TaskFault::DeliveryFailed, "download failed")
        .expect("fail");
    let port = Script {
        posts: Mutex::new(0),
        downloads: Mutex::new(0),
        fail_post: false,
        fail_download: false,
        fail_downloads: Mutex::new(0),
        status: 200,
    };
    pump_all(&store, &port, None).expect("resume");
    assert_eq!(store.task(&task).expect("task").stage, TaskStage::Completed);
    assert_eq!(*port.posts.lock().expect("posts"), 0);
    assert_eq!(*port.downloads.lock().expect("downloads"), 1);
}

struct OssPort {
    posts: Mutex<Vec<(String, Value)>>,
    puts: Mutex<u32>,
    fail_presign: bool,
}

#[expect(
    clippy::expect_used,
    reason = "the scripted port records counts for the test"
)]
impl MediaPort for OssPort {
    fn post_json(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<PortResponse, PortFault> {
        self.posts
            .lock()
            .expect("posts")
            .push((path.to_string(), body.clone()));
        if path.contains("presignPut") {
            if self.fail_presign {
                return Ok(PortResponse {
                    status: 500,
                    bytes: br#"{"code":500,"msg":"presign failed"}"#.to_vec(),
                });
            }
            return Ok(PortResponse {
                status: 200,
                bytes: br#"{"code":200,"data":{"method":"PUT","url":"https://oss.example/put/ref.png","requiredHeaders":{"Content-Type":"image/png","x-oss-meta-kind":"frame"},"publicUrl":"http://cdn.example/ref.png"}}"#.to_vec(),
            });
        }
        Ok(PortResponse {
            status: 200,
            bytes: br#"{"code":200,"data":{"id":9}}"#.to_vec(),
        })
    }

    fn get(&self, _path: &str) -> Result<PortResponse, PortFault> {
        Ok(PortResponse {
            status: 200,
            bytes: br#"{"code":200,"data":{"id":9,"status":4,"credits_consumed":2,"result":{"content":{"video_url":"https://cdn.example/a.mp4"}}}}"#.to_vec(),
        })
    }

    fn delete(&self, _path: &str) -> Result<PortResponse, PortFault> {
        Ok(PortResponse {
            status: 200,
            bytes: Vec::new(),
        })
    }

    fn put_bytes(
        &self,
        url: &str,
        headers: &[(String, String)],
        bytes: &[u8],
    ) -> Result<(), PortFault> {
        assert_eq!(url, "https://oss.example/put/ref.png");
        assert!(headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type") && value == "image/png"
        }));
        assert!(headers.iter().any(|(name, value)| {
            name == "x-oss-meta-kind" && value == "frame"
        }));
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        *self.puts.lock().expect("puts") += 1;
        Ok(())
    }

    fn download(&self, _url: &str) -> Result<Vec<u8>, PortFault> {
        Ok(b"mp4".to_vec())
    }
}

#[expect(clippy::expect_used, reason = "test helper opens a temp studio")]
fn oss_store() -> (ProductionStore, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "flowy-oss-ref-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    let store = ProductionStore::open_memory(&root).expect("store");
    store
        .write_rel("素材/images/ref.png", b"\x89PNG\r\n\x1a\nref")
        .expect("ref");
    (store, root)
}

#[test]
fn video_submit_uploads_reference_images_and_posts_the_public_url() {
    let (store, root) = oss_store();
    store
        .enqueue_payload(
            "video",
            None,
            None,
            None,
            &json!({
                "model": "flowy/doubao-seedance-1-0-pro",
                "prompt": "rain",
                "duration": 8,
                "aspect_ratio": "9:16",
                "images": [{
                    "kind": "character",
                    "role": "reference_image",
                    "rel": "素材/images/ref.png"
                }]
            })
            .to_string(),
            false,
        )
        .expect("queue");
    let port = OssPort {
        posts: Mutex::new(Vec::new()),
        puts: Mutex::new(0),
        fail_presign: false,
    };
    pump_all(&store, &port, None).expect("submit");
    let posts = port.posts.lock().expect("posts").clone();
    let video = posts
        .iter()
        .find(|(path, _)| path.contains("/video/"))
        .map(|(_, body)| body)
        .expect("video body");
    let encoded = video.to_string();
    assert_eq!(
        video["content"][1]["image_url"]["url"],
        "http://cdn.example/ref.png"
    );
    assert!(!encoded.contains("data:image"));
    assert!(!encoded.contains("base64"));
    assert_eq!(*port.puts.lock().expect("puts"), 1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_failed_oss_upload_does_not_post_a_base64_reference() {
    let (store, root) = oss_store();
    store
        .enqueue_payload(
            "video",
            None,
            None,
            None,
            &json!({
                "model": "flowy/doubao-seedance-1-0-pro",
                "prompt": "rain",
                "images": [{
                    "kind": "character",
                    "role": "reference_image",
                    "rel": "素材/images/ref.png"
                }]
            })
            .to_string(),
            false,
        )
        .expect("queue");
    let port = OssPort {
        posts: Mutex::new(Vec::new()),
        puts: Mutex::new(0),
        fail_presign: true,
    };
    pump_all(&store, &port, None).expect("submit");
    let posts = port.posts.lock().expect("posts").clone();
    assert!(posts.iter().all(|(path, body)| {
        !path.contains("/video/") && !body.to_string().contains("base64")
    }));
    let task = &store.open_tasks().expect("tasks")[0];
    assert_eq!(task.stage, TaskStage::Failed);
    assert_eq!(
        task.error_text.as_deref(),
        Some("OSS upload failed; sign in and try again")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_take_without_the_primary_flag_can_still_be_joined() {
    let root = std::env::temp_dir().join(format!(
        "flowy-primary-take-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    let store = ProductionStore::open_memory(&root).expect("store");
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01.md")
        .expect("ep");
    let segment = store
        .insert_segment(&flowy_production::SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚说：「站住。」",
            atmosphere: "",
            video_prompt: "@林晚 walks",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    store
        .add_take(&segment, "素材/video/a.mp4", None, None, 0, false)
        .expect("take");
    let take = store
        .primary_take(&segment)
        .expect("lookup")
        .expect("usable take");
    assert!(!take.is_primary);
    assert_eq!(take.rel_path, "素材/video/a.mp4");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn timeline_uses_the_project_aspect_and_refuses_a_missing_binary() {
    let timeline = timeline_for(
        vec![ClipInput {
            path: "素材/video/a.mp4".into(),
            duration_ms: 8_000,
            has_audio: true,
        }],
        "9:16",
        None,
    )
    .expect("timeline");
    assert_eq!(aspect_pixels("9:16"), (720, 1280));
    assert_eq!(timeline.height, 1280);
    assert!(resolve_ffmpeg(Path::new("missing-ffmpeg")).is_err());
}
