use flowy_media_gen::{
    AdoptedFrames, ClipState, ClipStep, INBOX_LIMIT, ImagePhase, Join,
    ProductionFile, ProductionWake, StoredImage, StoredVideo, VideoPhase,
    advance, from_gateway, load_production, next_wake, normalize_video,
    reconcile_image, save_production, trim_inbox, video_may_submit,
};

#[test]
fn the_clip_table_reaches_adopted_and_stale() {
    let mut state = ClipState::Planned;
    for step in [
        ClipStep::PreflightPassed,
        ClipStep::Propose,
        ClipStep::SubmitAccepted,
        ClipStep::GatewayTask,
        ClipStep::Stored,
        ClipStep::Adopt,
        ClipStep::UpstreamChanged,
    ] {
        state = advance(state, step).unwrap();
    }
    assert_eq!(state, ClipState::Stale);
    assert_eq!(
        advance(state, ClipStep::KeepStale),
        Some(ClipState::Adopted)
    );
    assert_eq!(advance(ClipState::Adopted, ClipStep::Adopt), None);
}

#[test]
fn a_crash_while_submitting_is_not_resubmitted() {
    assert_eq!(
        reconcile_image(ImagePhase::Submitting),
        ImagePhase::SubmitUnknown
    );
    assert_eq!(from_gateway(1), Some(VideoPhase::Queued));
    assert_eq!(from_gateway(4), Some(VideoPhase::Downloading));
    assert_eq!(from_gateway(6), Some(VideoPhase::Expired));
    assert_eq!(from_gateway(9), None);
}

#[test]
fn fast_models_drop_to_720p_and_families_clamp() {
    let fast = normalize_video("seedance-fast", 5, "1080p");
    assert_eq!(fast.resolution, "720p");
    let hailuo = normalize_video("minimax-hailuo", 99, "1080p");
    assert_eq!(hailuo.duration, 15);
    assert_eq!(hailuo.resolution, "2K");
    let wan = normalize_video("wan3", 1, "480p");
    assert_eq!(wan.duration, 2);
    assert_eq!(wan.resolution, "480P");
}

#[test]
fn auto_cannot_submit_and_join_c_needs_a_keyframe() {
    let ready = AdoptedFrames {
        sheet: true,
        layout: true,
        previous_out: true,
        keyframe: true,
    };
    assert!(!video_may_submit(Join::Independent, ready, true));
    assert!(video_may_submit(
        Join::Independent,
        AdoptedFrames {
            previous_out: false,
            ..ready
        },
        false
    ));
    assert!(!video_may_submit(
        Join::Continue,
        AdoptedFrames {
            previous_out: false,
            ..ready
        },
        false
    ));
}

#[test]
fn a_busy_router_keeps_the_wake_and_the_inbox_drops_the_oldest() {
    let wake = ProductionWake {
        event_id: "e1".into(),
        plan_id: "p1".into(),
        ready: 1,
        attention: 0,
    };
    assert!(next_wake(true, false, std::slice::from_ref(&wake)).is_none());
    assert!(next_wake(false, true, std::slice::from_ref(&wake)).is_none());
    assert_eq!(
        next_wake(false, false, std::slice::from_ref(&wake)).as_ref(),
        Some(&wake)
    );
    let mut pending = (0..INBOX_LIMIT + 2)
        .map(|index| ProductionWake {
            event_id: index.to_string(),
            plan_id: "p".into(),
            ready: 0,
            attention: 0,
        })
        .collect();
    trim_inbox(&mut pending);
    assert_eq!(pending.len(), INBOX_LIMIT);
    assert_eq!(pending[0].event_id, "2");
}

#[test]
fn reopening_a_submitting_image_does_not_store_a_resubmit() {
    let root = std::env::temp_dir()
        .join(format!("flowy-media-gen-{}-resume", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("production.json");
    let file = ProductionFile {
        schema_version: 1,
        images: vec![StoredImage {
            request_id: "img-1".into(),
            phase: ImagePhase::Submitting,
        }],
        videos: vec![StoredVideo {
            request_id: "vid-1".into(),
            gateway_task_id: None,
            phase: VideoPhase::Submitting,
        }],
        outbox: Vec::new(),
    };
    save_production(&path, &file).unwrap();
    let loaded = load_production(&path).unwrap();
    assert_eq!(loaded.images[0].phase, ImagePhase::SubmitUnknown);
    assert_eq!(loaded.videos[0].phase, VideoPhase::SubmitUnknown);
}
