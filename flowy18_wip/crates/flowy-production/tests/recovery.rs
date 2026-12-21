use flowy_production::{
    MentionSlot, ProductionStore, ProjectRow, SegmentDraft, TaskFault,
    TaskStage, apply_video_prompts, bind_mentions, character_names,
    bible_field, draft_segments, image_prompt, import_legacy_json,
    is_placeholder_screenplay, json_object, parse_board, parse_cast,
    reference_prompt, save_board, save_cast, save_cast_kind, screenplay_text,
    script_blocks_extract, stored_picture, visual_notes, write_picture,
};

#[expect(clippy::expect_used, reason = "test helper opens an in-memory studio")]
fn memory() -> ProductionStore {
    ProductionStore::open_memory(std::path::Path::new("作品"))
        .expect("memory store")
}

#[test]
fn crash_during_submit_does_not_resubmit() {
    let store = memory();
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01-rain.md")
        .expect("episode");
    let segment = store
        .insert_segment(&SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨巷",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚走进雨巷。",
            atmosphere: "夜",
            video_prompt: "rain alley",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    let task = store
        .enqueue_payload(
            "video",
            Some(&episode),
            Some(&segment),
            None,
            r#"{"prompt":"rain alley"}"#,
            false,
        )
        .expect("queue");
    store.mark_submitting(&task).expect("submit");
    store.reconcile().expect("crash");
    let row = store.task(&task).expect("task");
    assert_eq!(row.stage, TaskStage::Failed);
    assert_eq!(row.fault, Some(TaskFault::SubmissionUnknown));
    let again = store.enqueue_payload(
        "video",
        Some(&episode),
        Some(&segment),
        None,
        r#"{"prompt":"rain alley"}"#,
        false,
    );
    assert!(again.is_err());
    let forced = store
        .enqueue_payload(
            "video",
            Some(&episode),
            Some(&segment),
            None,
            r#"{"prompt":"rain alley"}"#,
            true,
        )
        .expect("explicit resubmit");
    assert_ne!(forced, task);
}

#[test]
fn retry_and_cancel_clear_finished_task_rows() {
    let store = memory();
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01-rain.md")
        .expect("episode");
    let segment = store
        .insert_segment(&SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨巷",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚走进雨巷。",
            atmosphere: "夜",
            video_prompt: "rain alley",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    let first = store
        .enqueue_payload(
            "video",
            Some(&episode),
            Some(&segment),
            None,
            r#"{"prompt":"rain alley"}"#,
            false,
        )
        .expect("queue");
    store
        .fail_task(&first, TaskFault::GenerationFailed, "HTTP 500: busy")
        .expect("fail");
    assert_eq!(store.open_tasks().expect("open").len(), 1);
    let second = store
        .enqueue_payload(
            "video",
            Some(&episode),
            Some(&segment),
            None,
            r#"{"prompt":"rain alley again"}"#,
            true,
        )
        .expect("retry");
    let open = store.open_tasks().expect("after retry");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, second);
    store
        .fail_task(&second, TaskFault::Interrupted, "cancelled")
        .expect("cancel");
    assert_eq!(store.open_tasks().expect("after cancel").len(), 0);
}

#[test]
fn upstream_id_stays_pollable_after_reopen() {
    let root =
        std::env::temp_dir().join(format!("flowy-production-{}", uuid_token()));
    let db = root.join("studio.sqlite");
    let task_id = {
        let store = ProductionStore::open(&db, &root).expect("open");
        let episode = store
            .ensure_episode(1, "第一集", "剧本/ep01.md")
            .expect("ep");
        let task = store
            .enqueue_payload(
                "video",
                Some(&episode),
                None,
                None,
                r#"{"prompt":"keep"}"#,
                false,
            )
            .expect("queue");
        store.mark_submitting(&task).expect("submit");
        store.note_upstream(&task, 88).expect("id");
        task
    };
    let store = ProductionStore::open(&db, &root).expect("reopen");
    let row = store.task(&task_id).expect("task");
    assert_eq!(row.stage, TaskStage::Polling);
    assert_eq!(row.upstream_id, Some(88));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn extract_and_mentions_are_stable() {
    let source = "\
## 雨夜 {#sc-01234567}

地点：雨巷

林晚走进巷子。
@林晚：谁在那里？
";
    let drafted = draft_segments(source);
    assert_eq!(drafted.len(), 1);
    assert_eq!(drafted[0].scene_name.as_deref(), Some("雨巷"));
    assert_eq!(drafted[0].character_names, vec!["林晚".to_string()]);
    let bound = bind_mentions(
        "@林晚 walks",
        &[MentionSlot {
            name: "林晚".to_string(),
            ordinal: 1,
        }],
    );
    assert_eq!(bound, "@image1 林晚 walks");
    let prompt = reference_prompt("character", "林晚", "black coat", "ink");
    assert!(prompt.contains("character sheet"));
    assert!(!prompt.contains("ghibli"));
}

#[test]
fn legacy_url_is_a_delivery_failure() {
    let store = memory();
    store
        .save_project(&ProjectRow {
            opus_id: "opus-1".to_string(),
            title: "雨".to_string(),
            aspect_ratio: "9:16".to_string(),
            style_id: "ink".to_string(),
            status: "draft".to_string(),
        })
        .expect("project");
    let imported = import_legacy_json(
        &store,
        r#"{"clips":[{"id":"clp-1","prompt":"rain","video_url":"https://cdn.example/a.mp4"}]}"#,
    )
    .expect("import");
    assert_eq!(imported.segments, 1);
    assert_eq!(imported.remote_only, 1);
    let tasks = store.open_tasks().expect("tasks");
    assert_eq!(tasks[0].fault, Some(TaskFault::DeliveryFailed));
    assert!(
        tasks[0]
            .result_url
            .as_deref()
            .unwrap_or("")
            .starts_with("https://")
    );
    store.requeue_download(&tasks[0].id).expect("recover");
    assert_eq!(
        store.task(&tasks[0].id).expect("row").stage,
        TaskStage::Downloading
    );
}

#[test]
fn aspect_ratio_stays_after_a_later_save() {
    let store = memory();
    store
        .save_project(&ProjectRow {
            opus_id: "opus-1".to_string(),
            title: "雨".to_string(),
            aspect_ratio: "9:16".to_string(),
            style_id: "ink".to_string(),
            status: "draft".to_string(),
        })
        .expect("create");
    store
        .save_project(&ProjectRow {
            opus_id: "opus-1".to_string(),
            title: "雨夜".to_string(),
            aspect_ratio: "16:9".to_string(),
            style_id: "night".to_string(),
            status: "active".to_string(),
        })
        .expect("update");
    let project = store.project().expect("read").expect("row");
    assert_eq!(project.aspect_ratio, "9:16");
    assert_eq!(project.title, "雨夜");
    assert_eq!(project.style_id, "night");
}

#[test]
fn opening_adopts_chapters_and_skips_the_blank_draft() {
    let root =
        std::env::temp_dir().join(format!("flowy-adopt-{}", uuid_token()));
    let novel_dir = root.join("小说");
    let script_dir = root.join("剧本");
    std::fs::create_dir_all(&novel_dir).expect("novel dir");
    std::fs::create_dir_all(&script_dir).expect("script dir");
    let chapter = "\
---
schema_version: 1
id: chp-6533k0n5
title: \"第一章 雨夜\"
---

雨砸在铁皮棚顶。
";
    std::fs::write(novel_dir.join("02-第一章 雨夜.md"), chapter)
        .expect("chapter");
    let blank = "## 开场 {#sc-01234567}\n\n地点：未命名\n\n";
    assert!(is_placeholder_screenplay(blank));
    std::fs::write(script_dir.join("ep01-draft.md"), blank).expect("blank");
    std::fs::write(
        script_dir.join("ep02-rain.md"),
        "## 雨夜 {#sc-76543210}\n\n地点：雨巷\n\n林晚走进巷子。\n",
    )
    .expect("screenplay");
    let store = ProductionStore::open(&root.join("studio.sqlite"), &root)
        .expect("open");
    assert_eq!(store.adopt_manuscripts().expect("adopt"), 2);
    assert_eq!(store.adopt_manuscripts().expect("again"), 0);
    let episodes = store.episodes().expect("episodes");
    assert_eq!(episodes.len(), 2);
    assert_eq!(episodes[0].title, "第一章 雨夜");
    assert_eq!(episodes[0].script_rel, "小说/02-第一章 雨夜.md");
    assert_eq!(
        episodes[0].source_rel.as_deref(),
        Some("小说/02-第一章 雨夜.md")
    );
    assert_eq!(episodes[1].title, "雨夜");
    assert_eq!(episodes[1].script_rel, "剧本/ep02-rain.md");
    let drafted = draft_segments(chapter);
    assert_eq!(drafted.len(), 1);
    assert!(drafted[0].description.contains("雨砸在铁皮棚顶"));
    assert!(!drafted[0].description.contains("schema_version"));
    assert!(!script_blocks_extract(chapter));
    drop(store);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cast_names_keep_people_and_drop_speech_fragments() {
    let chapter = "\
父亲苏敬之抱着酒坛。嫡兄苏承业带着家丁。
管家周福把粥放下。青州牧韩彻要清丈田亩。
是扫院子的阿棠，手里有一张油纸。
柳氏在旁边。柳氏的文书已经写好。
苏敬堂问：「你签不签。」
苏牧问：「玉呢。」
城里人还不知道米价。内库的人知道。有人等着您说。
他极轻地说了一句。苏承业随即大声道：「我接。」
我当着祖宗说出来。
父亲苏敬之。
";
    let names = character_names(chapter);
    for person in [
        "苏敬之",
        "苏承业",
        "周福",
        "韩彻",
        "阿棠",
        "柳氏",
        "苏敬堂",
        "苏牧",
    ] {
        assert!(
            names.iter().any(|name| name == person),
            "{person} missing in {names:?}"
        );
    }
    for fragment in [
        "极轻地",
        "随即大声",
        "祖宗",
        "人还不知",
        "您知",
        "人等着您",
        "库的人知",
    ] {
        assert!(
            names.iter().all(|name| name != fragment),
            "{fragment} extracted from {names:?}"
        );
    }
}

#[test]
fn rejected_character_fragments_are_removed_on_the_next_extract() {
    let store = memory();
    store
        .upsert_bible("character", "极轻地", "设定集/角色/极轻地.md")
        .expect("fragment");
    store
        .upsert_bible("character", "苏牧", "设定集/角色/苏牧.md")
        .expect("person");
    assert_eq!(store.discard_rejected_characters().expect("discard"), 1);
    let names: Vec<String> = store
        .assets()
        .expect("assets")
        .into_iter()
        .map(|asset| asset.name)
        .collect();
    assert_eq!(names, vec!["苏牧".to_string()]);
}

#[test]
fn semantic_cast_writes_cards_and_a_timed_board() {
    let raw = r#"{
        "characters": [
            {"name": "苏牧（庶子）", "role": "主角", "appearance": "十六岁，瘦", "styling": "短衣", "stylings": [{"name": "战损", "styling": "衣襟裂开"}]},
            {"name": "苏牧", "appearance": ""}
        ],
        "scenes": [{"location": "祠堂", "time": "白天", "prompt": "长案与牌位", "lighting": "香烟"}],
        "props": [
            {"name": "青玉", "type": "信物", "description": "四字刻纹"},
            {"name": "木盆", "type": "日常", "description": "空木"},
            {"name": "油纸", "type": "文件", "description": "沾泥"},
            {"name": "斧", "type": "武器", "description": "旧斧"}
        ]
    }"#;
    let sheet = parse_cast(&json_object(raw).expect("cast json"));
    assert_eq!(sheet.people.len(), 1);
    assert_eq!(sheet.people[0].name, "苏牧");
    assert_eq!(sheet.people[0].styling, "短衣");
    assert_eq!(sheet.props.len(), 3);
    assert!(screenplay_text("太短").is_none());
    let root =
        std::env::temp_dir().join(format!("flowy-cast-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp");
    let store = ProductionStore::open_memory(&root).expect("store");
    store
        .upsert_bible("character", "极轻地", "设定集/角色/极轻地.md")
        .expect("fragment");
    save_cast(&store, &sheet).expect("save");
    let names: Vec<String> = store
        .assets()
        .expect("assets")
        .into_iter()
        .map(|asset| asset.name)
        .collect();
    assert!(names.iter().any(|name| name == "苏牧"));
    assert!(names.iter().all(|name| name != "极轻地"));
    assert!(names.iter().any(|name| name.contains("祠堂")));
    let card = store.read_rel("设定集/角色/苏牧.md").expect("card");
    let text = String::from_utf8(card).expect("utf8");
    assert!(visual_notes(&text).contains("十六岁"));
    assert!(text.contains("战损"));
    assert!(!visual_notes(&text).contains("战损"));
    let pictured = write_picture(&text, "正面特写，短衣，瘦。");
    assert_eq!(
        stored_picture(&pictured).as_deref(),
        Some("正面特写，短衣，瘦。")
    );
    assert!(
        image_prompt("character", "苏牧", &pictured, "ink")
            .contains("正面特写")
    );
    let mut board = parse_board(
        &json_object(
            r#"{"segments":[{"title":"堂审","description":"【镜头1】苏牧站着","atmosphere":"冷","video_prompt":"0-3秒：@苏牧","duration":9,"scene":"祠堂","characters":["苏牧"],"props":["青玉"]}]}"#,
        )
        .expect("board json"),
    );
    apply_video_prompts(
        &mut board,
        &json_object(
            r#"{"prompts":[{"number":1,"video_prompt":"0-3秒：@苏牧 抬头"}]}"#,
        )
        .expect("prompt json"),
    );
    assert!(board[0].video_prompt.contains("抬头"));
    let episode = store.ensure_episode(1, "一", "小说/a.md").expect("episode");
    save_board(&store, &episode, &board).expect("board");
    let segments = store.segments(&episode).expect("segments");
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].duration_secs, 9);
    assert!(segments[0].video_prompt.contains("@苏牧"));
    assert!(segments[0].scene_bible_id.is_some());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn novel_prose_splits_into_connected_shots() {
    let room = long_paragraph("苏牧说：「我没死。」");
    let alley = long_paragraph("雨还在下。");
    let chapter = format!(
        "---\nschema_version: 1\nid: chp-1\ntitle: \"第一章\"\n---\n\n地点：柴房\n\n{room}\n\n地点：雨巷\n\n{alley}\n\n林晚问：「谁。」\n"
    );
    let drafted = draft_segments(&chapter);
    assert_eq!(drafted.len(), 3);
    assert_eq!(drafted[0].scene_name.as_deref(), Some("柴房"));
    assert!(!drafted[0].continues);
    assert_eq!(drafted[0].character_names, ["苏牧"]);
    assert!(!drafted[0].description.contains("schema_version"));
    assert_eq!(drafted[1].scene_name.as_deref(), Some("雨巷"));
    assert!(!drafted[1].continues);
    assert!(drafted[2].continues);
    assert_eq!(drafted[2].character_names, ["林晚"]);
    assert!(!script_blocks_extract(&chapter));
}

#[test]
fn screenplay_continues_only_inside_the_same_place() {
    let source = "\
## 柴房 {#sc-11111111}

地点：柴房

苏牧推开门。

## 同一间 {#sc-22222222}

地点：柴房

他坐下。

## 雨巷 {#sc-33333333}

地点：雨巷

林晚走进巷子。
";
    let drafted = draft_segments(source);
    assert_eq!(drafted.len(), 3);
    assert!(!drafted[0].continues);
    assert!(drafted[1].continues);
    assert_eq!(drafted[1].scene_name.as_deref(), Some("柴房"));
    assert!(!drafted[2].continues);
    assert_eq!(drafted[2].scene_name.as_deref(), Some("雨巷"));
}

fn long_paragraph(seed: &str) -> String {
    let mut text = seed.to_string();
    while text.chars().count() <= 180 {
        text.push_str("雨还在下。");
    }
    text
}

fn uuid_token() -> String {
    format!("{:?}", std::time::SystemTime::now())
        .chars()
        .filter(char::is_ascii_digit)
        .collect()
}

#[test]
fn shot_bind_unbind_and_prompt_update() {
    let store = memory();
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01-rain.md")
        .expect("episode");
    let character = store
        .upsert_bible("character", "林晚", "设定集/角色/林晚.md")
        .expect("character");
    let scene = store
        .upsert_bible("scene", "雨巷", "设定集/地点/雨巷.md")
        .expect("scene");
    let segment = store
        .insert_segment(&SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨巷",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚走进雨巷。",
            atmosphere: "夜",
            video_prompt: "rain alley",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    store
        .bind_segment(&segment, &character, "character")
        .expect("bind character");
    store
        .bind_segment(&segment, &scene, "scene")
        .expect("bind scene");
    store
        .set_scene_bible_id(&segment, Some(&scene))
        .expect("scene id");
    let rows = store.bind_rows(&segment).expect("rows");
    assert_eq!(rows.len(), 2);
    store
        .unbind_segment(&segment, &character)
        .expect("unbind character");
    store.unbind_kind(&segment, "scene").expect("unbind scene");
    store
        .set_scene_bible_id(&segment, None)
        .expect("clear scene");
    store
        .update_video_prompt(&segment, "@林晚 走进雨巷")
        .expect("prompt");
    let shot = store.segment(&segment).expect("shot");
    assert_eq!(shot.video_prompt, "@林晚 走进雨巷");
    assert_eq!(shot.scene_bible_id, None);
    assert_eq!(store.bind_rows(&segment).expect("cleared").len(), 0);
}

#[test]
fn styling_voice_snapshot_and_source_round_trip() {
    let store = memory();
    let episode = store
        .ensure_episode(1, "第一集", "剧本/ep01-rain.md")
        .expect("episode");
    store
        .point_source(&episode, "剧本/ep01-raw.md")
        .expect("source");
    let character = store
        .upsert_bible("character", "林晚", "设定集/角色/林晚.md")
        .expect("character");
    let styling = store
        .upsert_styling(&character, "雨夜风衣", "米色风衣，湿发")
        .expect("styling");
    store
        .record_voice(&character, "素材/voice/linwan.wav")
        .expect("voice");
    let voices = store.voices().expect("voices");
    assert_eq!(voices.len(), 1);
    assert_eq!(voices[0].bible_id, character);
    let cards = store.stylings(&character).expect("stylings");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].name, "雨夜风衣");
    let segment = store
        .insert_segment(&SegmentDraft {
            episode_id: &episode,
            number: 1,
            title: "雨巷",
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: "林晚走进雨巷。",
            atmosphere: "夜",
            video_prompt: "rain alley",
            duration_secs: 8,
            scene_bible_id: None,
            join_mode: "independent",
        })
        .expect("segment");
    store
        .set_shot_styling(&segment, &character, Some(&styling))
        .expect("shot styling");
    assert_eq!(
        store.shot_stylings(&segment).expect("picks"),
        vec![(character.clone(), styling.clone())]
    );
    store
        .update_duration(&segment, 12)
        .expect("duration");
    store
        .update_shot_text(&segment, "林晚停步。", "雨", "@林晚")
        .expect("shot text");
    let shot = store.segment(&segment).expect("shot");
    assert_eq!(shot.duration_secs, 12);
    assert_eq!(shot.video_prompt, "@林晚");
    store
        .save_snapshot(&episode, "script", "原文")
        .expect("snapshot");
    let snaps = store.snapshots(&episode, "script").expect("list");
    assert_eq!(snaps.len(), 1);
    assert_eq!(store.snapshot(&snaps[0].id).expect("one").payload, "原文");
    store.clear_voice(&character).expect("clear voice");
    assert_eq!(store.voices().expect("empty voices").len(), 0);
    store.delete_styling(&styling).expect("delete styling");
    assert_eq!(store.stylings(&character).expect("gone").len(), 0);
    let first = store
        .add_take(&segment, "成片/a.mp4", None, None, 0, true)
        .expect("primary take");
    let second = store
        .add_take(&segment, "成片/b.mp4", None, None, 0, false)
        .expect("alt take");
    store.delete_take(&second).expect("delete alt");
    assert_eq!(store.takes(&segment).expect("takes").len(), 1);
    assert!(store.delete_take(&first).is_err());
}

#[test]
fn empty_prop_extract_keeps_existing_cast() {
    let store = memory();
    store
        .upsert_bible("character", "林晚", "设定集/角色/林晚.md")
        .expect("character");
    let sheet = parse_cast(&json_object(
        r#"{"characters":[],"scenes":[],"props":[]}"#,
    ).expect("json"));
    assert_eq!(
        save_cast_kind(&store, &sheet, "props").expect("props"),
        0
    );
    assert_eq!(store.assets().expect("assets").len(), 1);
    assert_eq!(
        bible_field("# 林晚\n\n样貌：短发\n\n妆造：风衣\n", "妆造"),
        "风衣"
    );
}
