//! ViMax-faithful short-drama pipelines for Flowy 1.8.
//!
//! Session files live under `{data}/video/vimax`. Cloud calls stay in
//! `flowy-vimax-flowy`. Canvas IR is not part of this crate.

mod archive;
mod backends;
mod cameo;
mod camera;
mod domain;
mod drama;
mod error;
mod film;
mod layout;
mod media;
mod novel;
mod path_remap;
mod pipeline;
mod planning;
mod privacy;
mod progress;
mod prompt_safety;
mod rag;
mod service;
mod session;
mod shot;
mod skills;

pub use archive::{
    ARCHIVE_EXTENSION, CANVAS_EXTENSION, export_session, import_archive,
    refuse_if_canvas,
};
pub use backends::{
    MockBackends, PipelineBackends, VimaxChat, VimaxImage, VimaxVideo,
};
pub use cameo::store_uploads;
pub use domain::{CreateSession, WorkflowKind};
pub use error::{VimaxError, VimaxResult};
pub use film::{
    FILM_COVER_PNG, archive_live_film, find_cover, list_films, live_cover_path,
    restore_session_live_film, select_film,
};
pub use path_remap::remap_working_dir;
pub use pipeline::{load_packet, load_storyboard};
pub use progress::{
    AgentMessage, INTERRUPTED_SUMMARY, PendingShotReview, RunStatus,
    RunStatusFile,
};
pub use prompt_safety::{
    finalize_llm_rewrite, is_image_content_inspection_err,
    is_sensitive_text_rejection, llm_rewrite_system_message,
    llm_rewrite_user_message, sanitize_image_prompt,
    sanitize_image_prompt_strict, sanitize_video_prompt,
    sanitize_video_prompt_strict, ultra_safe_fallback_prompt,
};
pub use service::{ContinueOutcome, VimaxService};
pub use session::{
    SessionRecord, SessionStore, SessionSummary, read_status, write_status,
};
pub use shot::{
    COVER_FILENAME, FINAL_VIDEO_FILENAME, PACKET_FILENAME, RenderMode,
    ShotPacket, ShotPacketPatch, ShotRef, ShotReviewDecision, ShotTake,
};
pub use skills::{
    SkillSummary, compose_for_plan, create_skill, delete_skill, import_skill,
    list_skill_catalog, list_skills, pack_skill, plan_skill_ids,
    publish_skill_local, skill_playbook,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::MockBackends;

    #[test]
    fn idea_session_plans_and_renders_with_mock_backends() {
        let dir = tempfile::tempdir().expect("temp");
        let service = VimaxService::new(dir.path(), locate_ffmpeg());
        let record = service
            .create_session(CreateSession {
                workflow: WorkflowKind::Idea2Video,
                title: "Night bus".into(),
                idea: "A courier misses the last bus".into(),
                script: String::new(),
                novel_text: String::new(),
                user_requirement: String::new(),
                style: "cinematic".into(),
                aspect_ratio: "9:16".into(),
                llm_model: String::new(),
                image_model: String::new(),
                video_model: String::new(),
                resolution: "720p".into(),
                render_mode: "continuous".into(),
                auto_plan: true,
                vertical_skill_ids: Vec::new(),
                target_duration_secs: None,
                fps: 24,
            })
            .expect("create");
        let mock = MockBackends;
        let backends = PipelineBackends {
            chat: &mock,
            image: &mock,
            video: &mock,
        };
        let shots = service.plan(&record.session_id, &backends).expect("plan");
        assert_eq!(shots.len(), 2);
        if locate_ffmpeg().is_some() {
            let film = service
                .render(&record.session_id, &backends)
                .expect("render");
            assert!(flowy_core::fs::is_file(&film));
            let status = service.status(&record.session_id).expect("status");
            assert_eq!(status.status, RunStatus::Succeeded);
        }
    }

    fn locate_ffmpeg() -> Option<std::path::PathBuf> {
        if let Some(configured) = std::env::var_os("FLOWY_FFMPEG") {
            let path = std::path::PathBuf::from(configured);
            if flowy_core::fs::is_file(&path) {
                return Some(path);
            }
        }
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let candidate = dir.join(name);
                if flowy_core::fs::is_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let candidate =
                std::path::PathBuf::from(local).join("ffmpeg").join(name);
            if flowy_core::fs::is_file(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    #[test]
    fn parse_scenes_splits_episode_and_scene_codes() {
        let script =
            "第1集\n1-1 夜 内 客厅\n甲走进来。\n1-2 日 外 街道\n乙离开。";
        let scenes = crate::planning::parse_scenes(script);
        assert!(scenes.len() >= 2);
        assert!(scenes.iter().any(|scene| scene.contains("客厅")));
        assert!(scenes.iter().any(|scene| scene.contains("街道")));
    }

    #[test]
    fn novel_session_plans_with_mock_backends() {
        let dir = tempfile::tempdir().expect("temp");
        let service = VimaxService::new(dir.path(), locate_ffmpeg());
        let record = service
            .create_session(CreateSession {
                workflow: WorkflowKind::Novel2Video,
                title: "Novel bus".into(),
                idea: String::new(),
                script: String::new(),
                novel_text: "Lead waits for the last bus and boards it.".into(),
                user_requirement: String::new(),
                style: "cinematic".into(),
                aspect_ratio: "9:16".into(),
                llm_model: String::new(),
                image_model: String::new(),
                video_model: String::new(),
                resolution: "720p".into(),
                render_mode: "continuous".into(),
                auto_plan: true,
                vertical_skill_ids: Vec::new(),
                target_duration_secs: None,
                fps: 24,
            })
            .expect("create");
        let mock = MockBackends;
        let backends = PipelineBackends {
            chat: &mock,
            image: &mock,
            video: &mock,
        };
        let shots = service.plan(&record.session_id, &backends).expect("plan");
        assert!(!shots.is_empty());
    }

    #[test]
    fn canvas_archive_is_refused() {
        let err = refuse_if_canvas(std::path::Path::new("pack.nomiccanvas"))
            .expect_err("canvas");
        assert!(err.to_string().contains("canvas"));
    }

    #[test]
    fn continue_plans_when_storyboard_is_empty() {
        let dir = tempfile::tempdir().expect("temp");
        let service = VimaxService::new(dir.path(), locate_ffmpeg());
        let record = service
            .create_session(CreateSession {
                workflow: WorkflowKind::Idea2Video,
                title: "Continue".into(),
                idea: "A lantern in the rain".into(),
                script: String::new(),
                novel_text: String::new(),
                user_requirement: String::new(),
                style: "cinematic".into(),
                aspect_ratio: "9:16".into(),
                llm_model: String::new(),
                image_model: String::new(),
                video_model: String::new(),
                resolution: "720p".into(),
                render_mode: "continuous".into(),
                auto_plan: false,
                vertical_skill_ids: Vec::new(),
                target_duration_secs: None,
                fps: 24,
            })
            .expect("create");
        let mock = MockBackends;
        let backends = PipelineBackends {
            chat: &mock,
            image: &mock,
            video: &mock,
        };
        match service
            .continue_run(&record.session_id, &backends)
            .expect("continue")
        {
            ContinueOutcome::Planned(shots) => assert_eq!(shots.len(), 2),
            ContinueOutcome::Rendered(_) => panic!("expected plan"),
        }
    }
}
