//! Deterministic script reading.
//!
//! The project session still rewrites prose. This module only turns a saved
//! screenplay into segments and reference-image prompts the studio can store.

use flowy_creation::{BlockLine, IssueLevel, parse_chapter, parse_episode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSegment {
    pub title: String,
    pub description: String,
    pub duration_secs: u32,
    pub scene_name: Option<String>,
    pub character_names: Vec<String>,
    /// The next shot should keep the previous shot's faces, wardrobe, and light.
    pub continues: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionSlot {
    pub name: String,
    pub ordinal: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub prompt: &'static str,
}

const PRESETS: &[StylePreset] = &[
    StylePreset {
        id: "ink",
        label: "墨线",
        prompt: "clean ink-line illustration, consistent costume colors, soft studio light",
    },
    StylePreset {
        id: "daylight",
        label: "日光",
        prompt: "natural daylight, restrained color, the same faces and rooms across shots",
    },
    StylePreset {
        id: "night",
        label: "夜戏",
        prompt: "night interior, warm practical lights, consistent wardrobe and set dressing",
    },
];

#[must_use]
pub const fn style_presets() -> &'static [StylePreset] {
    PRESETS
}

#[must_use]
pub fn script_blocks_extract(source: &str) -> bool {
    parse_episode(source)
        .parse_issues
        .iter()
        .any(|issue| issue.level == IssueLevel::Error)
}

#[must_use]
pub fn draft_segments(source: &str) -> Vec<DraftSegment> {
    let doc = parse_episode(source);
    let mut drafted = Vec::new();
    for scene in &doc.episode.scenes {
        let mut lines = Vec::new();
        let mut names = Vec::new();
        for block in &scene.blocks {
            for line in &block.lines {
                match line {
                    BlockLine::Action(text) => {
                        lines.push(text.trim().to_string());
                    }
                    BlockLine::Cue(cue) => {
                        if !names.iter().any(|name| name == &cue.speaker) {
                            names.push(cue.speaker.clone());
                        }
                        if let Some(utterance) = cue.utterance.as_deref() {
                            lines.push(format!(
                                "{}说：「{utterance}」",
                                cue.speaker
                            ));
                        }
                    }
                    BlockLine::Directive(_) => {}
                }
            }
        }
        let description = lines.join("\n");
        for name in character_names(&description) {
            if !names.iter().any(|existing| existing == &name) {
                names.push(name);
            }
        }
        let title = if scene.title.trim().is_empty() {
            format!("段落 {}", drafted.len() + 1)
        } else {
            scene.title.trim().to_string()
        };
        let scene_name = scene
            .header_value("地点")
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let continues =
            drafted.last().is_some_and(|previous: &DraftSegment| {
                previous.scene_name == scene_name
            });
        drafted.push(DraftSegment {
            title,
            description: description.clone(),
            duration_secs: duration_for(&description),
            scene_name,
            character_names: names,
            continues,
        });
    }
    if drafted.is_empty() {
        drafted.extend(prose_segments(&parse_chapter(source).body));
    }
    drafted
}

const SHOT_CHARS: usize = 180;
const MAX_SHOTS: usize = 8;

fn prose_segments(body: &str) -> Vec<DraftSegment> {
    let cast = character_names(body);
    let mut drafted = Vec::new();
    let mut scene_name: Option<String> = None;
    let mut current = String::new();
    let mut current_scene: Option<String> = None;
    for paragraph in body.split("\n\n") {
        let Some(prose) = take_prose(paragraph, &mut scene_name) else {
            continue;
        };
        let scene_changed = current_scene != scene_name;
        let combined = current
            .chars()
            .count()
            .saturating_add(prose.chars().count());
        let last_slot = drafted.len().saturating_add(1) >= MAX_SHOTS;
        if !current.is_empty()
            && (scene_changed || combined > SHOT_CHARS)
            && !last_slot
        {
            push_shot(
                &mut drafted,
                std::mem::take(&mut current),
                current_scene.clone(),
                &cast,
            );
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(&prose);
        current_scene.clone_from(&scene_name);
    }
    if !current.is_empty() {
        push_shot(&mut drafted, current, current_scene, &cast);
    }
    drafted
}

fn push_shot(
    drafted: &mut Vec<DraftSegment>,
    description: String,
    scene_name: Option<String>,
    cast: &[String],
) {
    let continues = drafted
        .last()
        .is_some_and(|shot| shot.scene_name == scene_name);
    let index = drafted.len();
    let character_names = cast
        .iter()
        .filter(|name| description.contains(name.as_str()))
        .cloned()
        .collect();
    drafted.push(DraftSegment {
        title: format!("段落 {}", index + 1),
        duration_secs: duration_for(&description),
        scene_name,
        character_names,
        continues,
        description,
    });
}

fn take_prose(
    paragraph: &str,
    scene_name: &mut Option<String>,
) -> Option<String> {
    let paragraph = paragraph.trim();
    if paragraph.is_empty() {
        return None;
    }
    let mut lines = paragraph.lines();
    let first = lines.next()?.trim();
    if let Some(value) = first.strip_prefix("地点：") {
        let value = value.trim();
        if !value.is_empty() {
            *scene_name = Some(value.to_string());
        }
        let rest = lines.collect::<Vec<_>>().join("\n");
        let rest = rest.trim().trim_matches('*').trim();
        if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }
    } else {
        let prose = paragraph.trim_matches('*').trim();
        (!prose.is_empty()).then(|| prose.to_string())
    }
}

/// People named by a kinship title, a line of dialogue, or a repeated surname.
///
/// Speech verbs are not enough on their own: `知道`, `极轻地说`, and
/// `随即大声道` used to be stored as characters.
#[must_use]
pub fn character_names(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    collect_introduced(&chars, &mut found);
    collect_speakers(&chars, &mut found);
    collect_repeated(&chars, &mut found);
    found
}

pub fn is_character_name(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    if !(2..=4).contains(&chars.len()) || rejected_cast_name(name) {
        return false;
    }
    if chars.iter().any(|ch| !is_han(*ch)) {
        return false;
    }
    let Some(kind) = name_kind(&chars) else {
        return false;
    };
    let given = &chars[kind.surname_len()..];
    !given.is_empty()
        && given.iter().all(|ch| !is_given_stop(*ch))
        && chars.len() <= kind.max_len()
}

fn collect_introduced(chars: &[char], found: &mut Vec<String>) {
    let mut index = 0;
    while index < chars.len() {
        if let Some(role) = role_at(chars, index) {
            let han =
                han_run(chars, index.saturating_add(role.chars().count()));
            if let Some(name) = longest_name(&han) {
                remember(found, &name);
            }
            index = index.saturating_add(role.chars().count());
            continue;
        }
        if chars[index] == '是'
            && let Some(name) = name_after_shi(chars, index.saturating_add(1))
        {
            remember(found, &name);
        }
        index = index.saturating_add(1);
    }
}

fn collect_speakers(chars: &[char], found: &mut Vec<String>) {
    let mut index = 0;
    while index < chars.len() {
        let Some(verb) = speech_at(chars, index) else {
            index = index.saturating_add(1);
            continue;
        };
        if verb == "道" && index > 0 && chars[index - 1] == '知' {
            index = index.saturating_add(1);
            continue;
        }
        let mut cursor = index;
        for _ in 0..2 {
            let Some(manner) = manner_before(chars, cursor) else {
                break;
            };
            cursor = cursor.saturating_sub(manner.chars().count());
        }
        if let Some(name) = name_ending_at(chars, cursor) {
            remember(found, &name);
        }
        index = index.saturating_add(verb.chars().count());
    }
}

fn collect_repeated(chars: &[char], found: &mut Vec<String>) {
    let mut tallies: Vec<Tally> = Vec::new();
    for index in 0..chars.len() {
        let Some(kind) = name_kind(&chars[index..]) else {
            continue;
        };
        let shortest = kind.surname_len().saturating_add(1);
        for end in
            shortest..=index.saturating_add(kind.max_len()).min(chars.len())
        {
            let Some(span) = chars.get(index..end) else {
                continue;
            };
            if span.last().is_some_and(|tail| is_follower(*tail)) {
                continue;
            }
            let name: String = span.iter().collect();
            if !is_character_name(&name)
                || !bounded_name(chars, index, end, kind)
            {
                continue;
            }
            if let Some(tally) =
                tallies.iter_mut().find(|tally| tally.name == name)
            {
                tally.count = tally.count.saturating_add(1);
            } else {
                tallies.push(Tally {
                    name,
                    count: 1,
                    first: index,
                });
            }
        }
    }
    tallies.sort_by_key(|tally| tally.first);
    for tally in tallies {
        let madame = tally.name.chars().nth(1) == Some('氏')
            && tally.name.chars().count() == 2;
        if tally.count >= 2 || madame {
            remember(found, &tally.name);
        }
    }
}

fn bounded_name(
    chars: &[char],
    start: usize,
    end: usize,
    kind: NameKind,
) -> bool {
    let before_ok = start == 0
        || chars
            .get(start.saturating_sub(1))
            .is_some_and(|ch| !is_han(*ch) || is_particle(*ch));
    let at_max = end.saturating_sub(start) >= kind.max_len();
    let after_ok = at_max
        || chars
            .get(end)
            .is_none_or(|ch| !is_han(*ch) || is_follower(*ch));
    before_ok && after_ok
}

fn name_after_shi(chars: &[char], start: usize) -> Option<String> {
    let mut end = start;
    while end < chars.len()
        && end.saturating_sub(start) < 8
        && !is_stop_punct(chars[end])
    {
        end = end.saturating_add(1);
    }
    if !chars.get(end).is_some_and(|ch| is_stop_punct(*ch)) {
        return None;
    }
    let window: String = chars.get(start..end)?.iter().collect();
    let han: String = window.chars().filter(|ch| is_han(*ch)).collect();
    for length in [4, 3, 2] {
        if han.chars().count() < length {
            continue;
        }
        let name: String =
            han.chars().skip(han.chars().count() - length).collect();
        if !is_character_name(&name) {
            continue;
        }
        let prefix: String =
            han.chars().take(han.chars().count() - length).collect();
        if prefix.ends_with('的') || role_suffix(&prefix) {
            return Some(name);
        }
    }
    None
}

fn name_ending_at(chars: &[char], end: usize) -> Option<String> {
    for length in [4, 3, 2] {
        if end < length {
            continue;
        }
        let start = end - length;
        let name: String = chars.get(start..end)?.iter().collect();
        if !is_character_name(&name) {
            continue;
        }
        let before_ok = start == 0
            || chars
                .get(start.saturating_sub(1))
                .is_some_and(|ch| !is_han(*ch) || is_particle(*ch));
        if before_ok {
            return Some(name);
        }
    }
    None
}

fn longest_name(han: &[char]) -> Option<String> {
    for length in [4, 3, 2] {
        let Some(span) = han.get(..length) else {
            continue;
        };
        let name: String = span.iter().collect();
        if is_character_name(&name)
            && span.last().is_some_and(|tail| !is_follower(*tail))
        {
            return Some(name);
        }
    }
    None
}

fn han_run(chars: &[char], start: usize) -> Vec<char> {
    chars
        .iter()
        .skip(start)
        .take_while(|ch| is_han(**ch))
        .take(4)
        .copied()
        .collect()
}

fn remember(found: &mut Vec<String>, name: &str) {
    if is_character_name(name) && found.iter().all(|existing| existing != name)
    {
        found.push(name.to_string());
    }
}

fn role_suffix(prefix: &str) -> bool {
    ROLES.iter().any(|role| prefix.ends_with(role))
}

fn role_at(chars: &[char], index: usize) -> Option<&'static str> {
    ROLES
        .iter()
        .copied()
        .find(|role| starts_with(chars, index, role))
}

fn speech_at(chars: &[char], index: usize) -> Option<&'static str> {
    SPEECH
        .iter()
        .copied()
        .find(|verb| starts_with(chars, index, verb))
}

fn manner_before(chars: &[char], end: usize) -> Option<&'static str> {
    MANNERS
        .iter()
        .copied()
        .find(|manner| ends_with(chars, end, manner))
}

fn starts_with(chars: &[char], index: usize, needle: &str) -> bool {
    let needle: Vec<char> = needle.chars().collect();
    chars.get(index..index.saturating_add(needle.len()))
        == Some(needle.as_slice())
}

fn ends_with(chars: &[char], end: usize, needle: &str) -> bool {
    let needle: Vec<char> = needle.chars().collect();
    end >= needle.len()
        && chars.get(end.saturating_sub(needle.len())..end)
            == Some(needle.as_slice())
}

#[derive(Clone, Copy)]
enum NameKind {
    Compound,
    Single,
    Prefix,
}

impl NameKind {
    const fn surname_len(self) -> usize {
        match self {
            Self::Compound => 2,
            Self::Single | Self::Prefix => 1,
        }
    }

    const fn max_len(self) -> usize {
        match self {
            Self::Compound => 4,
            Self::Single | Self::Prefix => 3,
        }
    }
}

struct Tally {
    name: String,
    count: u32,
    first: usize,
}

fn name_kind(chars: &[char]) -> Option<NameKind> {
    let head: String = chars.iter().take(2).collect();
    if COMPOUNDS.iter().any(|item| *item == head) {
        return Some(NameKind::Compound);
    }
    match chars.first().copied() {
        Some('阿' | '老' | '小') => Some(NameKind::Prefix),
        Some(ch) if SURNAMES.contains(ch) => Some(NameKind::Single),
        _ => None,
    }
}

fn is_han(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

const fn is_given_stop(ch: char) -> bool {
    matches!(
        ch,
        '家' | '门'
            | '城'
            | '府'
            | '房'
            | '国'
            | '朝'
            | '州'
            | '县'
            | '村'
            | '街'
            | '巷'
            | '的'
            | '了'
            | '着'
            | '在'
            | '和'
            | '与'
            | '及'
            | '要'
            | '会'
            | '能'
            | '把'
            | '被'
            | '从'
            | '向'
            | '对'
            | '给'
            | '让'
            | '去'
            | '来'
            | '是'
            | '有'
            | '说'
            | '问'
            | '道'
            | '不'
            | '还'
            | '就'
            | '也'
            | '又'
            | '都'
            | '很'
            | '个'
            | '上'
            | '下'
            | '中'
            | '日'
            | '年'
            | '时'
            | '月'
            | '分'
            | '秒'
    )
}

const fn is_particle(ch: char) -> bool {
    matches!(
        ch,
        '的' | '了'
            | '着'
            | '在'
            | '把'
            | '被'
            | '与'
            | '和'
            | '跟'
            | '对'
            | '向'
            | '从'
            | '给'
            | '让'
            | '也'
            | '又'
            | '就'
            | '都'
            | '还'
    )
}

const fn is_follower(ch: char) -> bool {
    is_particle(ch)
        || matches!(
            ch,
            '说' | '问'
                | '答'
                | '喊'
                | '叫'
                | '道'
                | '不'
                | '很'
                | '要'
                | '会'
                | '能'
                | '去'
                | '来'
                | '看'
                | '站'
                | '坐'
                | '走'
                | '笑'
                | '咳'
                | '扶'
                | '想'
                | '知'
                | '开'
        )
}

const fn is_stop_punct(ch: char) -> bool {
    matches!(ch, '，' | '。' | '！' | '？' | '、' | '；' | '\n')
}

fn rejected_cast_name(name: &str) -> bool {
    matches!(
        name,
        "祖宗"
            | "东西"
            | "时候"
            | "地方"
            | "今日"
            | "明日"
            | "昨日"
            | "明天"
            | "夫人"
            | "公子"
            | "少爷"
            | "丫头"
            | "家丁"
            | "族老"
            | "自己"
            | "别人"
            | "大家"
            | "他们"
            | "她们"
            | "我们"
            | "你们"
            | "老太太"
            | "冷汗"
            | "废物"
            | "小姐"
            | "小子"
            | "老板"
            | "后脑"
            | "马蹄"
    )
}

const ROLES: &[&str] = &[
    "青州牧",
    "嫡兄",
    "嫡母",
    "嫡姐",
    "父亲",
    "母亲",
    "家主",
    "管家",
    "账房",
    "长兄",
    "堂兄",
    "表哥",
];
const MANNERS: &[&str] = &[
    "笑眯眯地",
    "冷冷地",
    "轻轻地",
    "极轻地",
    "慢慢地",
    "沉声",
    "大声",
    "低声",
    "轻声",
    "高声",
    "随即",
    "忽然",
    "突然",
    "不禁",
    "连忙",
    "微笑着",
    "笑着",
    "冷笑",
];
const SPEECH: &[&str] = &[
    "说道", "问道", "喊道", "叫道", "答道", "开口", "说", "问", "道", "喊",
    "叫", "答",
];
const COMPOUNDS: &[&str] = &[
    "欧阳", "司马", "诸葛", "上官", "东方", "皇甫", "尉迟", "公孙", "慕容",
    "宇文", "长孙", "司徒", "司空", "夏侯", "闻人", "赫连", "澹台", "公冶",
    "宗政", "濮阳", "淳于", "太叔", "申屠", "轩辕", "令狐", "钟离", "闾丘",
    "万俟",
];
const SURNAMES: &str = "赵钱孙李周吴郑王冯陈褚卫蒋沈韩杨朱秦尤许何吕施张孔曹严华金魏陶姜戚谢邹喻柏水窦章云苏潘葛奚范彭郎鲁韦昌马苗凤花方俞任袁柳鲍史唐费廉岑薛雷贺倪汤滕殷罗毕郝邬安常乐时傅皮卞齐康伍余元卜顾孟平黄穆萧尹姚邵湛汪祁毛禹狄米贝明臧计伏成戴谈宋茅庞熊纪舒屈项祝董梁杜阮蓝闵席季麻强贾路娄危江童颜郭梅盛林刁钟徐邱骆高夏蔡田樊胡凌霍虞万支柯管卢莫经裘缪干解应宗丁宣邓郁杭洪包诸左石崔吉钮龚程邢裴陆荣翁荀羊惠甄曲封芮羿储靳汲邴糜松井段富巫乌焦巴弓牧山谷车侯宓蓬全郗班仰秋仲伊宫宁仇栾暴甘厉戎祖武符刘景詹束龙叶幸司韶郜黎蓟薄印宿白怀蒲邰从鄂索咸籍赖卓蔺屠蒙池乔阴胥苍双闻莘党翟贡劳逄姬申扶堵冉宰郦雍桑桂濮牛寿通边扈燕冀浦尚农温别庄晏柴瞿阎充慕连茹习宦艾鱼容古易慎戈廖庾终暨居衡步都耿满弘匡文寇广禄阙东殳沃利蔚越夔隆师巩聂晁勾敖融冷訾辛阚简饶空曾沙养鞠须丰巢关蒯相查后荆红游竺权逯盖益";

#[must_use]
pub fn cue_lines(description: &str) -> Vec<String> {
    description
        .lines()
        .filter_map(|line| {
            let start = line.find('「')?;
            let end = line[start + '「'.len_utf8()..].find('」')?;
            let spoken = line
                [start + '「'.len_utf8()..start + '「'.len_utf8() + end]
                .trim();
            if spoken.is_empty() {
                None
            } else {
                Some(spoken.to_string())
            }
        })
        .collect()
}

#[must_use]
pub fn bind_mentions(prompt: &str, slots: &[MentionSlot]) -> String {
    let mut rendered = prompt.to_string();
    for slot in slots {
        let needle = format!("@{}", slot.name);
        let replacement = format!("@image{} {}", slot.ordinal, slot.name);
        rendered = rendered.replace(&needle, &replacement);
    }
    rendered
}

#[must_use]
pub fn reference_prompt(
    kind: &str,
    name: &str,
    appearance: &str,
    style: &str,
) -> String {
    let look = appearance.trim();
    let prefix = style.trim();
    let body = match kind {
        "scene" => format!(
            "empty set of {name}, no people, foreground middle-ground and background, {look}"
        ),
        "prop" => format!(
            "single prop {name} on a plain background, no people, {look}"
        ),
        _ => format!(
            "character sheet of {name}: front-face close-up plus front, side, and back full-body views, same face and outfit, {look}"
        ),
    };
    if prefix.is_empty() {
        body
    } else {
        format!("{prefix}. {body}")
    }
}

fn duration_for(text: &str) -> u32 {
    let units = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    (units / 5).clamp(8, 15)
}
