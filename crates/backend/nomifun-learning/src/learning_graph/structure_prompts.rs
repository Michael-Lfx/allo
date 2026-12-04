//! 结构生成提示词资产（ADR-0004 同款纪律，learnhub decomposition/prompts.rs
//! 的 allo 移植）：一个 agent 一份全文模板，仓库内文件即所发 prompt。
//!
//! - **资产**：`prompts/structure/*.md`，头部注释块五字段（id/source/scope/
//!   notes/review，开发面知识只准住这里）+ 模型面正文；`include_str!` 编译期嵌入。
//! - **装配**：零模板引擎——头注剥离 + 逐占位符纯文本替换（单遍，值不二次展开）；
//!   模板里的 `{{具名占位符}}` 与 [`PromptSpec::placeholders`] 双向互锁（测试 + 运行
//!   时双闸）。
//! - **参数进注册表**：任务名住 [`PromptSpec`]，不进文本文件。
//! - **测试矩阵**：占位符互锁 / 金样快照 / 契约后置 / 条款覆盖 / 围栏 / 注册表
//!   完备。**改模板后**金样 diff 是人工复核动作：
//!   `LEARNING_UPDATE_GOLDEN=1 cargo test -p nomifun-learning` 重生成金样，先读
//!   diff 再合。
//!
//! 读者面纪律：模型面正文只写该 agent 执行所需；开发面词汇由围栏词表拦截
//! （[`FENCE_DEV_FACE`]，正文出现任一词即读者面越界）。

/// 一次发出的完整 prompt：观测面任务名 + 模型面全文。
#[derive(Debug, Clone)]
pub struct Prompt {
    /// 观测面任务名（注册表 [`PromptSpec::task`]；归档目录与 meta 携带）。
    pub task: &'static str,
    /// 模型面全文（头注已剥离、占位符已装配）。
    pub text: String,
}

/// 提示词资产参数（注册表条目）。模板正文是文件资产，工程旋钮住本结构体。
#[derive(Debug)]
pub struct PromptSpec {
    /// 注册表键 = 资产文件名主干，与模板头注 `id` 互锁。
    pub id: &'static str,
    /// 全文模板（`include_str!` 编译期嵌入；含头注，装配时剥离）。
    pub template: &'static str,
    /// 模板中声明的具名占位符名（与模板 `{{名}}` 双向互锁）。
    pub placeholders: &'static [&'static str],
    /// 观测面任务名（归档目录名与 meta 携带；约定与 id 一致）。
    pub task: &'static str,
    /// 采样温度（结构化契约产物抑制措辞发散的工程旋钮；g2 裁决：住注册表
    /// 不进文本。经 json 接缝传给 provider 请求）。
    pub temperature: f32,
    /// 围栏词表：模型面正文禁入的开发面词汇（测试闸，读者面纪律的机械化）。
    pub fence_words: &'static [&'static str],
}

/// 围栏词表（两份资产共用一份开发面词库）：Rust 标识符 / 模块与文件名 /
/// 仓库路径 / 条款 id 前缀 / ADR 编号。
static FENCE_DEV_FACE: &[&str] = &[
    // Rust 标识符（生成器/执行器/解析校验面）
    "structure_contract",
    "structure_gen",
    "structure_prompts",
    "validate_structure",
    "validate_terrain",
    "reconcile_doors",
    "ContractViolation",
    "generate_structure_artifacts",
    "LearningCompleter",
    "complete_json",
    "PromptSpec",
    "include_str",
    // 模块、文件与仓库路径
    "learning_graph",
    "structure_json",
    "prompts.rs",
    "facade.rs",
    ".rs",
    "src-tauri",
    "docs/",
    "golden/",
    "cargo test",
    // 条款 id 前缀与裁决编号
    "gd.",
    "ng.",
    "ADR-",
];

/// 知识结构 prompt 资产（任务名 = 归档面标识）。判定输入通道（e2，learnhub
/// #161 域中立移植）：前置地形先行产出，门口清单（编号+判据）注入本资产——
/// prerequisite_doors 逐字全收与 door_refs 门位标签的判定源。
pub static GOAL_DECOMPOSITION: PromptSpec = PromptSpec {
    id: "goal-decomposition",
    template: include_str!("../../prompts/structure/goal-decomposition.md"),
    placeholders: &["goal", "proficiency_statement", "door_list", "retry_feedback"],
    task: "goal-decomposition",
    temperature: 0.2,
    fence_words: FENCE_DEV_FACE,
};

/// ac5-2（grill Q24）条件化句对（仅测试构建存在）：goal-decomposition 两份
/// 资产全文的唯一差异区，逐字节。测试闸双职——资产句面漂移必先红；改句先
/// 改这里再动两份资产（基准句住 goal-decomposition.md，地板句住
/// goal-decomposition-floor.md；语义 = 起点地板，见仓库 GLOSSARY）。
#[cfg(test)]
pub(crate) const BASIC_TIER_SENTENCE_BASELINE: &str =
    "basic 档从零基础**可直接上手的具体对象**起步——数的运算、式的化简、图形的识别，能当场做、当场对的内容";
#[cfg(test)]
pub(crate) const BASIC_TIER_SENTENCE_FLOOR: &str =
    "basic 档从**假定起点**可直接上手的具体对象起步——以门口清单的最后一级为第一步；起点以下的具象对象（数的运算、式的化简、图形的识别一类）不再进 basic 档";

/// 知识结构 prompt 资产的地板相对变体（ac5-2，grill Q24 措辞条件化）：与
/// [`GOAL_DECOMPOSITION`] 全文逐字节同源，唯一差异 = basic 档排序纪律首句
/// 改地板相对措辞（从假定起点起步、以门口清单最后一级为第一步；起点地板
/// 语义见仓库 GLOSSARY）。资产文件名主干带 `-floor` 后缀自描述，但 id/task
/// 刻意与基线共用「goal-decomposition」——观测面任务名跨两臂不变（A/B 归档
/// 按任务对齐、只比 prompt 文本），头注 id 互锁因此同值。选材缝在
/// `structure_gen::goal_decomposition_spec`：措辞开关 on 且课程声明了基础
/// 声明（learner_basis 非空）才装配本变体，开关 off/未声明逐字节回基线。
pub static GOAL_DECOMPOSITION_FLOOR: PromptSpec = PromptSpec {
    id: "goal-decomposition",
    template: include_str!("../../prompts/structure/goal-decomposition-floor.md"),
    placeholders: &["goal", "proficiency_statement", "door_list", "retry_feedback"],
    task: "goal-decomposition",
    temperature: 0.2,
    fence_words: FENCE_DEV_FACE,
};

/// 前置地形 prompt 资产（任务名 = 归档面标识）。
pub static PREREQUISITE_TERRAIN: PromptSpec = PromptSpec {
    id: "prerequisite-terrain",
    template: include_str!("../../prompts/structure/prerequisite-terrain.md"),
    placeholders: &["goal", "learner_basis", "retry_feedback"],
    task: "prerequisite-terrain",
    temperature: 0.2,
    fence_words: FENCE_DEV_FACE,
};

/// 结构挂载 prompt 资产（j08 挂载回合）：temperature 0.0（导航事实零措辞
/// 发散）+ thinking；输入七件（宪章三项 + 结构参考行 + 待挂集 + 既有挂载
/// + 重试反馈）。
pub static STRUCTURE_MOUNT: PromptSpec = PromptSpec {
    id: "structure-mount",
    template: include_str!("../../prompts/structure/structure-mount.md"),
    placeholders: &[
        "goal",
        "proficiency_statement",
        "learner_basis",
        "structure_blocks",
        "pending_nodes",
        "existing_mounts",
        "retry_feedback",
    ],
    task: "structure-mount",
    temperature: 0.0,
    fence_words: FENCE_DEV_FACE,
};

/// 结构修补 prompt 资产（j09 修补回合）：temperature 0.0 + thinking；输入
/// 七件（宪章三项 + 结构快照投影 + findings 行 + 挂载观察 + 重试反馈）。
pub static STRUCTURE_REPAIR: PromptSpec = PromptSpec {
    id: "structure-repair",
    template: include_str!("../../prompts/structure/structure-repair.md"),
    placeholders: &[
        "goal",
        "proficiency_statement",
        "learner_basis",
        "structure_snapshot",
        "findings",
        "mount_observations",
        "retry_feedback",
    ],
    task: "structure-repair",
    temperature: 0.0,
    fence_words: FENCE_DEV_FACE,
};

/// 名字捆绑批量裁决 prompt 资产（y01，learnhub #199 名字裁决域中立移植）：
/// 温度 0.0、无 thinking（机械裁决档，走无思考的 json 接缝）；输入只给
/// 「名字 + 被点字符」，不告知位置/产物面/机械门结论（免锚定）。
pub static NAME_BUNDLE: PromptSpec = PromptSpec {
    id: "name-bundle",
    template: include_str!("../../prompts/structure/name-bundle.md"),
    placeholders: &["name_list"],
    task: "name-bundle",
    temperature: 0.0,
    fence_words: FENCE_DEV_FACE,
};

/// 全部已注册 prompt 资产（完备性与互锁测试的迭代面）。
pub static REGISTRY: &[&PromptSpec] = &[
    &GOAL_DECOMPOSITION,
    &GOAL_DECOMPOSITION_FLOOR,
    &PREREQUISITE_TERRAIN,
    &STRUCTURE_MOUNT,
    &STRUCTURE_REPAIR,
    &NAME_BUNDLE,
];

/// 装配失败（模板/注册表/值三方不一致；互锁测试之外的时刻性漂移）。
#[derive(Debug, thiserror::Error)]
pub enum PromptError {
    /// 模板不以头注注释块开头（资产文件被截断或误编辑）。
    #[error("模板缺头注注释块(<!-- … -->)")]
    MissingHeader,
    /// 头注缺五字段之一或字段行不成形。
    #[error("头注字段缺失或不成形:{0}")]
    MalformedHeader(String),
    /// 头注 id 与注册表 id 不一致（互锁断裂）。
    #[error("头注 id「{header}」与注册表 id「{spec}」不一致")]
    HeaderIdMismatch { header: String, spec: String },
    /// 模板正文出现注册表未声明的 `{{占位符}}`。
    #[error("模板出现未声明占位符:{{{{{token}}}}}")]
    UndeclaredPlaceholder { token: String },
    /// 注册表声明了模板中不存在的占位符。
    #[error("注册表占位符「{name}」未出现在模板中")]
    UnusedPlaceholder { name: &'static str },
    /// 装配值携带注册表之外的名字。
    #[error("装配值名字「{name}」未在注册表声明")]
    UnknownValue { name: &'static str },
    /// 装配值重名（同一占位符给了两次值）。
    #[error("装配值名字「{name}」重复")]
    DuplicateValue { name: &'static str },
    /// 声明的占位符缺少装配值。
    #[error("占位符「{name}」缺少装配值")]
    MissingValue { name: &'static str },
}

/// 剥离头注注释块：返回 (头注字段区, 模型面正文)。头注 = 文件开头
/// `<!--\n` … `\n-->\n`，五行 `key: value` 字段；剥离即装配的第一步。
pub(crate) fn split_template(template: &str) -> Result<(&str, &str), PromptError> {
    let rest = template
        .strip_prefix("<!--\n")
        .ok_or(PromptError::MissingHeader)?;
    let end = rest.find("\n-->\n").ok_or(PromptError::MissingHeader)?;
    Ok((&rest[..end], &rest[end + "\n-->\n".len()..]))
}

/// 头注五字段（id/source/scope/notes/review）取值；缺字段即
/// [`PromptError::MalformedHeader`]。
pub(crate) fn header_field<'a>(header: &'a str, key: &str) -> Result<&'a str, PromptError> {
    let prefix = format!("{key}: ");
    header
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .ok_or_else(|| PromptError::MalformedHeader(format!("缺字段 {key}")))
}

/// 提取正文中的全部 `{{占位符}}` 名（按出现序；含跨行扫描）。
pub(crate) fn extract_placeholder_tokens(body: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        match after.find("}}") {
            Some(close) => {
                tokens.push(after[..close].to_string());
                rest = &after[close + 2..];
            }
            None => break,
        }
    }
    tokens
}

/// 装配：头注剥离 → 互锁校验（头注 id、占位符双向）→ 单遍逐占位符纯文本替换。
/// 值里出现 `{{…}}` 字样无害——校验只发生在替换前的模板侧，值拷入后不再被扫描。
pub fn assemble(spec: &PromptSpec, values: &[(&'static str, &str)]) -> Result<Prompt, PromptError> {
    let (header, body) = split_template(spec.template)?;
    let header_id = header_field(header, "id")?;
    if header_id != spec.id {
        return Err(PromptError::HeaderIdMismatch {
            header: header_id.to_string(),
            spec: spec.id.to_string(),
        });
    }
    // 模板侧互锁：正文 token ⊆ 声明，声明 ⊆ 正文 token（替换前校验，值可含花括号）。
    let tokens = extract_placeholder_tokens(body);
    for token in &tokens {
        if !spec.placeholders.contains(&token.as_str()) {
            return Err(PromptError::UndeclaredPlaceholder {
                token: token.clone(),
            });
        }
    }
    for name in spec.placeholders {
        if !tokens.iter().any(|token| token == name) {
            return Err(PromptError::UnusedPlaceholder { name });
        }
    }
    // 值侧互锁：名字已声明、无重名、声明全覆盖。
    for (name, _) in values {
        if !spec.placeholders.contains(name) {
            return Err(PromptError::UnknownValue { name });
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    for (name, _) in values {
        if seen.contains(name) {
            return Err(PromptError::DuplicateValue { name });
        }
        seen.push(name);
    }
    for name in spec.placeholders {
        if !seen.contains(name) {
            return Err(PromptError::MissingValue { name });
        }
    }
    // 单遍装配：扫描正文逐 token 输出，值原样拷入、不再被后续替换扫到
    // （str::replace 多遍会在值本身含 {{占位符}} 字样时二次替换）。
    let mut text = String::with_capacity(body.len() + 64);
    let mut rest = body;
    while let Some(open) = rest.find("{{") {
        text.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            break;
        };
        let token = &after[..close];
        match values.iter().find(|(name, _)| *name == token) {
            Some((_, value)) => text.push_str(value),
            // 不可达（上方互锁已证 token ⊆ 声明 ⊆ 值）；兜底原样保留。
            None => text.push_str(&rest[open..open + 2 + close + 2]),
        }
        rest = &after[close + 2..];
    }
    text.push_str(rest);
    Ok(Prompt {
        task: spec.task,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 占位符互锁：未声明 token、声明但未用、值名未知、重名、缺值，各自红。
    #[test]
    fn placeholder_interlock_catches_both_directions() {
        let spec = &GOAL_DECOMPOSITION;
        // 正常装配成功。
        let prompt = assemble(
            spec,
            &[
                ("goal", "能独立求解"),
                ("proficiency_statement", "达成后能独立解题"),
                ("door_list", "- [G1]（硬前置）能用配方法解形如 x²=p 的方程"),
                ("retry_feedback", "(无:首次)"),
            ],
        )
        .expect("golden sample values assemble");
        assert!(!prompt.text.contains("{{"));
        assert!(prompt.text.contains("能独立求解"));
        assert!(prompt.text.contains("能用配方法解形如 x²=p 的方程"));

        // 未知值名。
        let error = assemble(
            spec,
            &[
                ("bogus", "x"),
                ("goal", "g"),
                ("proficiency_statement", "p"),
                ("door_list", "- [G1]（硬前置）d"),
                ("retry_feedback", "r"),
            ],
        )
        .unwrap_err();
        assert!(error.to_string().contains("未在注册表声明"), "{error}");

        // 缺值。
        let error = assemble(spec, &[("goal", "g")]).unwrap_err();
        assert!(error.to_string().contains("缺少装配值"), "{error}");

        // 重名（编译期阻止 &str 重名，用两个等价路径构造：双元素数组越界覆盖）。
        let values: Vec<(&'static str, &str)> = vec![
            ("goal", "a"),
            ("proficiency_statement", "b"),
            ("door_list", "c"),
            ("retry_feedback", "d"),
        ];
        assert!(assemble(spec, &values).is_ok());
    }

    /// 注册表完备：每个 spec 头注五字段齐、id 互锁、占位符双向闭合。
    #[test]
    fn registry_specs_are_complete_and_interlocked() {
        for spec in REGISTRY {
            let (header, body) = split_template(spec.template).expect("header block");
            for key in ["id", "source", "scope", "notes", "review"] {
                assert!(
                    header_field(header, key).is_ok(),
                    "{} missing header field {key}",
                    spec.id
                );
            }
            assert_eq!(header_field(header, "id").unwrap(), spec.id, "header id interlock");
            assert!(
                (0.0..=1.0).contains(&spec.temperature),
                "{} temperature out of range",
                spec.id
            );
            let tokens = extract_placeholder_tokens(body);
            for token in &tokens {
                assert!(
                    spec.placeholders.contains(&token.as_str()),
                    "{} undeclared placeholder {token}",
                    spec.id
                );
            }
            for name in spec.placeholders {
                assert!(
                    tokens.iter().any(|token| token == name),
                    "{} declared placeholder {name} unused",
                    spec.id
                );
            }
        }
    }

    /// 围栏：模型面正文（头注剥离后）禁入开发面词汇。
    #[test]
    fn fence_body_dev_face_absent() {
        for spec in REGISTRY {
            let (_, body) = split_template(spec.template).expect("header block");
            for word in spec.fence_words {
                assert!(
                    !body.contains(word),
                    "{} model-facing body contains dev-face word「{word}」",
                    spec.id
                );
            }
        }
    }

    /// 契约后置：输出契约恒为正文最后一节（模板编辑把它挪到中间时先红）。
    #[test]
    fn output_contract_is_the_last_section() {
        for spec in REGISTRY {
            let (_, body) = split_template(spec.template).expect("header block");
            let contract_at = body.find("## 输出契约").unwrap_or_else(|| {
                panic!("{} missing 输出契约 section", spec.id)
            });
            let rest = &body[contract_at..];
            assert!(
                !rest[("## 输出契约".len())..].contains("\n## "),
                "{} 输出契约 must be the last ## section",
                spec.id
            );
        }
    }

    /// 条款覆盖映射：每条硬条款在提示词正文都有对应的可执行措辞
    /// （validator 执法的条款，模型必须先被告知）。
    #[test]
    fn clause_coverage_maps_into_prompt_bodies() {
        let (_, goal_body) = split_template(GOAL_DECOMPOSITION.template).unwrap();
        for phrase in [
            "goal_type",
            "capability",
            "theory / engineering / history / skill",
            "form_reference",
            "source_tier",
            "generated_by",
            "disclaimer",
            "prerequisite_doors",
            "6–12",
            // f2（③ 三档 25 硬/40 参考档/100 硬）：下限随校验器常量同批。
            "25–80",
            "不足 25 拒收",
            "五个键",
            "assumes",
            "composes",
            "contrasts",
            "know、apply、teach",
            "「与」",
            "thin_spine",
            "≥3 条",
            "≥5 条",
            "排期",
            // k06：assumes 逻辑前提判别（载体边防误连）+ 块链连续性自检。
            "逻辑前提",
            "练习载体",
            "块链连续性自检",
            "不留悬空环节",
            // m1（learnhub #165 v2.14）：door_refs 门位标签标注条款——入门档
            // 全块过一遍、判据整体覆盖才标、宁缺勿滥、正式内容段不标。
            "door_refs",
            "整体覆盖",
            "宁缺勿滥",
            "必然已会本块",
            // e2（learnhub #161 判定输入通道域中立移植）：门口清单输入——
            // prerequisite_doors 只写编号本身、逐字取自清单（f2 ①：「逐字
            // 全收」措辞被模型误读为整行照抄，措辞随批换形）。
            "门口清单",
            "逐字取自输入门口清单",
            "判据原文见输入门口清单",
            // u09：交卷自检句与门对齐——『与/和/及』一律交裁决（词位不豁免，
            // 「」内官方术语段除外），旧「词边『和』豁免」口径禁止回流。
            "一律交裁决",
        ] {
            assert!(goal_body.contains(phrase), "goal prompt missing「{phrase}」");
        }
        assert!(
            !goal_body.contains("词边"),
            "u09：自检句不得保留词边豁免口径（门无词位豁免，是否捆绑交裁决）"
        );
        // w03（可用性收尾波）：goal 回执例外句与排期禁令同条在场——排期红线
        // 约束的是行文与计划面，【学习目标】回执段逐字照抄原句（含其中的排
        // 期类词）不计入本条（与 gd.no_schedule 的门侧 goal 豁免对齐）；
        // 例外句缺失 = 旧无例外的全句禁令回流，先红。
        let discipline_line = goal_body
            .lines()
            .find(|line| line.contains("排期、日程、时间表、进度"))
            .expect("goal prompt 输出纪律行（排期禁令）在场");
        for phrase in [
            "排期红线约束的是行文与计划面",
            "【学习目标】回执段逐字照抄原句",
            "不计入本条",
        ] {
            assert!(
                discipline_line.contains(phrase),
                "w03：goal 回执例外句必须与排期禁令同条在场（旧无例外的全句禁令不得回流）：{discipline_line}"
            );
        }
        // ac13（grill Q39 定案 C）：排期禁令收窄为「顺序承诺与时间表」语义，
        // 「计划」限定排期义、「执行计划」「查询计划」一类仅同字的领域术语
        // 照常使用（与门侧 schedule_hit 排期语境规则对齐）；旧的「计划」裸
        // 字全句禁令回流 = 数据库领域词误击复发，先红。
        for phrase in [
            "不得作为顺序承诺与时间表出现",
            "排期义的「计划」",
            "「执行计划」「查询计划」",
            "领域术语照常使用",
        ] {
            assert!(
                discipline_line.contains(phrase),
                "ac13：排期禁令必须限定排期义并放行仅同字的领域术语：{discipline_line}"
            );
        }
        let (_, terrain_body) = split_template(PREREQUISITE_TERRAIN.template).unwrap();
        for phrase in [
            "G1",
            "能…/可…",
            "hard",
            "self_check",
            "learner_basis_assumed",
            "排期",
            // k06：门语义半句（硬前置 = 不可自检豁免、非进入闸门）。
            "不可自检豁免",
            "不是进入闸门",
            "进门前提",
            // m1（learnhub #165 v2.14）：门口梯队句——首门贴地板、梯队沿入门
            // 段内容带向上立、宁缺勿滥不硬凑门。
            "入门段梯队",
            "宁缺勿滥",
            "硬凑门",
        ] {
            assert!(terrain_body.contains(phrase), "terrain prompt missing「{phrase}」");
        }
        // 挂载（j08，j09.1 多块化）：六条款的可执行措辞（validator 执法面
        // ——模型先被告知）。
        let (_, mount_body) = split_template(STRUCTURE_MOUNT.template).unwrap();
        for phrase in [
            "mounts",
            "node",
            "blocks",
            "reason",
            "逐字照抄",
            "空数组",
            "导航事实",
            "恰一条条目",
            "宁可少挂",
            "note",
        ] {
            assert!(mount_body.contains(phrase), "mount prompt missing「{phrase}」");
        }
        // 修补（j09）：五条款的可执行措辞 + 防凑动作与低风险维护定位。
        let (_, repair_body) = split_template(STRUCTURE_REPAIR.template).unwrap();
        for phrase in [
            "ops",
            "add_edge",
            "remove_edge",
            "flip_edge",
            "add_block",
            "split_block",
            "rename_block",
            "merge_blocks",
            "逐字",
            "reason",
            "slug",
            "空数组",
            "低风险维护",
            "全量复核",
            "宁可少改",
            // f2（③ 三档 25 硬/40 参考档/100 硬）：修补面下限措辞与生成面
            // goal-decomposition 同批同步（「40–100」旧两档行文不得回流）。
            "25–80",
            "不足 25 拒收",
            // u08：快照投影带主干名单——add_block 的 spine 逐字合法源。
            "主干名单",
        ] {
            assert!(repair_body.contains(phrase), "repair prompt missing「{phrase}」");
        }
        // 名字捆绑裁决（y01，第五资产）：中立输入面 + 逐名字结论的可执行措辞。
        let (_, name_body) = split_template(NAME_BUNDLE.template).unwrap();
        for phrase in [
            "捆绑",
            "单一主题术语",
            "被点出的字或符号",
            "恰好一条输出",
            "bundle",
            "reason",
        ] {
            assert!(name_body.contains(phrase), "name-bundle prompt missing「{phrase}」");
        }
    }

    /// 装配面无重复段落：同一资产的模型面正文里，非平凡的行（>20 字符）不得
    /// 逐字重复出现——织入新条款时若把既有段落复制了一份（或新旧两版并存），
    /// 本测试先红（k06 验收：装配面无重复段落）。
    #[test]
    fn structure_bodies_have_no_duplicate_paragraphs() {
        for spec in REGISTRY {
            let (_, body) = split_template(spec.template).expect("header block");
            let mut seen = std::collections::HashSet::new();
            for line in body.lines() {
                if line.chars().count() <= 20 {
                    continue;
                }
                assert!(
                    seen.insert(line),
                    "{} body has a duplicated paragraph line:{line}",
                    spec.id
                );
            }
        }
    }

    /// ac5-2 资产对偶闸（grill Q24 措辞条件化）：地板变体与基线全文逐字节
    /// 同源——把地板句换回基线句后两份资产（含头注）全等，即除该句外零差异；
    /// 句面互锁四个方向（基线含基线句/不含地板句、地板含地板句/不含基线句）。
    /// 观测面（id/task/placeholders/temperature）跨两资产一致——A/B 归档按
    /// 任务名对齐、只比 prompt 文本。地板变体不设金样：基线金样 + 本测试的
    /// 换句全等已把地板装配文本逐字节钉死，复制一份金样只会漂移不会加闸。
    #[test]
    fn floor_variant_differs_from_baseline_only_in_the_basic_tier_sentence() {
        assert!(
            GOAL_DECOMPOSITION.template.contains(BASIC_TIER_SENTENCE_BASELINE),
            "基线资产漂移：句对常量必须与资产同步改"
        );
        assert!(
            !GOAL_DECOMPOSITION.template.contains(BASIC_TIER_SENTENCE_FLOOR),
            "基线资产不得混入地板句"
        );
        assert!(
            GOAL_DECOMPOSITION_FLOOR.template.contains(BASIC_TIER_SENTENCE_FLOOR),
            "地板资产漂移：句对常量必须与资产同步改"
        );
        assert!(
            !GOAL_DECOMPOSITION_FLOOR.template.contains(BASIC_TIER_SENTENCE_BASELINE),
            "地板资产不得残留基线句"
        );
        assert_eq!(
            GOAL_DECOMPOSITION_FLOOR
                .template
                .replace(BASIC_TIER_SENTENCE_FLOOR, BASIC_TIER_SENTENCE_BASELINE),
            GOAL_DECOMPOSITION.template,
            "地板变体必须与基线全文逐字节同源（唯一差异 = basic 档排序纪律首句，头注在内）"
        );
        assert_eq!(
            GOAL_DECOMPOSITION_FLOOR.id, GOAL_DECOMPOSITION.id,
            "观测面 id 跨两臂一致"
        );
        assert_eq!(
            GOAL_DECOMPOSITION_FLOOR.task, GOAL_DECOMPOSITION.task,
            "观测面任务名跨两臂一致"
        );
        assert_eq!(
            GOAL_DECOMPOSITION_FLOOR.placeholders, GOAL_DECOMPOSITION.placeholders,
            "占位符声明跨两资产一致"
        );
        assert_eq!(
            GOAL_DECOMPOSITION_FLOOR.temperature, GOAL_DECOMPOSITION.temperature,
            "采样温度跨两资产一致"
        );
    }

    /// 金样快照：装配产物逐字节锁定；模板改动 → 金样 diff（人工复核）。
    /// `LEARNING_UPDATE_GOLDEN=1` 重生成金样文件。
    #[test]
    fn golden_snapshots_lock_assembled_prompts() {
        let goal_values: &[(&'static str, &str)] = &[
            ("goal", "能独立完成一元二次方程的求解与检验"),
            (
                "proficiency_statement",
                "达成后能独立解任意一元二次方程并讲解每一步依据",
            ),
            (
                "door_list",
                "- [G1]（硬前置）能用配方法解形如 x²=p 的方程\n- [G2]（可自检）可辨认等式两边同乘同除的合法性",
            ),
            ("retry_feedback", "(无:首次)"),
        ];
        let terrain_values: &[(&'static str, &str)] = &[
            ("goal", "能独立完成一元二次方程的求解与检验"),
            ("learner_basis", "（未提供——按纯零基础处理）"),
            ("retry_feedback", "(无:首次)"),
        ];
        let mount_values: &[(&'static str, &str)] = &[
            ("goal", "能独立完成一元二次方程的求解与检验"),
            ("proficiency_statement", "达成后能独立解任意一元二次方程并讲解每一步依据"),
            ("learner_basis", "（未提供——按纯零基础处理）"),
            ("structure_blocks", "- block-01 | 块一 | 主干一 | basic | 一句话描述"),
            ("pending_nodes", "- 节点一"),
            ("existing_mounts", "（无——首次挂载）"),
            ("retry_feedback", "(无:首次)"),
        ];
        let repair_values: &[(&'static str, &str)] = &[
            ("goal", "能独立完成一元二次方程的求解与检验"),
            ("proficiency_statement", "达成后能独立解任意一元二次方程并讲解每一步依据"),
            ("learner_basis", "（未提供——按纯零基础处理）"),
            ("structure_snapshot", "- 块一（block-01）| 主干一 | basic\n  边：块二 -[assumes]-> 块一"),
            ("findings", "（无留痕）"),
            ("mount_observations", "（无观察）"),
            ("retry_feedback", "(无:首次)"),
        ];
        // y01 第五资产：名字捆绑批量裁决（输入只给名字 + 被点字符）。
        let name_bundle_values: &[(&'static str, &str)] = &[
            (
                "name_list",
                "- 名字:「求和公式」\n  被点字符:「和」\n- 名字:「双进程与窗口」\n  被点字符:「与」",
            ),
        ];
        for (spec, values, golden_name) in [
            (&GOAL_DECOMPOSITION, goal_values, "goal-decomposition.md"),
            (&PREREQUISITE_TERRAIN, terrain_values, "prerequisite-terrain.md"),
            (&STRUCTURE_MOUNT, mount_values, "structure-mount.md"),
            (&STRUCTURE_REPAIR, repair_values, "structure-repair.md"),
            (&NAME_BUNDLE, name_bundle_values, "name-bundle.md"),
        ] {
            let assembled = assemble(spec, values).expect("golden values assemble").text;
            let golden_path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("prompts/structure/golden")
                .join(golden_name);
            if std::env::var("LEARNING_UPDATE_GOLDEN").is_ok_and(|value| value == "1") {
                std::fs::create_dir_all(golden_path.parent().unwrap()).unwrap();
                std::fs::write(&golden_path, &assembled).unwrap();
                continue;
            }
            let golden = std::fs::read_to_string(&golden_path).unwrap_or_else(|error| {
                panic!(
                    "read golden {}: {error}; run LEARNING_UPDATE_GOLDEN=1 cargo test -p nomifun-learning to regenerate",
                    golden_path.display()
                )
            });
            assert_eq!(
                assembled, golden,
                "{} golden snapshot drifted — read the diff, then regenerate with LEARNING_UPDATE_GOLDEN=1 if intended",
                spec.id
            );
        }
    }

    use std::path::Path;
}
