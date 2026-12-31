//! Plan and render a short-drama session.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backends::PipelineBackends;
use crate::error::{VimaxError, VimaxResult};
use crate::planning::design_storyboard;
use crate::progress::{
    AgentMessage, PendingShotReview, RunStatus, RunStatusFile,
};
use crate::session::{SessionRecord, read_status, write_status};
use crate::shot::{
    PACKET_FILENAME, RenderMode, ShotPacket, ShotReviewDecision, ShotTake,
};

pub fn plan_session(
    record: &mut SessionRecord,
    backends: &PipelineBackends<'_>,
    cancel: &AtomicBool,
) -> VimaxResult<Vec<ShotPacket>> {
    check_cancel(cancel)?;
    let working = crate::layout::film_root(
        Path::new(&record.working_dir),
        record.workflow,
    );
    let mut status = read_status(&working)?;
    status.status = RunStatus::Planning;
    status.stage = "planning".into();
    status.message = "planning storyboard".into();
    push_message(&mut status, "assistant", "Planning storyboard");
    write_status(&working, &status)?;
    let fingerprint = plan_fingerprint(record);
    if flowy_core::fs::is_file(working.join("storyboard.json"))
        && flowy_core::fs::read_to_string(working.join("plan_fingerprint.txt"))
            .is_ok_and(|text| text.trim() == fingerprint)
        && let Ok(existing) = load_storyboard(&working)
        && !existing.is_empty()
    {
        status.status = RunStatus::Idle;
        status.stage = "storyboard".into();
        status.message = format!("{} shots planned", existing.len());
        write_status(&working, &status)?;
        return Ok(existing);
    }

    let skill_ids = crate::skills::plan_skill_ids(
        record.workflow,
        &record.vertical_skill_ids,
    );
    let overlay = crate::skills::compose_for_plan_at(
        &working,
        record.workflow,
        &skill_ids,
        &record.user_requirement,
        &record.style,
    );
    if !overlay.applied_skill_ids.is_empty() {
        flowy_core::fs::write(
            working.join("vertical_skills.txt"),
            overlay.applied_skill_ids.join("\n").as_bytes(),
        )?;
        flowy_core::fs::write(
            working.join("vertical_skill_overlay.txt"),
            overlay.user_requirement.as_bytes(),
        )?;
    }
    let style =
        crate::planning::resolve_visual_style(if overlay.style.is_empty() {
            &record.style
        } else {
            &overlay.style
        });
    let mut requirement = overlay.user_requirement;
    if let Some(target) = record.target_duration_secs.filter(|value| *value > 0)
    {
        flowy_core::fs::write(
            working.join("target_duration_secs.txt"),
            target.to_string().as_bytes(),
        )?;
        requirement = format!(
            "{requirement}\n\n[TARGET_DURATION]\nFinish the film in about {target} seconds."
        );
    }
    requirement = format!(
        "{requirement}\n\n[LANGUAGE]\n{}",
        crate::planning::language_lock(&crate::planning::source_text(record))
    );
    let novel_plan =
        if record.workflow == crate::domain::WorkflowKind::Novel2Video {
            Some(crate::novel::plan_text_artifacts(
                backends.chat,
                &working,
                record,
            )?)
        } else {
            None
        };
    let idea = if let Some(plan) = &novel_plan {
        plan.story.clone()
    } else {
        crate::planning::source_text(record)
    };
    if idea.trim().is_empty() {
        return Err(VimaxError::InvalidParams("empty brief".into()));
    }
    let mut engine = None;
    if record.workflow == crate::domain::WorkflowKind::Idea2Video
        || record.workflow == crate::domain::WorkflowKind::Script2Video
    {
        match crate::planning::develop_drama_engine(
            backends.chat,
            &idea,
            &requirement,
        ) {
            Ok(raw) => {
                flowy_core::fs::write(
                    working.join("drama_engine.json"),
                    raw.as_bytes(),
                )?;
                if let Some(parsed) = crate::drama::parse_drama_engine(&raw) {
                    requirement =
                        crate::drama::with_drama_engine(&requirement, &parsed);
                    engine = Some(parsed);
                }
            }
            Err(error)
                if record.workflow
                    == crate::domain::WorkflowKind::Script2Video =>
            {
                push_message(
                    &mut status,
                    "assistant",
                    &format!("drama engine skipped: {error}"),
                );
            }
            Err(error) => return Err(error),
        }
    }
    check_cancel(cancel)?;
    let story = if let Some(plan) = &novel_plan {
        plan.script.clone()
    } else if record.workflow == crate::domain::WorkflowKind::Script2Video
        && !record.script.trim().is_empty()
    {
        record.script.clone()
    } else {
        crate::planning::develop_story(backends.chat, &idea, &requirement)?
    };
    flowy_core::fs::write(working.join("story.txt"), story.as_bytes())?;
    flowy_core::fs::write(working.join("style.txt"), style.as_bytes())?;
    check_cancel(cancel)?;
    let cameo_hint = crate::cameo::apply_session_cameos(
        &working,
        backends.chat,
        backends.image,
        "",
    )?;
    let extract_source = format!("{story}{cameo_hint}");
    let mut characters = if let Some(plan) = &novel_plan
        && !plan.characters.trim().is_empty()
        && plan.characters.trim() != "[]"
    {
        plan.characters.clone()
    } else {
        crate::planning::extract_characters(
            backends.chat,
            &extract_source,
            &style,
        )?
    };
    if characters.trim().is_empty() {
        return Err(VimaxError::InvalidParams(
            "character extraction returned empty".into(),
        ));
    }
    if let Ok(voiced) = crate::planning::generate_voice_profiles(
        backends.chat,
        &story,
        &style,
        &characters,
    ) && !voiced.trim().is_empty()
    {
        characters =
            crate::planning::merge_voice_profiles(&characters, &voiced);
    }
    flowy_core::fs::write(
        working.join("characters.json"),
        characters.as_bytes(),
    )?;
    crate::cameo::apply_session_cameos(
        &working,
        backends.chat,
        backends.image,
        &characters,
    )?;
    check_cancel(cancel)?;
    let portraits = crate::planning::generate_portraits(
        backends.image,
        &working,
        &characters,
        &style,
    )?;
    let mut portrait_index = read_registry_strings(
        &working.join("character_portraits_registry.json"),
    );
    for path in &portraits {
        let text = path.to_string_lossy().into_owned();
        if !portrait_index.iter().any(|item| item == &text) {
            portrait_index.push(text);
        }
    }
    let _ = flowy_core::fs::write(
        working.join("character_portraits_registry.json"),
        serde_json::to_vec(&portrait_index).unwrap_or_else(|_| b"[]".to_vec()),
    );
    let script = if let Some(plan) = &novel_plan {
        plan.script.clone()
    } else if record.workflow == crate::domain::WorkflowKind::Script2Video
        && !record.script.trim().is_empty()
    {
        record.script.clone()
    } else {
        crate::planning::write_script(backends.chat, &story, &requirement)?
    };
    let mut scenes =
        if record.workflow == crate::domain::WorkflowKind::Novel2Video {
            crate::novel::scene_scripts(&working)
        } else {
            crate::planning::parse_scenes(&script)
        };
    if scenes.is_empty() {
        scenes.push(script);
    }
    scenes = crate::planning::polish_scenes(backends.chat, scenes);
    if let Some(target) = record.target_duration_secs.filter(|value| *value > 0)
    {
        let max_scenes = crate::planning::max_scenes_for_budget(target);
        scenes = crate::planning::fold_scenes_to_budget(scenes, max_scenes);
    }
    let script_text = scenes.join("\n\n");
    if record.script.trim().is_empty() {
        record.script.clone_from(&script_text);
    }
    flowy_core::fs::write(working.join("script.txt"), script_text.as_bytes())?;
    flowy_core::fs::write(
        working.join("script.json"),
        serde_json::to_vec_pretty(&scenes).unwrap_or_else(|_| b"[]".to_vec()),
    )?;
    check_cancel(cancel)?;
    let world = crate::planning::extract_world_assets(
        backends.chat,
        &script_text,
        &style,
    )?;
    flowy_core::fs::write(
        working.join("world_assets_registry.json"),
        world.as_bytes(),
    )?;
    let plates = crate::planning::generate_world_plates(
        backends.image,
        &working,
        &world,
        &style,
        &record.aspect_ratio,
    )?;
    let plate_index = plates
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let _ = flowy_core::fs::write(
        working.join("world_plates_registry.json"),
        serde_json::to_vec(&plate_index).unwrap_or_else(|_| b"[]".to_vec()),
    );
    let character_list = crate::planning::character_summary(&characters);
    check_cancel(cancel)?;
    let mut plan_record = record.clone();
    plan_record.style.clone_from(&style);
    let scene_requirement = engine.as_ref().map_or_else(
        || requirement.clone(),
        |parsed| crate::drama::with_scene_drama_engine(&requirement, parsed),
    );
    plan_record.user_requirement = scene_requirement;
    let mut shots = Vec::new();
    let mut next_idx = 1_i32;
    for (scene_index, scene) in scenes.iter().enumerate() {
        check_cancel(cancel)?;
        let scene_dir = working.join(format!("scene_{scene_index}"));
        flowy_core::fs::create_dir_all(&scene_dir)?;
        flowy_core::fs::write(scene_dir.join("script.txt"), scene.as_bytes())?;
        let _ = flowy_core::fs::write(
            scene_dir.join("characters.json"),
            characters.as_bytes(),
        );
        let mut scene_shots = design_storyboard(
            backends.chat,
            &plan_record,
            scene,
            &character_list,
        )?;
        for shot in &mut scene_shots {
            shot.idx = next_idx;
            next_idx = next_idx.saturating_add(1);
        }
        save_storyboard(&scene_dir, &scene_shots)?;
        crate::camera::write_camera_tree(
            backends.chat,
            &scene_dir,
            &scene_shots,
        )?;
        shots.extend(scene_shots);
    }
    save_storyboard(&working, &shots)?;
    crate::camera::write_camera_tree(backends.chat, &working, &shots)?;
    for shot in &shots {
        write_packet(&working, shot)?;
    }
    flowy_core::fs::write(
        working.join("plan_fingerprint.txt"),
        fingerprint.as_bytes(),
    )?;
    let poster = working.join("cover.png");
    if !crate::media::is_usable_image(&poster) {
        let refs: Vec<&Path> = portraits.iter().map(PathBuf::as_path).collect();
        let poster_prompt = format!(
            "Film poster key art, {style}, no text, no watermark, cinematic composition for: {}",
            crate::planning::source_text(record)
        );
        let _ = backends.image.generate(&poster_prompt, &refs, &poster);
    }
    status.status = RunStatus::Idle;
    status.stage = "storyboard".into();
    status.message = format!("{} shots planned", shots.len());
    let planned = status.message.clone();
    push_message(&mut status, "assistant", &planned);
    write_status(&working, &status)?;
    Ok(shots)
}

pub fn render_session(
    record: &SessionRecord,
    backends: &PipelineBackends<'_>,
    ffmpeg: Option<&Path>,
    cancel: &AtomicBool,
    review: &dyn Fn() -> Option<ShotReviewDecision>,
) -> VimaxResult<PathBuf> {
    let working = crate::layout::film_root(
        Path::new(&record.working_dir),
        record.workflow,
    );
    let mut shots = load_storyboard(&working)?;
    if shots.is_empty() {
        return Err(VimaxError::InvalidParams("plan the session first".into()));
    }
    let mut mode = RenderMode::parse(&record.render_mode);
    let mut status = read_status(&working)?;
    status.status = RunStatus::Rendering;
    status.stage = "rendering".into();
    write_status(&working, &status)?;

    let mut clips = Vec::new();
    for index in 0..shots.len() {
        check_cancel(cancel)?;
        let existing = working
            .join("shots")
            .join(shots[index].idx.to_string())
            .join("video.mp4");
        if crate::media::is_usable_video(&existing)
            || crate::media::is_usable_video(Path::new(
                &shots[index].video_path,
            ))
        {
            if shots[index].video_path.trim().is_empty() {
                shots[index].video_path =
                    existing.to_string_lossy().into_owned();
            }
            clips.push(PathBuf::from(&shots[index].video_path));
            continue;
        }
        if mode == RenderMode::ShotReview {
            status.status = RunStatus::AwaitingReview;
            status.pending_review = Some(PendingShotReview {
                shot_idx: shots[index].idx,
                video_path: String::new(),
            });
            status.message = format!("review shot {}", shots[index].idx);
            write_status(&working, &status)?;
            loop {
                check_cancel(cancel)?;
                if let Some(decision) = review() {
                    match decision {
                        ShotReviewDecision::Approve => break,
                        ShotReviewDecision::SwitchToContinuous => {
                            mode = RenderMode::Continuous;
                            break;
                        }
                        ShotReviewDecision::Stop => {
                            status.status = RunStatus::Interrupted;
                            status.message = "paused".into();
                            write_status(&working, &status)?;
                            return Err(VimaxError::Cancelled);
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            status.pending_review = None;
            status.status = RunStatus::Rendering;
            write_status(&working, &status)?;
            if let Ok(fresh) = load_packet(&working, shots[index].idx) {
                shots[index] = fresh;
            }
        }
        render_shot(
            record,
            backends,
            &working,
            &mut shots[index],
            cancel,
            ffmpeg,
        )?;
        status.credits = status.credits.saturating_add(shots[index].credits);
        clips.push(PathBuf::from(&shots[index].video_path));
        shots[index].status = "approved".into();
        save_storyboard(&working, &shots)?;
    }
    save_storyboard(&working, &shots)?;
    let scene_films =
        concat_scene_films(ffmpeg, &working, &shots, &record.aspect_ratio)?;
    let film = if scene_films.is_empty() {
        crate::media::concat_videos_on_canvas(
            ffmpeg,
            &clips,
            &working,
            &record.aspect_ratio,
        )?
    } else {
        crate::media::concat_videos_on_canvas(
            ffmpeg,
            &scene_films,
            &working,
            &record.aspect_ratio,
        )?
    };
    let _ = crate::media::write_cover(ffmpeg, &film, &working);
    let _ = crate::film::archive_live_film(&working);
    status.status = RunStatus::Succeeded;
    status.stage = "film".into();
    status.message = "film ready".into();
    push_message(&mut status, "assistant", "Film ready");
    write_status(&working, &status)?;
    Ok(film)
}

pub fn render_shot(
    record: &SessionRecord,
    backends: &PipelineBackends<'_>,
    working: &Path,
    shot: &mut ShotPacket,
    cancel: &AtomicBool,
    ffmpeg: Option<&Path>,
) -> VimaxResult<()> {
    check_cancel(cancel)?;
    let shot_dir = working.join("shots").join(shot.idx.to_string());
    flowy_core::fs::create_dir_all(&shot_dir)?;
    let video_path = shot_dir.join("video.mp4");
    crate::media::scrub_unusable_video(&video_path);
    if crate::media::is_usable_video(&video_path) {
        shot.video_path = video_path.to_string_lossy().into_owned();
        write_packet(working, shot)?;
        return Ok(());
    }
    let prompt = if shot.prompt.trim().is_empty() {
        shot.visual_desc.clone()
    } else {
        shot.prompt.clone()
    };
    let style = crate::planning::resolve_visual_style(&record.style);
    let ref_paths = shot_video_refs(working, shot, ffmpeg);
    if ref_paths.is_empty() {
        return Err(VimaxError::InvalidParams(format!(
            "Shot {}: no usable reference images (cast/env/prop) for multi-ref video",
            shot.idx
        )));
    }
    let characters =
        flowy_core::fs::read_to_string(working.join("characters.json"))
            .unwrap_or_default();
    let scene_bgm =
        flowy_core::fs::read_to_string(working.join("bgm_brief.txt"))
            .unwrap_or_default();
    let compiled = i2v_motion_prompt(&I2vPrompt {
        shot,
        prompt: &prompt,
        style: &style,
        refs: &ref_paths,
        duration_secs: shot.duration_secs,
        aspect: &record.aspect_ratio,
        characters: &characters,
        scene_bgm: &scene_bgm,
        continues: shot.idx > 1,
    });
    let sanitized = crate::prompt_safety::sanitize_video_prompt(&compiled);
    let refs: Vec<&Path> = ref_paths.iter().map(PathBuf::as_path).collect();
    let take_id = format!("v{}", shot.takes.len() + 1);
    let take_path = shot_dir.join(format!("{take_id}.mp4"));
    let submit = |prompt: &str| {
        backends.video.generate(
            prompt,
            None,
            &refs,
            shot.duration_secs,
            &take_path,
        )
    };
    if let Err(error) = submit(&sanitized) {
        let message = error.to_string();
        if crate::prompt_safety::is_sensitive_text_rejection(&message) {
            let strict =
                crate::prompt_safety::sanitize_video_prompt_strict(&compiled);
            submit(&strict)?;
        } else if crate::privacy::is_privacy_rejection(&message) {
            crate::privacy::repair_privacy_refs(
                backends.image,
                backends.chat,
                &refs,
                &message,
            )?;
            submit(&sanitized)?;
        } else {
            return Err(error);
        }
    }
    flowy_core::fs::copy(&take_path, &video_path)?;
    let last_frame = shot_dir.join("video_last_frame.png");
    let image_path = shot_dir.join("frame.jpg");
    if crate::media::extract_last_frame(ffmpeg, &video_path, &last_frame) {
        let _ = flowy_core::fs::copy(&last_frame, &image_path);
    } else if let Some(first) = ref_paths.first() {
        let _ = flowy_core::fs::copy(first, &image_path);
    }
    shot.image_path = image_path.to_string_lossy().into_owned();
    shot.video_path = video_path.to_string_lossy().into_owned();
    shot.current_take.clone_from(&take_id);
    shot.status = "rendered".into();
    shot.credits = backends.video.credits_consumed();
    shot.takes.push(ShotTake {
        id: take_id,
        video_path: shot.video_path.clone(),
        image_path: shot.image_path.clone(),
    });
    write_packet(working, shot)?;
    Ok(())
}

pub fn load_storyboard(working: &Path) -> VimaxResult<Vec<ShotPacket>> {
    let path = working.join("storyboard.json");
    if !flowy_core::fs::is_file(&path) {
        return Ok(Vec::new());
    }
    let text = flowy_core::fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&text)?)
}

pub fn save_storyboard(
    working: &Path,
    shots: &[ShotPacket],
) -> VimaxResult<()> {
    let bytes = serde_json::to_vec_pretty(shots)?;
    flowy_core::persistence::atomic_write(
        &working.join("storyboard.json"),
        &bytes,
    )?;
    Ok(())
}

pub fn write_packet(working: &Path, shot: &ShotPacket) -> VimaxResult<()> {
    let dir = working.join("shots").join(shot.idx.to_string());
    flowy_core::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec_pretty(shot)?;
    flowy_core::persistence::atomic_write(&dir.join(PACKET_FILENAME), &bytes)?;
    Ok(())
}

pub fn load_packet(working: &Path, idx: i32) -> VimaxResult<ShotPacket> {
    let path = working
        .join("shots")
        .join(idx.to_string())
        .join(PACKET_FILENAME);
    if flowy_core::fs::is_file(&path) {
        let text = flowy_core::fs::read_to_string(&path)?;
        return Ok(serde_json::from_str(&text)?);
    }
    load_storyboard(working)?
        .into_iter()
        .find(|shot| shot.idx == idx)
        .ok_or_else(|| VimaxError::InvalidParams("shot not found".into()))
}

fn read_registry_strings(path: &Path) -> Vec<String> {
    flowy_core::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn shot_video_refs(
    working: &Path,
    shot: &ShotPacket,
    ffmpeg: Option<&Path>,
) -> Vec<PathBuf> {
    let mut refs: Vec<PathBuf> = shot
        .refs
        .iter()
        .map(|item| PathBuf::from(&item.path))
        .filter(|path| crate::media::is_usable_image(path))
        .collect();
    let picture =
        format!("{} {} {}", shot.visual_desc, shot.prompt, shot.title);
    let characters =
        flowy_core::fs::read_to_string(working.join("characters.json"))
            .unwrap_or_default();
    let portraits = portrait_refs(working)
        .into_iter()
        .map(|path| crate::media::ensure_three_view_front_panel(ffmpeg, &path))
        .collect::<Vec<_>>();
    let matched: Vec<PathBuf> = portraits
        .iter()
        .filter(|path| {
            portrait_mentioned(path, &picture)
                || character_mentioned(path, &picture, &characters)
        })
        .cloned()
        .collect();
    if matched.is_empty() {
        refs.extend(
            portraits
                .into_iter()
                .filter(|path| !is_full_three_view(path))
                .chain(portrait_refs(working).into_iter().map(|path| {
                    crate::media::ensure_three_view_front_panel(ffmpeg, &path)
                })),
        );
    } else {
        refs.extend(matched);
    }
    let plates = world_refs(working);
    let env_plates: Vec<PathBuf> = plates
        .iter()
        .filter(|path| !is_prop_path(path))
        .cloned()
        .collect();
    if let Some(plate) = env_plates
        .iter()
        .find(|path| plate_mentioned(path, &picture))
        .cloned()
        .or_else(|| env_plates.first().cloned())
    {
        refs.push(plate);
    }
    for prop in plates.iter().filter(|path| is_prop_path(path)) {
        if plate_mentioned(prop, &picture) {
            refs.push(prop.clone());
        }
    }
    let mut seen = std::collections::HashSet::new();
    refs.retain(|path| seen.insert(path.clone()));
    refs.retain(|path| crate::media::is_usable_image(path));
    refs.truncate(9);
    refs
}

fn is_full_three_view(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            (lower.contains("three_view") || lower.contains("three-view"))
                && !lower.contains("video_front")
        })
}

fn is_prop_path(path: &Path) -> bool {
    path.to_string_lossy().to_ascii_lowercase().contains("prop")
}

fn character_mentioned(path: &Path, picture: &str, characters: &str) -> bool {
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    crate::planning::parse_characters(characters)
        .into_iter()
        .any(|character| {
            let ident = if character.identifier_in_scene.trim().is_empty() {
                character.name
            } else {
                character.identifier_in_scene
            };
            if ident.trim().is_empty() || !picture.contains(ident.trim()) {
                return false;
            }
            let safe = ident
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
                .collect::<String>()
                .to_ascii_lowercase();
            stem.contains(&safe) || picture.contains(&ident)
        })
}

fn portrait_mentioned(path: &Path, picture: &str) -> bool {
    path.file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|stem| {
            let needle = stem.replace('-', " ");
            picture
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase())
                || picture.contains(stem)
        })
}

fn plate_mentioned(path: &Path, picture: &str) -> bool {
    path.file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|stem| picture.contains(stem))
}

struct I2vPrompt<'a> {
    shot: &'a ShotPacket,
    prompt: &'a str,
    style: &'a str,
    refs: &'a [PathBuf],
    duration_secs: u32,
    aspect: &'a str,
    characters: &'a str,
    scene_bgm: &'a str,
    continues: bool,
}

fn i2v_motion_prompt(input: &I2vPrompt<'_>) -> String {
    let shot = input.shot;
    let prompt = input.prompt;
    let style = input.style;
    let refs = input.refs;
    let duration_secs = input.duration_secs;
    let aspect = input.aspect;
    let characters = input.characters;
    let scene_bgm = input.scene_bgm;
    let continues = input.continues;
    let blob = format!("{prompt} {}", shot.audio_desc);
    let cjk = blob
        .chars()
        .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch));
    let roster = crate::planning::parse_characters(characters);
    let identities: Vec<String> = roster
        .iter()
        .map(|character| {
            if character.identifier_in_scene.trim().is_empty() {
                character.name.clone()
            } else {
                character.identifier_in_scene.clone()
            }
        })
        .filter(|name| !name.trim().is_empty())
        .collect();
    let has_identity_refs = refs.iter().any(|path| {
        let text = path.to_string_lossy().to_ascii_lowercase();
        text.contains("portrait")
            || text.contains("cameo")
            || text.contains("three_view")
            || text.contains("video_front")
    });
    let dialogue = spoken_line(&shot.audio_desc);
    let mut parts = Vec::new();
    parts.push(constraint_line(cjk, duration_secs, aspect, style));
    let mut bindings = Vec::new();
    for (index, path) in refs.iter().enumerate() {
        let role = video_ref_role(path, prompt, characters, cjk);
        bindings.push(format!("@Image{} {role}", index + 1));
    }
    if !bindings.is_empty() {
        parts.push(bindings.join(if cjk { "。" } else { ". " }));
    }
    if has_identity_refs || identities.len() >= 2 {
        parts.push(if cjk {
            "每个角色只有一具身体，不要复制分身。".into()
        } else {
            "Each character has one body; do not duplicate anyone.".into()
        });
    }
    if !dialogue.is_empty() {
        parts.push(if cjk {
            "音色由文字锁定：每个说话人按声线描述开口，同一角色在每条视频里保持同一音色。".into()
        } else {
            "Voice is locked in text: each speaker keeps the described voice, and the same timbre in every clip.".into()
        });
        let lock = voice_lock_clause(&roster, cjk);
        if !lock.is_empty() {
            parts.push(lock);
        }
    }
    if continues {
        parts.push(if cjk {
            "本条从自己的站位开场，不要复刻上一镜结束姿势。".into()
        } else {
            "Open from this shot's own blocking; do not copy the previous ending pose.".into()
        });
    }
    let on_camera: Vec<&str> = identities
        .iter()
        .filter(|name| prompt.contains(name.as_str()))
        .map(String::as_str)
        .collect();
    if !on_camera.is_empty() {
        parts.push(if cjk {
            format!("出场：{}。", on_camera.join("、"))
        } else {
            format!("On camera: {}.", on_camera.join(", "))
        });
    }
    parts.push(if cjk {
        format!("画面：{prompt}")
    } else {
        format!("Scene: {prompt}")
    });
    if !dialogue.is_empty() {
        parts.push(if cjk {
            format!("台词：{{{dialogue}}}")
        } else {
            format!("Line: {{{dialogue}}}")
        });
    }
    let mut sfx = shot.audio_desc.trim().to_string();
    if !scene_bgm.trim().is_empty() && !sfx.contains(scene_bgm.trim()) {
        if sfx.is_empty() {
            sfx = format!("({})", scene_bgm.trim());
        } else {
            sfx = format!("{sfx} ({})", scene_bgm.trim());
        }
    }
    if !sfx.is_empty() {
        parts.push(if cjk {
            format!("音效：{sfx}")
        } else {
            format!("SFX: {sfx}")
        });
    }
    parts.join("\n")
}

fn constraint_line(
    cjk: bool,
    duration_secs: u32,
    aspect: &str,
    style: &str,
) -> String {
    let mut bits = Vec::new();
    bits.push(if cjk {
        "画面无任何字幕。".to_string()
    } else {
        "No on-screen subtitles.".to_string()
    });
    if !aspect.trim().is_empty() {
        let portrait = matches!(aspect.trim(), "9:16" | "3:4");
        bits.push(if cjk {
            if portrait {
                format!("{aspect}，主体完整入画。")
            } else {
                format!("{aspect}。")
            }
        } else if portrait {
            format!("{aspect}, keep the full subject in frame.")
        } else {
            format!("{aspect}.")
        });
    }
    bits.push(if cjk {
        format!("约{duration_secs}秒。")
    } else {
        format!("About {duration_secs}s.")
    });
    if !style.trim().is_empty() {
        bits.push(format!("{style}."));
    }
    bits.join(" ")
}

fn spoken_line(audio: &str) -> String {
    let trimmed = audio.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(start) = trimmed.find('{')
        && let Some(end) = trimmed.rfind('}')
        && end > start
    {
        return trimmed[start + 1..end].trim().to_string();
    }
    if trimmed.contains('：') || trimmed.contains(':') || trimmed.contains('说')
    {
        return trimmed.to_string();
    }
    String::new()
}

fn voice_lock_clause(
    roster: &[crate::planning::CharacterDraft],
    cjk: bool,
) -> String {
    let bits: Vec<String> = roster
        .iter()
        .filter_map(|character| {
            let name = if character.identifier_in_scene.trim().is_empty() {
                character.name.trim()
            } else {
                character.identifier_in_scene.trim()
            };
            let voice = match &character.voice_profile {
                serde_json::Value::String(text) => text.trim().to_string(),
                serde_json::Value::Object(map) => map
                    .get("timbre")
                    .or_else(|| map.get("summary"))
                    .or_else(|| map.get("caption"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                _ => String::new(),
            };
            if name.is_empty() || voice.is_empty() {
                None
            } else if cjk {
                Some(format!("{name}：{voice}"))
            } else {
                Some(format!("{name}: {voice}"))
            }
        })
        .take(4)
        .collect();
    bits.join(if cjk { "；" } else { "; " })
}

fn video_ref_role(
    path: &Path,
    prompt: &str,
    characters: &str,
    cjk: bool,
) -> String {
    let text = path.to_string_lossy().to_ascii_lowercase();
    if text.contains("last_frame") {
        return if cjk {
            "上一镜结束画面，不要复刻姿势".into()
        } else {
            "previous ending still, do not copy its pose".into()
        };
    }
    if text.contains("portrait")
        || text.contains("cameo")
        || text.contains("three_view")
        || text.contains("video_front")
    {
        let who = crate::planning::parse_characters(characters)
            .into_iter()
            .find(|character| {
                let ident = if character.identifier_in_scene.trim().is_empty() {
                    character.name.as_str()
                } else {
                    character.identifier_in_scene.as_str()
                };
                prompt.contains(ident)
                    || path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .is_some_and(|stem| {
                            stem.to_ascii_lowercase().contains(
                                &ident
                                    .chars()
                                    .map(|ch| {
                                        if ch.is_ascii_alphanumeric() {
                                            ch
                                        } else {
                                            '-'
                                        }
                                    })
                                    .collect::<String>()
                                    .to_ascii_lowercase(),
                            )
                        })
            })
            .map_or_else(
                || {
                    path.file_stem()
                        .and_then(|value| value.to_str())
                        .unwrap_or(if cjk { "角色" } else { "cast" })
                        .to_string()
                },
                |character| {
                    if character.identifier_in_scene.trim().is_empty() {
                        character.name
                    } else {
                        character.identifier_in_scene
                    }
                },
            );
        return if cjk {
            format!("<{who}> 身份")
        } else {
            format!("<{who}> identity")
        };
    }
    if text.contains("prop") {
        let who = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or(if cjk { "道具" } else { "prop" });
        return if cjk {
            format!("<{who}> 道具")
        } else {
            format!("<{who}> prop")
        };
    }
    if text.contains("world") || text.contains("plate") || text.contains("env")
    {
        return if cjk {
            "这间房的环境板，按本条站位把人放进去".into()
        } else {
            "room plate; place people from this shot's blocking".into()
        };
    }
    path.file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("ref")
        .to_string()
}

fn portrait_refs(working: &Path) -> Vec<PathBuf> {
    let mut paths =
        registry_paths(&working.join("character_portraits_registry.json"));
    if paths.is_empty() {
        paths = scan_images(&working.join("character_portraits"));
    }
    paths
}

fn world_refs(working: &Path) -> Vec<PathBuf> {
    let mut paths = registry_paths(&working.join("world_plates_registry.json"));
    if paths.is_empty() {
        paths = scan_images(&working.join("world_assets"));
        paths.extend(scan_images(&working.join("world_assets").join("props")));
    }
    paths
}

fn registry_paths(path: &Path) -> Vec<PathBuf> {
    let Ok(text) = flowy_core::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&text)
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .filter(|item| crate::media::is_usable_image(item))
        .collect()
}

fn scan_images(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| crate::media::is_usable_image(path))
        .collect();
    paths.sort();
    paths
}

fn plan_fingerprint(record: &SessionRecord) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{:?}|{}|{}|{}|{}|{}",
        record.idea,
        record.script,
        record.novel_text,
        record.style,
        record.user_requirement,
        record.aspect_ratio,
        record.vertical_skill_ids,
        record.workflow.as_str(),
        record.llm_model,
        record.image_model,
        record.video_model,
        record.target_duration_secs.unwrap_or(0)
    )
}

fn concat_scene_films(
    ffmpeg: Option<&Path>,
    working: &Path,
    shots: &[ShotPacket],
    aspect: &str,
) -> VimaxResult<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    if let Ok(entries) = flowy_core::fs::read_dir(working) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with("scene_")
                && flowy_core::fs::is_file(entry.path().join("storyboard.json"))
            {
                dirs.push(entry.path());
            }
        }
    }
    dirs.sort();
    if dirs.is_empty() {
        return Ok(Vec::new());
    }
    let mut films = Vec::new();
    for dir in dirs {
        let scene_shots = load_storyboard(&dir)?;
        let mut clips = Vec::new();
        for scene_shot in scene_shots {
            if let Some(shot) =
                shots.iter().find(|item| item.idx == scene_shot.idx)
                && crate::media::is_usable_video(Path::new(&shot.video_path))
            {
                clips.push(PathBuf::from(&shot.video_path));
            }
        }
        if clips.is_empty() {
            continue;
        }
        let film = crate::media::concat_videos_on_canvas(
            ffmpeg, &clips, &dir, aspect,
        )?;
        films.push(film);
    }
    Ok(films)
}

fn check_cancel(cancel: &AtomicBool) -> VimaxResult<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(VimaxError::Cancelled)
    } else {
        Ok(())
    }
}

fn push_message(status: &mut RunStatusFile, role: &str, text: &str) {
    status.messages.push(AgentMessage {
        role: role.into(),
        text: text.into(),
    });
}
