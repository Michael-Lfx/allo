use flowy_media_compose::{
    ClipInput, ComposeFault, ExportProbe, Timeline, accept_model_argv,
    assemble_allowed, check_export, ffmpeg_args, label_args, resolve_ffmpeg,
    time_dialogue,
};

#[test]
fn dialogue_is_timed_inside_the_clip_without_overlap() {
    let spans = time_dialogue(&["你还开着。", "等人。"], 1000).expect("cues");
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0].text, "你还开着。");
    assert_eq!(spans[0].start_ms, 0);
    assert_eq!(spans[0].end_ms, 500);
    assert_eq!(spans[1].start_ms, 500);
    assert_eq!(spans[1].end_ms, 1000);
    assert_eq!(spans[1].text, "等人。");
}

#[test]
fn ffmpeg_args_normalize_picture_and_pad_silence() {
    let timeline = Timeline {
        clips: vec![ClipInput {
            path: "clip.mp4".to_string(),
            duration_ms: 4000,
            has_audio: false,
        }],
        width: 1280,
        height: 720,
        fps: 24,
        subtitle_path: Some("subs.srt".to_string()),
    };
    let args = ffmpeg_args(&timeline).expect("args");
    let graph = args
        .iter()
        .find(|arg| arg.contains("scale="))
        .expect("graph");
    assert!(graph.contains("scale=1280:720"));
    assert!(graph.contains("format=yuv420p"));
    assert!(
        graph.contains("anullsrc")
            || args.iter().any(|arg| arg.contains("anullsrc"))
    );
    assert!(graph.contains("subtitles=subs.srt"));
    assert!(!args.iter().any(|arg| arg.contains("MODEL-ARG")));
    assert!(!accept_model_argv(&["-filter_complex".to_string()]));
    const NO_LABEL: &[&str] = &[];
    assert_eq!(label_args(false), NO_LABEL);
    assert_eq!(label_args(true), ["-metadata", "comment=ai-generated"]);
}

#[test]
fn export_check_and_assemble_gate() {
    let probe = ExportProbe {
        duration_ms: 4000,
        expected_ms: 4040,
        width: 1280,
        height: 720,
        expected_width: 1280,
        expected_height: 720,
        fps: 24,
        decodable: true,
    };
    assert_eq!(check_export(&probe), Ok(()));
    let late = ExportProbe {
        duration_ms: 5000,
        ..probe
    };
    assert_eq!(check_export(&late), Err(ComposeFault::Duration));
    assert_eq!(assemble_allowed(true, true), Err(ComposeFault::Blocked));
    assert_eq!(assemble_allowed(false, true), Ok(()));
    let missing = std::env::temp_dir()
        .join(format!("flowy-missing-ffmpeg-{}", std::process::id()));
    assert_eq!(resolve_ffmpeg(&missing), Err(ComposeFault::MissingBinary));
}
