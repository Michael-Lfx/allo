use flowy_manuscript::{
    DiskNotice, ManuscriptBuffer, find_all, insert_speaker, matching_speakers,
    mention_query, outline, read_lines, replace_all,
};

const EPISODE: &str = "---\nschema_version: 1\nid: ep-3k7m9q2x\n---\n\n## 雨夜重逢 {#sc-ab12cd34}\n\n地点: 旧书店\n\n@苏晚（停顿）：你还开着。\n@林远：等人。\n\n【音效：雨声渐大】\n";

#[test]
fn outline_lists_the_scene_anchor() {
    let entries = outline(EPISODE);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].title, "雨夜重逢");
    assert_eq!(entries[0].anchor.as_deref(), Some("sc-ab12cd34"));
}

#[test]
fn reading_shows_the_cue_and_the_directive() {
    let lines = read_lines(EPISODE, Some("sc-ab12cd34"));
    let text: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert!(text.contains(&"雨夜重逢"));
    assert!(text.contains(&"@苏晚（停顿）：你还开着。"));
    assert!(text.contains(&"【音效：雨声渐大】"));
}

#[test]
fn reading_hides_front_matter_when_there_are_no_scenes() {
    let source = "---\nschema_version: 1\nid: chp-skspnjjw\ntitle: 重生归来我称霸天下\n---\n\n**重生归来我称霸天下**\n";
    let lines = read_lines(source, None);
    let text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("schema_version"));
    assert!(text.contains("重生归来我称霸天下"));
}

#[test]
fn speaker_completion_inserts_a_fullwidth_cue() {
    let source = "地点: 旧书店\n@林";
    assert_eq!(mention_query(source, source.len()), Some("林"));
    let speakers = vec!["林远".to_string(), "苏晚".to_string()];
    assert_eq!(matching_speakers(&speakers, "林"), vec!["林远"]);
    let next = insert_speaker(source, source.len(), "林远").unwrap();
    assert!(next.ends_with("@林远："));
}

#[test]
fn a_dirty_buffer_keeps_both_versions() {
    let mut buffer = ManuscriptBuffer::load("甲");
    buffer.edit("乙");
    assert_eq!(buffer.apply_disk("丙"), DiskNotice::Conflict);
    assert!(buffer.shows_conflict());
    buffer.keep_mine();
    let save = buffer.save_request();
    assert!(save.overwrite);
    assert_eq!(save.text, "乙");
    assert_eq!(save.preserved.as_deref(), Some("丙"));
    assert_eq!(save.base_hash, buffer.base_hash());
}

#[test]
fn chinese_and_english_find_and_replace() {
    let text = "雨夜 rain 雨夜";
    let hits = find_all(text, "雨夜");
    assert_eq!(hits.len(), 2);
    assert_eq!(&text[hits[0].start..hits[0].end], "雨夜");
    assert_eq!(replace_all(text, "雨夜", "书店"), "书店 rain 书店");
    assert_eq!(find_all(text, ""), Vec::new());
    assert_eq!(replace_all(text, "", "x"), text);
}

#[test]
fn a_clean_buffer_reloads() {
    let mut buffer = ManuscriptBuffer::load("甲");
    assert_eq!(buffer.apply_disk("乙"), DiskNotice::Reloaded);
    assert_eq!(buffer.text(), "乙");
    assert!(!buffer.is_dirty());
    let adopted = {
        buffer.edit("丙");
        buffer.apply_disk("丁");
        buffer.adopt()
    };
    assert_eq!(adopted.as_deref(), Some("丁"));
    assert_eq!(buffer.text(), "丁");
    assert!(!buffer.is_dirty());
}
