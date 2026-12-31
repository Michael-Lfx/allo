//! Typed short-drama IR ported from Flowy 1.7.7 `nomi-vimax::drama`.
//! Planning validates the engine BEFORE any image or video model spends credits.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

pub const MIN_ENGINE_BEATS: usize = 4;
pub const MAX_ENGINE_BEATS: usize = 8;

/// Dramatic skeleton of the whole film, persisted as `drama_engine.json`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DramaEngine {
    #[serde(default)]
    pub protagonist: String,
    #[serde(default)]
    pub want: String,
    #[serde(default)]
    pub obstacle: String,
    #[serde(default)]
    pub stakes: String,
    #[serde(default)]
    pub status_start: String,
    #[serde(default)]
    pub status_end: String,
    #[serde(default)]
    pub reversal: String,
    #[serde(default)]
    pub visual_motif: String,
    #[serde(default)]
    pub beats: Vec<DramaBeat>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DramaBeat {
    #[serde(default)]
    pub role: BeatRole,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub advance: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum BeatRole {
    #[default]
    Hook,
    Incite,
    Escalate,
    Turn,
    Payoff,
    Button,
}

impl BeatRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hook => "hook",
            Self::Incite => "incite",
            Self::Escalate => "escalate",
            Self::Turn => "turn",
            Self::Payoff => "payoff",
            Self::Button => "button",
        }
    }
}

const ABSTRACT_EMOTIONS: &[&str] = &[
    "伤心",
    "难过",
    "悲伤",
    "悲痛",
    "痛苦",
    "心痛",
    "心碎",
    "开心",
    "高兴",
    "快乐",
    "喜悦",
    "愤怒",
    "生气",
    "恼怒",
    "紧张",
    "焦虑",
    "不安",
    "害怕",
    "恐惧",
    "恐慌",
    "心动",
    "感动",
    "绝望",
    "震惊",
    "惊讶",
    "尴尬",
    "委屈",
    "失望",
    "愧疚",
    "内疚",
    "嫉妒",
    "羡慕",
    "sad",
    "angry",
    "furious",
    "nervous",
    "anxious",
    "afraid",
    "scared",
    "terrified",
    "heartbroken",
    "ashamed",
    "jealous",
    "desperate",
];

const PHYSICAL_ANCHORS: &[&str] = &[
    "手", "拳", "指", "掌", "眼", "目光", "泪", "眉", "嘴", "唇", "牙", "咬",
    "肩", "背", "膝", "腿", "脚", "脸", "颊", "额", "喉", "颤", "抖", "攥",
    "抿", "瞪", "盯", "眨", "皱", "僵", "缩", "退", "转身", "起身", "俯身",
    "冲", "摔", "砸", "推", "抓", "拍", "捏", "踩", "跪", "撞", "甩", "拽",
    "哽咽", "深吸", "呼吸", "停顿", "clench", "tremble", "slam", "grab",
    "fist", "eyes", "tear", "jaw", "shoulder", "freeze", "step", "turn",
    "breath", "stare", "bite", "grip", "flinch",
];

/// Parse a drama-engine JSON object from an LLM reply.
#[must_use]
pub fn parse_drama_engine(raw: &str) -> Option<DramaEngine> {
    let json = extract_json_object(raw)?;
    serde_json::from_str(json).ok()
}

/// Structural + show-don't-tell lint. Empty result means the engine is dense
/// enough to build a film on.
#[must_use]
pub fn lint_drama_engine(engine: &DramaEngine) -> Vec<String> {
    let mut issues = Vec::new();
    for (field, value) in [
        ("protagonist", &engine.protagonist),
        ("want", &engine.want),
        ("obstacle", &engine.obstacle),
        ("stakes", &engine.stakes),
        ("status_start", &engine.status_start),
        ("status_end", &engine.status_end),
        ("reversal", &engine.reversal),
    ] {
        if value.trim().is_empty() {
            issues.push(format!("{field} 为空——没有它就没有戏剧发动机"));
        }
    }
    if !engine.status_start.trim().is_empty()
        && engine.status_start.trim() == engine.status_end.trim()
    {
        issues.push(
            "status_start 与 status_end 完全相同——全片主角地位/处境零变化，等于没有故事"
                .into(),
        );
    }
    let n = engine.beats.len();
    if !(MIN_ENGINE_BEATS..=MAX_ENGINE_BEATS).contains(&n) {
        issues.push(format!(
            "节拍数 {n} 超出 {MIN_ENGINE_BEATS}–{MAX_ENGINE_BEATS} 范围"
        ));
    }
    if let Some(first) = engine.beats.first()
        && first.role != BeatRole::Hook
    {
        issues.push("第一拍必须是 hook（开场即钩子），不能先铺垫".into());
    }
    if !engine.beats.iter().any(|beat| beat.role == BeatRole::Turn) {
        issues.push("缺少 turn 节拍——没有反转的短剧就是流水账".into());
    }
    if !engine
        .beats
        .iter()
        .any(|beat| beat.role == BeatRole::Payoff)
    {
        issues.push("缺少 payoff 节拍——钩子必须在画面上兑现".into());
    }
    for (index, beat) in engine.beats.iter().enumerate() {
        let role = beat.role.as_str();
        if beat.action.trim().is_empty() {
            issues.push(format!("beat {index} ({role}): action 为空"));
            continue;
        }
        let hits = abstract_emotion_hits(&beat.action);
        if !hits.is_empty() {
            issues.push(format!(
                "beat {index} ({role}): action 只有抽象情绪词「{}」——改写成可拍的身体行为（手/眼/走位/道具）",
                hits.join("、")
            ));
        }
    }
    issues
}

/// Requirement block that carries the validated engine into downstream LLM calls.
#[must_use]
pub fn with_drama_engine(
    base_requirement: &str,
    engine: &DramaEngine,
) -> String {
    compose_requirement(base_requirement, drama_engine_block(engine, false))
}

/// Scene storyboard contract: film this SCRIPT only, do not restage the film.
#[must_use]
pub fn with_scene_drama_engine(
    base_requirement: &str,
    engine: &DramaEngine,
) -> String {
    compose_requirement(base_requirement, drama_engine_block(engine, true))
}

fn drama_engine_block(engine: &DramaEngine, scene: bool) -> String {
    let mut beats = String::new();
    for (index, beat) in engine.beats.iter().enumerate() {
        let _ = writeln!(
            beats,
            "           {}. [{}] {} ⇒ {}",
            index + 1,
            beat.role.as_str(),
            beat.action.trim(),
            beat.advance.trim()
        );
    }
    let motif = engine.visual_motif.trim();
    let motif_line = if motif.is_empty() {
        String::new()
    } else {
        format!("         - 视觉母题（须跨场景复现）: {motif}\n")
    };
    let rules = if scene {
        "         - 本场分镜只拍摄 SCRIPT 里已经发生的事，禁止把其他场的 hook/turn/payoff 再写进本场。\n\
         - 本场仍须推动 Want / Obstacle / 地位弧线至少一项。\n\
         - 情绪一律外化成可拍行为（手、眼、走位、道具），禁止只写抽象情绪词。\n\
         - 本场若包含 turn/payoff，跨该拍拆成新的成片行；不要为整片节拍表另造镜头。"
    } else {
        "         - 节拍表按序在成片某处兑现即可，尤其 turn 与 payoff 不得从全片消失。\n\
         - 每一场推动 Want / Obstacle / 地位弧线至少一项；同一拍不要在多场各演一遍。\n\
         - 情绪一律外化成可拍行为（手、眼、走位、道具），禁止只写抽象情绪词。\n\
         - 密度优先做进已有成片；时长不够时把后半场折进最后一场，不要砍掉反转与收束。跨 turn/payoff 必须拆成新的成片行。"
    };
    format!(
        "[DRAMA_ENGINE — MUST FOLLOW]\n\
         - 主角: {protagonist}\n\
         - 想要 (Want): {want}\n\
         - 阻力 (Obstacle): {obstacle}\n\
         - 赌注 (Stakes): {stakes}\n\
         - 地位/处境弧线: {status_start} → {status_end}\n\
         - 反转 (Reversal): {reversal}\n\
{motif_line}\
         - 节拍表（按序执行，每一拍都是必须兑现的戏剧承诺）:\n\
{beats}\
{rules}",
        protagonist = engine.protagonist.trim(),
        want = engine.want.trim(),
        obstacle = engine.obstacle.trim(),
        stakes = engine.stakes.trim(),
        status_start = engine.status_start.trim(),
        status_end = engine.status_end.trim(),
        reversal = engine.reversal.trim(),
    )
}

fn compose_requirement(base_requirement: &str, block: String) -> String {
    let base = base_requirement.trim();
    if base.is_empty() {
        block
    } else {
        format!("{base}\n\n{block}")
    }
}

/// Lint every scene; message prefix carries the scene index for repair feedback.
#[must_use]
pub fn lint_scenes(scenes: &[String]) -> Vec<String> {
    let mut issues = Vec::new();
    for (index, scene) in scenes.iter().enumerate() {
        for issue in lint_scene_action_lines(scene) {
            issues.push(format!("场景{}: {issue}", index + 1));
        }
        for issue in lint_scene_spoken_plot(scene) {
            issues.push(format!("场景{}: {issue}", index + 1));
        }
    }
    issues
}

fn lint_scene_action_lines(scene: &str) -> Vec<String> {
    let mut issues = Vec::new();
    for (line_no, raw) in scene.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || is_dialogue_or_heading(line) {
            continue;
        }
        let action = strip_parentheticals(line);
        let hits = abstract_emotion_hits(&action);
        if !hits.is_empty() {
            issues.push(format!(
                "第{}行动作描写只有抽象情绪词「{}」——改写成可见的身体行为/表情/走位: {}",
                line_no + 1,
                hits.join("、"),
                clip_for_report(line)
            ));
        }
    }
    issues
}

fn lint_scene_spoken_plot(scene: &str) -> Vec<String> {
    if scene_has_audible_plot(scene) {
        return Vec::new();
    }
    vec!["缺少能听懂剧情的角色对白——至少加一句带说话人姓名和「」的对白，把本场的欲望/阻碍/新信息说出来，不要只写动作默片".into()]
}

fn scene_has_audible_plot(scene: &str) -> bool {
    scene.lines().any(|raw| {
        let line = raw.trim();
        let Some(start) = line.find('「') else {
            return false;
        };
        let Some(end) = line[start + '「'.len_utf8()..].find('」') else {
            return false;
        };
        let payload = line[start + '「'.len_utf8()..]
            .get(..end)
            .unwrap_or("")
            .trim();
        payload.chars().count() >= 4 && start > 0
    })
}

fn is_dialogue_or_heading(line: &str) -> bool {
    line.contains('「')
        || line.starts_with("INT.")
        || line.starts_with("EXT.")
        || line.starts_with("内景")
        || line.starts_with("外景")
        || line.starts_with('第')
        || line.starts_with('#')
}

fn strip_parentheticals(line: &str) -> String {
    let mut out = String::new();
    let mut depth = 0_i32;
    for ch in line.chars() {
        match ch {
            '（' | '(' => depth += 1,
            '）' | ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn abstract_emotion_hits(text: &str) -> Vec<&'static str> {
    let lower = text.to_lowercase();
    if PHYSICAL_ANCHORS.iter().any(|anchor| lower.contains(anchor)) {
        return Vec::new();
    }
    ABSTRACT_EMOTIONS
        .iter()
        .copied()
        .filter(|word| lower.contains(word))
        .collect()
}

fn clip_for_report(line: &str) -> String {
    line.chars().take(48).collect()
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    raw.get(start..=end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_requires_hook_turn_payoff_and_status_change() {
        let engine = DramaEngine {
            protagonist: "Lead".into(),
            want: "catch the bus".into(),
            obstacle: "blocked street".into(),
            stakes: "miss the shift".into(),
            status_start: "late".into(),
            status_end: "late".into(),
            reversal: "driver waits".into(),
            visual_motif: String::new(),
            beats: vec![
                DramaBeat {
                    role: BeatRole::Incite,
                    action: "Lead runs".into(),
                    advance: "clock starts".into(),
                },
                DramaBeat {
                    role: BeatRole::Escalate,
                    action: "Lead cuts alley".into(),
                    advance: "shortcut fails".into(),
                },
                DramaBeat {
                    role: BeatRole::Turn,
                    action: "Lead flags driver".into(),
                    advance: "seen".into(),
                },
                DramaBeat {
                    role: BeatRole::Payoff,
                    action: "Lead boards".into(),
                    advance: "saved".into(),
                },
            ],
        };
        let issues = lint_drama_engine(&engine);
        assert!(issues.iter().any(|item| item.contains("status_start")));
        assert!(issues.iter().any(|item| item.contains("hook")));
    }
}
