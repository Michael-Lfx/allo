//! Lesson content draft + deterministic audit — the lesson sibling of
//! `course_outline/draft.rs`. The agent builds one lesson's content through
//! patch ops (`set_document` / activity ops), every patch re-runs the
//! deterministic audit, and the finish gate re-audits live before the draft
//! converts into the generation stage's [`LessonOutput`].
//!
//! The audit reuses the fallback pipeline's rules verbatim — the document
//! contract (`validate_lesson_document`: length floor + three required
//! sections in order) and the activity rules (`validate_lesson_activities`:
//! count floors, reflection cap, per-kind shape) — inlined with
//! position-aware messages so one audit pass surfaces every finding.

use std::collections::{HashMap, HashSet};

use crate::generation::{
    LESSON_MAX_REFLECTION_ACTIVITIES, LESSON_MIN_ACTIVITIES, LESSON_MIN_OBJECTIVE_ACTIVITIES,
    LessonOutput, validate_lesson_document,
};
use crate::models::{
    ActivityKind, ActivityPack, ComplexityTier, SectionKind, SectionPack, VISUAL_OPTIONS,
    visual_menu_text,
};

use crate::course_outline::{SEV_DANGER, SEV_WARNING};

/// Hard cap on the activities a draft may hold: the design guidance is 3-5,
/// so anything near this cap is already off-script (the audit warns before
/// it ever blocks).
const MAX_ACTIVITIES: usize = 10;

// EST_BUDGET（k03）/ TIER_PRIORITY（u07）两开关的三件套住 `crate::switches`
//（u 系开关收拢面），此处再导出保持旧路径（本面调用与 ai-agent 经 crate
// 根的引用零改动）。
pub(crate) use crate::switches::{
    EST_BUDGET_SWITCH_ENV, TIER_PRIORITY_SWITCH_ENV, est_budget_enabled, est_budget_enabled_value,
    internal_marker_gate_enabled, tier_priority_enabled,
};

/// u07 节长预算锚映射：teaches 档位的**最高档** → 文字预算档（与提示词
/// `prose_budget_rules` 同源 [`ComplexityTier::prose_budget`]，禁止手写
/// 数字）——知道 = 低档、会用 = 中档、能教 = 高档；混档取最高（深度上限
/// 跟着最深概念走）；无档位（传统线/零 teaches）或档位标签不可识别 = 中
/// 档（不猜测）。上限 = 锚 × 2，由消费面（审计 warning）乘。
pub fn tier_prose_budget_cap(teaches_tiers: &[(String, String)]) -> usize {
    let tiers = teaches_tiers.iter().map(|(_, tier)| tier.trim());
    if tiers.clone().any(|tier| tier == "能教") {
        ComplexityTier::High.prose_budget()
    } else if tiers.clone().any(|tier| tier == "会用") {
        ComplexityTier::Mid.prose_budget()
    } else if tiers.clone().any(|tier| tier == "知道") {
        ComplexityTier::Low.prose_budget()
    } else {
        ComplexityTier::Mid.prose_budget()
    }
}

/// 图课时用户提示的「时长预算」行（k03）：est 是结构阶段给节点的尺寸锚，
/// 规划节容量与写作两阶段都对照它。行格式逐字固定——真机冒烟对观测存档
/// 机械 grep 这一串。
pub fn render_est_budget_line(est_minutes: i64) -> String {
    format!("- 时长预算：{est_minutes} 分钟（节点尺寸锚——规划与写作两阶段对照此预算）\n")
}

/// 「课程已知概念」行（Known Names，learnhub #177 输入面，域中立移植）：
/// 工作词边界的指称面——构件词边界与取材池条款的名单行。行格式逐字固定
/// （真机冒烟对观测存档机械 grep 这一串）；空名单整行省略（`None`，受众行
/// 省行先例同形）。
pub fn render_known_names_line(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| {
        format!(
            "课程已知概念（本课已教 ∪ 已会声明；工作词只能取自这里 ∪ 本节点 teaches，名单外的领域名词不引入）：{}\n",
            names.join("、")
        )
    })
}

/// teaches 档位行（D4，意图画像四角的深度角）：此前写作纪律「档位决定
/// 内容形态」引用的是模型读不到的值——本行让档位进输入面。空 teaches 整行
/// 省略；行格式逐字固定（冒烟机械 grep 面）。
pub fn render_teaches_tier_line(tiers: &[(String, String)]) -> Option<String> {
    (!tiers.is_empty()).then(|| {
        let rows = tiers
            .iter()
            .map(|(concept, tier)| format!("{concept}（{tier}）"))
            .collect::<Vec<_>>()
            .join("、");
        format!("节点档位（teaches 概念的深度锚——内容形态与练习形态按档位定）：{rows}\n")
    })
}

/// 先例（Precedent，learnhub #180 域中立移植）：本点涉及（teaches ∪
/// assumes）的非首现概念，先前已由祖先闭包内某学习点教出的对应关系——
/// 概念 + 教学节点显示名。首现概念不入（本点自己教）、声明-only 概念不入
/// （零节点）、跨课程不入（前置路径已承载跨课程视角）；正文全文回看（工具
/// 轮）是雾区，不在先例语义内。p02 双传收敛：节要点摘要由前置路径条目
/// 唯一承载，本结构只做概念归属映射。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LessonPrecedent {
    /// 该节点教出的本点涉及概念正名（多概念「、」连接；一条先例一个节点）。
    pub concept: String,
    /// 教学节点显示名。
    pub node_name: String,
}

/// 先例摘要块（#180 输入面）：已建立语境（记号/句式/方法）的生成侧视野。
/// p02 双传收敛：前置路径已带节要点，本块只做概念归属映射——概念归属 +
/// 用名纪律所需的最小事实，细节由前置路径承载。空先例整块省略（`None`）；
/// 块格式逐字固定（冒烟机械 grep 面）。
pub fn render_precedent_block(precedents: &[LessonPrecedent]) -> Option<String> {
    if precedents.is_empty() {
        return None;
    }
    let mut text = String::from(
        "已建立先例（本点涉及的非首现概念先前已由下列节点教出——沿用其已建立的语境与叫法，不重新讲授）：\n",
    );
    for precedent in precedents {
        text.push_str(&format!(
            "- 概念「{}」← 节点「{}」\n",
            precedent.concept, precedent.node_name
        ));
    }
    Some(text)
}

/// 前置路径块（p02 B 双头合并）：单一块头吸收原「前置契约」句——头部
/// 一处说清「概念已教到档位、不要重新讲授、条目要点是前置实际教过的内容」，
/// 档位标尺括注由 `crate::service::lesson::render_prerequisite_path` 保留
/// 一次。空/空白路径整块省略（`None`——起点节点走「没有前置」句）。
/// 块头逐字固定（冒烟机械 grep 面）。
pub fn render_prerequisite_path_block(path: &str) -> Option<String> {
    let path = path.trim();
    (!path.is_empty()).then(|| {
        format!(
            "前置路径（学习者到达本节点前应已掌握，按学习顺序；概念已由其他节点教到标注档位——不要重新讲授，只在必要时按该档位复述或引用。条目下的要点是各前置实际教过的内容——不要重复讲授）：\n{path}"
        )
    })
}

/// 图臂头两行（p02 C 空值行省略）：「学习目标」「程度声明」各自在值
/// 非空（trim 后）时渲染——结构快照无程度声明时不再渲出空行（真机 L4
/// 空值行噪声；known_names 行缺席省略同款先例）。
pub fn render_graph_goal_degree_lines(goal: &str, degree_statement: &str) -> String {
    let goal = goal.trim();
    let degree_statement = degree_statement.trim();
    let mut lines = String::new();
    if !goal.is_empty() {
        lines.push_str(&format!("学习目标：{goal}\n"));
    }
    if !degree_statement.is_empty() {
        lines.push_str(&format!("程度声明：{degree_statement}\n"));
    }
    lines
}

/// 「学习者基础声明」行（ac6-1）：课程行 `learner_basis` 进课时上下文的
/// 唯一渲染面——未声明（空/空白）整行省略（受众行/known_names 行省行先例
/// 同形）。行格式逐字固定（真机冒烟对观测存档机械 grep 这一串）。
pub fn render_learner_basis_line(learner_basis: &str) -> Option<String> {
    let basis = learner_basis.trim();
    (!basis.is_empty()).then(|| format!("学习者基础声明：{basis}\n"))
}

/// 图线无简报尾注（p02 C，真机 L33）：列项动态拼装——学习目标/程度声明
/// 各自在值非空（trim 后）时入列，空值项省略（不再指向空白程度声明）；
/// 「前置/后续节点段落」恒在场。列项间「、」相连、末项前用「与」。
pub fn render_graph_no_brief_note(goal: &str, degree_statement: &str) -> String {
    let goal = goal.trim();
    let degree_statement = degree_statement.trim();
    let mut items: Vec<&str> = Vec::new();
    if !goal.is_empty() {
        items.push("学习目标");
    }
    if !degree_statement.is_empty() {
        items.push("程度声明");
    }
    items.push("前置/后续节点段落");
    // 末项恒在场（恒 push）→ 列项非空是本函数不变量；原 slice match 的
    // `[] =>` 空分支不可达，删臂改以 pop 末项拼装（单项直取、多项「、」
    // 相连末项前「与」，输出逐字不变）。
    let last = items.pop().expect("「前置/后续节点段落」恒在场");
    let sentence = if items.is_empty() {
        last.to_owned()
    } else {
        format!("{}与{last}", items.join("、"))
    };
    format!("\n学习图节点没有课程简报：内容忠于{sentence}。\n")
}

/// 声明面骨架行（absorb-8 z03，learnhub #205 契约 v2.17）：节点 intent/
/// scope 声明的两行投影——「创建意图」行 + 「教学范围」行。任一字段缺席
/// 或空白（旧档 DB 默认空串）即省该行；两字段皆不在场 = 整段省略（`None`，
/// 旧行为零变化）。行格式逐字固定——真机冒烟对观测存档机械 grep 这一串；
/// 范围行尾注即 content-write「点名边界不构成引用」配对条款的输入面短句。
pub fn render_intent_scope_lines(
    intent: Option<&str>,
    scope: Option<&str>,
) -> Option<String> {
    let intent = intent.map(str::trim).filter(|intent| !intent.is_empty());
    let scope = scope.map(str::trim).filter(|scope| !scope.is_empty());
    if intent.is_none() && scope.is_none() {
        return None;
    }
    let mut lines = String::new();
    if let Some(intent) = intent {
        lines.push_str(&format!("创建意图：{intent}\n"));
    }
    if let Some(scope) = scope {
        lines.push_str(&format!(
            "教学范围：{scope}（范围外内容不教，越界点名不构成引用）\n"
        ));
    }
    Some(lines)
}

/// 超容自报归一（k03）：出现时按非空字符串收下（trim 后原样保留语义），
/// 空白串按缺席裁成 `None`——形状条款只查非空，**永不退稿**（learnhub
/// `extract_capacity_note` 同款；自报是自愿留痕，不是数量门）。
pub fn normalize_capacity_note(note: Option<&str>) -> Option<String> {
    note.map(str::trim)
        .filter(|note| !note.is_empty())
        .map(str::to_owned)
}

/// Grounding 片段的角色（t3 锚定纪律）：`Primary` = 大纲引用的主 source
/// （全文；检索命中**永不替换它**），`Supplement` = 检索命中扩读的相关文件
/// 片段。旧构造点（快照兜底/描述流）只有 primary。`Reference` = 图课课时
/// 动笔前的联网参考来源片段（ac16，ADR-0021）——不读库、出处是 URL，
/// 与库片段（文件路径）走不同的渲染面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExcerptRole {
    #[default]
    Primary,
    Supplement,
    Reference,
}

/// 参考来源的级别（ac16 严格三级，第一版只注入前两级）：`Official` =
/// 官方文档与标准（厂商文档 / 标准组织），`Encyclopedia` = 百科，
/// `General` = 一般网页与博客（**只记录不注入**——实测博客会带着课时的
/// 同款错误原样背书）。级别标签进提示词（「官方文档」/「百科」），参考
/// 锚定的窄声明条款按它取臂。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTier {
    Official,
    Encyclopedia,
    General,
}

impl SourceTier {
    /// 提示词与留痕里的级别标签。
    pub fn label(&self) -> &'static str {
        match self {
            SourceTier::Official => "官方文档",
            SourceTier::Encyclopedia => "百科",
            SourceTier::General => "一般网页",
        }
    }

    /// 留痕行里的机器名（lesson-sources.jsonl 的 tier 字段）。
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceTier::Official => "official",
            SourceTier::Encyclopedia => "encyclopedia",
            SourceTier::General => "general",
        }
    }
}

/// Grounding excerpt for the kb flow: the sampled file the lesson cites.
/// t3 扩为多片段：`path`/`text` 是兼容位（旧消费方只读这两个字段），
/// `kb_id`/`kb_name` 是库归属，`heading` 是检索命中的章节标题，`role`
/// 区分主引用与补充片段——补充片段靠这些字段可溯源（库+文件+章节）。
/// ac16 参考来源片段（`role = Reference`）复用同一形状：`path` 装 URL，
/// `source_title` 装页面标题，`source_tier` 装级别；库归属字段恒空。
#[derive(Debug, Clone)]
pub struct LessonExcerpt {
    /// 库内相对路径（primary = 大纲引用的 source 路径；Reference = 来源 URL）。
    pub path: String,
    /// 片段文本（primary = 主 source 全文，按片段预算截断）。
    pub text: String,
    /// 来源库 id（实时读库时才有；快照兜底与描述流为 `None`）。
    pub kb_id: Option<String>,
    /// 来源库名（提示词里可读的归属；与 `kb_id` 同来同去）。
    pub kb_name: Option<String>,
    /// 检索命中的章节标题（`search_bases` 的 `heading`；primary 恒为 `None`）。
    pub heading: Option<String>,
    /// 主引用 / 检索补充 / 联网参考来源。
    pub role: ExcerptRole,
    /// 参考来源级别（ac16；仅 `Reference` 在场，库片段恒 `None`）。
    pub source_tier: Option<SourceTier>,
    /// 参考来源页面标题（ac16；仅 `Reference` 在场，库片段恒 `None`）。
    pub source_title: Option<String>,
}

impl LessonExcerpt {
    /// 旧形状构造（path + text、无库归属）：快照兜底与旧消费方用。
    pub fn text_only(path: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            text: text.into(),
            kb_id: None,
            kb_name: None,
            heading: None,
            role: ExcerptRole::Primary,
            source_tier: None,
            source_title: None,
        }
    }

    /// 参考来源构造（ac16）：URL + 级别 + 页面标题 + 文本。库归属字段恒空
    /// ——参考来源的出处面是 URL，不是库/文件/章节。
    pub fn reference(
        url: impl Into<String>,
        tier: SourceTier,
        title: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            path: url.into(),
            text: text.into(),
            kb_id: None,
            kb_name: None,
            heading: None,
            role: ExcerptRole::Reference,
            source_tier: Some(tier),
            source_title: Some(title.into()),
        }
    }

    /// 参考来源片段判定（ac16 谓词形）：消费方按「库片段 vs 联网参考来源」
    /// 分面时用它，不直接比 role。
    pub fn is_reference(&self) -> bool {
        self.role == ExcerptRole::Reference
    }

    /// 提示词里的角色标签。
    pub fn role_label(&self) -> &'static str {
        match self.role {
            ExcerptRole::Primary => "主引用",
            ExcerptRole::Supplement => "补充片段",
            ExcerptRole::Reference => "参考来源",
        }
    }

    /// 片段出处标签（提示词与披露共用）：文件 + 库归属 + 命中章节。主引用
    /// 在快照兜底时没有库归属，只有文件——它是大纲引用的源，身份已明确。
    /// 参考来源（ac16）走 URL 面：级别 + 页面标题 + URL。
    pub fn provenance_label(&self) -> String {
        if self.role == ExcerptRole::Reference {
            let tier = self
                .source_tier
                .map(|tier| tier.label())
                .unwrap_or("参考来源");
            let title = self
                .source_title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or(self.path.as_str());
            return format!("{tier}「{title}」 {}", self.path);
        }
        let mut label = format!("文件 {}", self.path);
        let kb = self
            .kb_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| self.kb_id.as_deref());
        if let Some(kb) = kb {
            label.push_str(&format!("（知识库 {kb}）"));
        }
        if let Some(heading) = self
            .heading
            .as_deref()
            .map(str::trim)
            .filter(|heading| !heading.is_empty())
        {
            label.push_str(&format!(" 章节「{heading}」"));
        }
        label
    }
}

/// 学习图课程节点专属的生成上下文（beta）。传统课时恒为 `None`；为 Some
/// 时，引擎提示词以图语义段落（学习目标/学习范围/前置/后续）取代课程大纲
/// 段。概念网口径（ADR-0009）：前置段是本课 assumes 的概念与跨课程教这些
/// 概念的节点摘要；后续段是同课程位于本课之后的节点（衔接参照）。
#[derive(Debug, Clone)]
pub struct GraphLessonContext {
    /// 用户生成图时输入的学习目标。
    pub goal: String,
    /// 结构快照回执的程度声明（达成后能独立做成什么；learning_scope 列随
    /// 结构改造退役）。
    pub degree_statement: String,
    /// 预渲染：本课 assumes 的概念 + 跨课程教这些概念的节点摘要（离题最近
    /// 的教师优先，超长截断），让生成知道「学习者此刻已经会什么」。节点内
    /// 容是共享课程资产，不含任何用户个人进度。
    pub prerequisite_path: String,
    /// 预渲染：同课程位于本课之后的节点（衔接参照，非依赖关系），让生成
    /// 知道「要为哪些后续学习做衔接」。
    pub upcoming_nodes: String,
    /// 概念面（j07 读侧投影）：首现/非首现 + 引用名 + 活跃别名池的结构化
    /// 数据。`None` = 本节点无概念挂接（teaches/assumes 双空），概念面段
    /// 整体缺席。
    pub concept_faces: Option<GraphConceptFaces>,
    /// 节点尺寸锚（k03，learnhub #154）：结构阶段给本节点估的课时时长
    /// （分钟）。提示词「时长预算」行的唯一数据源——规划节容量与写作时
    /// 对照它；`None` = 无 est（allo 图节点列 NOT NULL DEFAULT，恒 Some）。
    pub est_minutes: Option<i64>,
    /// 课程已知概念（Known Names，learnhub #177 输入面，n3 D1 口径）：本
    /// 课程图全部节点 teaches ∪ 本课程已会声明（m2 锚表）的显示名并集，
    /// 升序稳定——内容工作词边界的指称面（构件词边界/取材池条款消费它）。
    /// `None` = 名单为空（整行省略，受众行省行先例同形）。
    pub known_names: Option<Vec<String>>,
    /// 本节点 teaches 概念的档位（D4，意图画像四角的深度角）：(概念正名,
    /// 中文档位) 有序对——此前写作纪律「档位决定内容形态」引用模型读不到
    /// 的值，本字段补上输入面。空 = 本节点零 teaches 挂接（行省略）。
    pub teaches_tiers: Vec<(String, String)>,
    /// 先例摘要（Precedent，learnhub #180）：按节点 id 升序稳定；空 =
    /// 无先例（块省略）。
    pub precedents: Vec<LessonPrecedent>,
    /// 节点创建意图（absorb-8 z03，learnhub #205 声明面）：节点诞生即声明
    /// 的「为什么有这个点」一句话——骨架行「创建意图」行的唯一数据源；
    /// `None` = 旧档未声明（DB 空串折叠，行省略）。
    pub intent: Option<String>,
    /// 节点教学范围（absorb-8 z03）：「教什么/教到哪/明确不碰什么」的边界
    /// 声明——声明优先条款的边界第一真相 + `scope_findings` 词面核对的
    /// 提取源；`None`/空 = 旧档未声明（行省略 + 零扫描）。
    pub scope: Option<String>,
    /// 课程行基础声明（ac6-1，ADR-0020 单源）：学习者在建课时自述的已有
    /// 基础——课时上下文「学习者基础声明：」行与基础语域（R11 换臂）的
    /// 唯一事实源。空串 = 未声明（行省略，R11 恒基线）；**无兜底**：地形
    /// 回执 `learner_basis_assumed` 是假定起点（呈现面），永不回灌作声明。
    pub learner_basis: String,
    /// 节点行难度档位（`learning_lessons.difficulty`，1-5：2 入门缺省、
    /// 3 进阶、4-5 形式化/证明类）。ac7 Q34 适用域门槛的输入面——结构对
    /// 节点深度的标注，与 teaches 档位（掌握深度角）是两把不同的尺子。
    /// `None` = 取值不可表示（列异常）；传统课时无图上下文。
    pub node_difficulty: Option<u8>,
}

/// 概念面读侧投影（二轮 g2 / j07）：首现判定（祖先闭包不动点，零新存储）
/// + 引用名开讲（j04 ref_name 落库）+ 投影词表（活跃别名池）。结构化承载
/// ——提示词渲染与审计观察条（用名一致性/首现引入）共用同一事实源。
#[derive(Debug, Clone, Default)]
pub struct GraphConceptFaces {
    /// 首现概念（正名）：本节点 teaches 中不在祖先闭包已教集合里的——
    /// 先情境引入再给正式定义。
    pub first_seen: Vec<String>,
    /// 非首现概念（正名）：祖先闭包已教过——一两句回收即可，不重新讲授。
    pub returning: Vec<String>,
    /// 引用名（节点挂接时模型实际用名）→ 正名；仅列与正名不同的条目。
    /// 正文以引用名开讲，正名只在首次出现时括注。
    pub ref_names: Vec<(String, String)>,
    /// 正名 → 活跃别名（投影词表，R3）：旧叫法正文不使用，必要时括注帮
    /// 学习者辨认。
    pub aliases: Vec<(String, Vec<String>)>,
}

impl GraphConceptFaces {
    /// 是否携带任何事实（全空 = 概念面段缺席）。
    pub fn is_empty(&self) -> bool {
        self.first_seen.is_empty()
            && self.returning.is_empty()
            && self.ref_names.is_empty()
            && self.aliases.is_empty()
    }

    /// 渲染进节点内容生成上下文的「概念面」段（含 R2/R5 条款——概念面
    /// 条款只进图节点路径，本渲染即其唯一落点）。别名行措辞随
    /// `NOMI_LEARNING_ALIAS_WORDING` 取臂（进程读数——单节重写
    /// `service::lesson` 与 ai-agent `lesson_user_text` 两个装配点同臂）；
    /// 纯函数臂见 [`Self::render_text_with_alias_wording`]（测试不触进程
    /// env）。
    pub fn render_text(&self) -> String {
        self.render_text_with_alias_wording(crate::alias_wording_enabled())
    }

    /// 别名行措辞的取值注入臂（ac14 item 2，纯函数——同进程双臂可测）：
    /// - off 臂 = 基线逐字：别名行「现用名 X（旧称：a/b）」+「必要时括注
    ///   一次」指令（p02 D 方向化措辞）。真机 ac7 样本《读写反依赖》实证
    ///   模型把「旧称：」标签格式照抄进正文（「旧称 write skew /
    ///   first-updater-wins」）——病灶在标签本身，不在指令强度。
    /// - on 臂 = 标签格式整段退场：别名行「现用名 X（别处也叫 a / b）」+
    ///   指令改「正文只用现用名……首次出现时可以括注『亦称 X』一次，不要
    ///   把别名清单抄进正文」；on 臂全段零「旧称」子串（测试钉——ac14(1)
    ///   泄露门若扩到标签措辞，两者不互搏）。
    pub fn render_text_with_alias_wording(&self, alias_wording: bool) -> String {
        let mut lines = vec![
            "概念面（本节点要教的概念如何登场——只约束本节点 teaches 的概念）：".to_owned(),
            "- 登场纪律：首现概念先用情境引出再给正式定义；非首现概念一两句话回收即可，不重新讲授。".to_owned(),
            "- 用名纪律：正文以本节点标注的名字开讲（前置路径标了引用名的用引用名），正名只在首次出现时括注一次；同一概念从头到尾用同一个名字，不混用别名。".to_owned(),
        ];
        if !self.first_seen.is_empty() {
            lines.push(format!("- 首现（先引入再定义）：{}", self.first_seen.join("、")));
        }
        if !self.returning.is_empty() {
            lines.push(format!(
                "- 非首现（前置已教过，简短回收）：{}",
                self.returning.join("、")
            ));
        }
        if !self.ref_names.is_empty() {
            let rows = self
                .ref_names
                .iter()
                .map(|(reference, canonical)| format!("{reference}（正名：{canonical}）"))
                .collect::<Vec<_>>()
                .join("；");
            lines.push(format!("- 引用名（正文用它开讲）：{rows}"));
        }
        if !self.aliases.is_empty() {
            if !alias_wording {
                // p02 D 方向化措辞：「本课现用名（旧称：…）」——首现概念与
                // 旧叫法并读不再可能误读（旧「X 又叫 Y + 正文不使用」的方向
                // 读法易误伤首现概念）；数据面零改动（aliases 仍为活跃别名池
                // 投影）。
                let rows = self
                    .aliases
                    .iter()
                    .map(|(canonical, aliases)| {
                        format!("{canonical}（旧称：{}）", aliases.join("/"))
                    })
                    .collect::<Vec<_>>()
                    .join("；");
                lines.push(format!(
                    "- 本课现用名（别处可能见过的旧叫法正文不使用，必要时括注一次帮助辨认）：{rows}"
                ));
            } else {
                // ac14 item 2：标签格式（「旧称：」）整段退场——现用名方向
                // 不变（「本课现用名」行头照旧），别名降为辨认线索（「别处
                // 也叫」），并明令不抄清单。
                let rows = self
                    .aliases
                    .iter()
                    .map(|(canonical, aliases)| {
                        format!("现用名 {canonical}（别处也叫 {}）", aliases.join(" / "))
                    })
                    .collect::<Vec<_>>()
                    .join("；");
                lines.push(format!(
                    "- 本课现用名（正文只用现用名；学习者可能在别处见过别的叫法，首次出现时可以括注『亦称 X』一次，不要把别名清单抄进正文）：{rows}"
                ));
            }
        }
        lines.join("\n")
    }
}

/// The lesson context an engine generates content for: course/module/lesson
/// coordinates and the grounding (the cited excerpt for the kb flow, the
/// course brief for the description flow). Built by `generate_lesson_content`
/// from the persisted course snapshot.
#[derive(Debug, Clone)]
pub struct LessonGenerationContext {
    /// 课时行 id——草稿按它挂到课时（断点续跑的查找键：重试时定位到
    /// 仍存活的草稿接着跑，而不是从零重建）。
    pub lesson_id: String,
    pub course_title: String,
    /// Description-flow grounding (kb-flow lessons ground in `excerpt`).
    pub course_description: String,
    pub module_title: String,
    pub module_index: usize,
    pub lesson_title: String,
    pub lesson_index: usize,
    pub total_lessons: usize,
    pub next_lesson_title: Option<String>,
    pub purpose: String,
    /// Kb-flow grounding；`None` on the description flow. 兼容位：主引用
    /// （或快照兜底摘录）——新消费方请用 [`LessonGenerationContext::grounding`]。
    pub excerpt: Option<LessonExcerpt>,
    /// 多片段 grounding（t3）：primary 在前（主 source 全文），其后是按相关度
    /// 排序的检索补充片段。空 = 回退兼容位 `excerpt`（旧构造点只填它）。
    pub excerpts: Vec<LessonExcerpt>,
    /// Pre-rendered full course outline with the current lesson marked — the
    /// anti-duplication / no-scope-creep reference shared by both pipelines.
    pub outline_tree: String,
    /// Pre-rendered prev/next lesson reference (title/purpose/truncated
    /// excerpt); empty when there is nothing to reference.
    pub adjacent_context: String,
    /// 学习图节点专属上下文；传统课时恒为 `None`。
    pub graph: Option<GraphLessonContext>,
    /// 用户目标（t1，传统课程）：课程行 learning_goal 的全文——目标即课程
    /// 的意图，写作时始终对照；旧课程（无目标）恒为 `None`。学习图节点的
    /// 目标在 `graph.goal` 里，本字段不重复承载。
    pub goal: Option<String>,
    /// 防超纲黑名单：传统课时已随概念契约下线（恒空）；学习图节点预渲染
    /// 下游节点标题清单。空 = 无。由上下文构造方决定原料,提示词统一消费。
    pub forbidden_concepts: String,
    /// 相位耗时读数（e1）：长任务注册表派发的 LLM 用量累计句柄——引擎侧的
    /// provider 计数装饰器每次 LLM 调用后上报（调用数 + 输入/输出字符量），
    /// 注册表在 finish 行聚合落 `learning-tasks.jsonl`。`None` = 无读数
    /// （测试/旧构造点缺省；观测面缺席零语义）。
    pub usage: Option<crate::completer::LlmUsageMeter>,
    /// 门面重试环的反馈槽（e4，learnhub contentgen facade 的 retry_feedback
    /// 同职能）：上次尝试因瞬断中断时，重试环在这里写下「第几次尝试、为何
    /// 中断、已写好的节不要重写」；续跑开场（[`crate::lesson_draft`] 渲染面）
    /// 把它注入用户轮。首试恒 `None`。
    pub retry_feedback: Option<String>,
}

impl LessonGenerationContext {
    /// Grounding 片段全集（t3）：`excerpts` 优先，空时回退兼容位 `excerpt`
    /// ——旧构造点（只填 `excerpt`）与新构造点（两个都填，值一致）都得到
    /// 正确结果，消费方只有一个读取入口。
    pub fn grounding(&self) -> Vec<&LessonExcerpt> {
        if self.excerpts.is_empty() {
            self.excerpt.iter().collect()
        } else {
            self.excerpts.iter().collect()
        }
    }

    /// 清空全部 grounding（兼容位与多片段一起清）。agent 循环的历史清理点
    /// （检不到源、图节点等）统一走这里，避免两处状态漂移。
    pub fn clear_grounding(&mut self) {
        self.excerpt = None;
        self.excerpts.clear();
    }
}

/// One deterministic audit finding. `severity` uses the shared vocabulary
/// (`SEV_DANGER` blocks the finish gate, `SEV_WARNING` is advisory).
/// `section_key` is populated whenever the finding targets a specific planned
/// section (e.g. `section_invalid`, `scope_boundary_hit`, `section_body_missing`),
/// giving consumers an exact single-source match instead of message parsing.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LessonFinding {
    pub severity: &'static str,
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_key: Option<String>,
}

/// One lesson's in-memory draft. Short-lived (same lifecycle as the outline
/// drafts): `finish_lesson_draft` is the single publish path.
#[derive(Debug, Clone)]
pub struct LessonDraft {
    pub context: LessonGenerationContext,
    /// The study document (plain Markdown, no JSON wrapper) — the legacy
    /// single-document shape. `None` when the draft is sectioned.
    pub document: Option<String>,
    pub estimated_minutes: i64,
    pub activities: Vec<ActivityPack>,
    /// 分节契约（ADR-0002）：大纲清单 + 已写节正文。`set_section_manifest`
    /// 规划节型，`set_section_body` 逐节写入——agent loop 的「分职责轮次」，
    /// 每节一次工具调用，注意力集中在单一学习单元上。
    pub section_manifest: Option<Vec<SectionPack>>,
    /// section_key → (正文, 计划)。正文经节级质检后才入表。
    pub section_bodies: HashMap<String, (String, Option<SectionPack>)>,
    /// 超容自报（k03）：规划阶段模型对照时长预算写下的如实留痕；`None`
    /// = 未自报（缺席合法）。只进报告面与观察条，不参与任何 gate。
    pub capacity_note: Option<String>,
    /// Bumps once per accepted op — the repair loop's "did the model touch
    /// anything" signal.
    pub revision: usize,
    pub findings: Vec<LessonFinding>,
    /// f3 viz lint 事件计数：op 接纳面打回（lint 违约被拒）与终检剔除累计
    /// ——经 to_output 穿出，publish 帧披露（smoke viz_lint_events 读数）。
    viz_lint_events: usize,
    /// f3 终检系统剔块降声明的节 key（to_output 穿出 → 落库 degraded 列，
    /// service/lesson.rs persist 先例）。清单序。
    degraded_keys: Vec<String>,
}

/// Patch ops for a lesson draft. Tagged `{"op": "..."}` over the wire like
/// the outline ops. Activity positions are 0-based indices into the list at
/// the moment the op applies; ops execute in array order.
///
/// `add_activity` and `update_activity` accept BOTH the flattened single-level
/// shape (`{"op": "add_activity", "kind": "...", ...}` — recommended, avoids
/// nested `}}` drops on flash models) and the legacy nested shape
/// (`{"op": "add_activity", "activity": {"kind": "...", ...}}`). The flat
/// shape is the contract advertised in `PATCH_ACTIVITIES_DESCRIPTION`
/// (nomifun-ai-agent's `ls_patch_activities` tool); the nested shape is a
/// backward-compat alias retained so older prompts and persisted sessions
/// keep deserializing. Extraction lives in one place — see
/// [`activity_payload`] below the `Deserialize` impl.
#[derive(Debug, Clone)]
pub enum LessonOp {
    SetDocument {
        document: String,
    },
    /// 规划分节清单（整组替换；重规划时已写正文按 section_key 保留）。
    SetSectionManifest {
        sections: Vec<SectionPack>,
        /// 节点意图超载信号（k03/#178 换血）：先砍雄心再砍内容仍收敛不住
        /// 「时长预算」时必写、指名超载原因（上游 est 复议的信号）；预算内
        /// 收敛整键省略（缺席合法，形状面照旧只查非空）。
        capacity_note: Option<String>,
    },
    /// 写入一节正文；该节已存在时整体替换。
    SetSectionBody {
        section_key: String,
        body: String,
    },
    SetEstimatedMinutes {
        minutes: i64,
    },
    AddActivity {
        activity: ActivityPack,
    },
    UpdateActivity {
        position: usize,
        activity: ActivityPack,
    },
    RemoveActivity {
        position: usize,
    },
}

impl<'de> serde::Deserialize<'de> for LessonOp {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let op = map
            .remove("op")
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or_else(|| serde::de::Error::missing_field("op"))?;
        match op.as_str() {
            "set_document" => {
                #[derive(serde::Deserialize)]
                struct Args {
                    document: String,
                }
                let Args { document } = serde_json::from_value(serde_json::Value::Object(map))
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::SetDocument { document })
            }
            "set_section_manifest" => {
                #[derive(serde::Deserialize)]
                struct Args {
                    sections: Vec<SectionPack>,
                    #[serde(default)]
                    capacity_note: Option<String>,
                }
                let Args {
                    sections,
                    capacity_note,
                } = serde_json::from_value(serde_json::Value::Object(map))
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::SetSectionManifest {
                    sections,
                    capacity_note,
                })
            }
            "set_section_body" => {
                #[derive(serde::Deserialize)]
                struct Args {
                    section_key: String,
                    body: String,
                }
                let Args { section_key, body } =
                    serde_json::from_value(serde_json::Value::Object(map))
                        .map_err(serde::de::Error::custom)?;
                Ok(Self::SetSectionBody { section_key, body })
            }
            "set_estimated_minutes" => {
                #[derive(serde::Deserialize)]
                struct Args {
                    minutes: i64,
                }
                let Args { minutes } = serde_json::from_value(serde_json::Value::Object(map))
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::SetEstimatedMinutes { minutes })
            }
            "add_activity" => {
                let activity: ActivityPack = serde_json::from_value(activity_payload(&mut map))
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::AddActivity { activity })
            }
            "update_activity" => {
                let position_value = map
                    .remove("position")
                    .ok_or_else(|| serde::de::Error::missing_field("position"))?;
                let position: usize =
                    serde_json::from_value(position_value).map_err(serde::de::Error::custom)?;
                let activity: ActivityPack = serde_json::from_value(activity_payload(&mut map))
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::UpdateActivity { position, activity })
            }
            "remove_activity" => {
                #[derive(serde::Deserialize)]
                struct Args {
                    position: usize,
                }
                let Args { position } = serde_json::from_value(serde_json::Value::Object(map))
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::RemoveActivity { position })
            }
            other => Err(serde::de::Error::unknown_variant(
                other,
                &[
                    "set_document",
                    "set_section_manifest",
                    "set_section_body",
                    "set_estimated_minutes",
                    "add_activity",
                    "update_activity",
                    "remove_activity",
                ],
            )),
        }
    }
}

/// Activity payload extraction shared by the `add_activity` / `update_activity`
/// arms (dual-shape contract — see the `LessonOp` doc above): a non-null
/// nested `{"activity": {...}}` key wins — the legacy backward-compat alias
/// retained for older prompts and persisted sessions; otherwise the remaining
/// flat single-level map IS the payload, the shape advertised in
/// `PATCH_ACTIVITIES_DESCRIPTION` (nomifun-ai-agent). Stray unknown keys like
/// `position` are ignored naturally by `ActivityPack` while required fields
/// (e.g. `kind`) stay strict. Consumes the map so the caller cannot
/// re-read stale keys afterwards.
fn activity_payload(map: &mut serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
    match map.remove("activity").filter(|value| !value.is_null()) {
        Some(nested) => nested,
        None => serde_json::Value::Object(std::mem::take(map)),
    }
}

impl LessonOp {
    fn name(&self) -> &'static str {
        match self {
            Self::SetDocument { .. } => "set_document",
            Self::SetSectionManifest { .. } => "set_section_manifest",
            Self::SetSectionBody { .. } => "set_section_body",
            Self::SetEstimatedMinutes { .. } => "set_estimated_minutes",
            Self::AddActivity { .. } => "add_activity",
            Self::UpdateActivity { .. } => "update_activity",
            Self::RemoveActivity { .. } => "remove_activity",
        }
    }
}

/// Draft snapshot returned by `ls_start` — everything the model needs to
/// start working without re-asking for context.
#[derive(Debug, serde::Serialize)]
pub struct LessonDraftView {
    pub draft_id: String,
    pub course_title: String,
    pub module_title: String,
    pub lesson_title: String,
    pub purpose: String,
    /// `excerpt:<path>` for the kb flow, `course_brief` for the description
    /// flow (the grounding text itself rode in on the engine's user turn).
    pub grounding: String,
    pub revision: usize,
}

/// One activity in the inspect view: position + kind + prompt head, so the
/// model can address `update_activity`/`remove_activity` precisely.
#[derive(Debug, serde::Serialize)]
pub struct LessonActivitySummary {
    pub position: usize,
    pub kind: String,
    pub prompt: String,
}

/// 一节已写正文的摘要（e1 段级续跑）：key + 非空字符数。inspect 视图与续
/// 跑开场共用的「哪些节已落库」读数——字符数与节级质检长度口径一致。
#[derive(Debug, serde::Serialize)]
pub struct LessonSectionBodySummary {
    pub section_key: String,
    pub chars: usize,
}

/// Overview for `ls_inspect`: document shape, activity list and the fresh
/// audit findings.
#[derive(Debug, serde::Serialize)]
pub struct LessonInspectView {
    pub revision: usize,
    pub document_written: bool,
    /// Non-whitespace characters — the same counting the length floor uses.
    pub document_chars: usize,
    /// The document's `## ` heading lines in order.
    pub document_sections: Vec<String>,
    pub estimated_minutes: i64,
    /// 超容自报（k03）：规划时对照时长预算的自报留痕；缺席 = 未自报。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity_note: Option<String>,
    /// 分节契约的逐节正文状态（e1 段级续跑读数）：已落库正文各节的 key 与
    /// 非空字符数，按清单序；单篇旧草稿为空。续跑开场据此告诉模型「已写的
    /// 节就在草稿里」——段级幂等跳过的判定面也读这里。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub section_bodies: Vec<LessonSectionBodySummary>,
    pub activities: Vec<LessonActivitySummary>,
    pub findings: Vec<LessonFinding>,
}

impl LessonInspectView {
    /// Whether `section_key` currently carries any `danger`-level audit finding
    /// (e.g. `scope_boundary_hit` or `section_invalid`). Used by the generation
    /// loop's `ls_set_section_body` to permit in-place fixes on flagged sections
    /// while keeping clean written sections idempotently skipped (ac3 Step 2).
    pub fn has_section_danger(&self, section_key: &str) -> bool {
        self.findings.iter().any(|finding| {
            finding.severity == SEV_DANGER && finding.section_key.as_deref() == Some(section_key)
        })
    }
}

/// One rejected op with its reason (accepted ops summarize what changed).
#[derive(Debug, serde::Serialize)]
pub struct LessonRejectedOp {
    pub op: String,
    pub reason: String,
}

/// Per-op verdicts plus a fresh audit snapshot — the `ls_patch_activities`
/// / `ls_set_document` return shape.
#[derive(Debug, serde::Serialize)]
pub struct LessonPatchReport {
    pub revision: usize,
    pub accepted: Vec<String>,
    pub rejected: Vec<LessonRejectedOp>,
    pub findings: Vec<LessonFinding>,
}

impl LessonDraft {
    pub fn new(context: LessonGenerationContext) -> Self {
        // est 铸值（k03/#178）：图节点带 est 时草稿 estimated_minutes 直接
        // 以节点尺寸锚开盘（learnhub frontmatter est_minutes 铸值同源）——
        // 模型仍可用 set_estimated_minutes 复议；传统课时维持旧默认 10。
        // 开关 off 臂回退旧默认（时长预算面整体回退）。
        let estimated_minutes = if est_budget_enabled() {
            context
                .graph
                .as_ref()
                .and_then(|graph| graph.est_minutes)
                // 草稿键值域 1-240（set_estimated_minutes 同款）；越界 est 不铸。
                .filter(|est| (1..=240).contains(est))
                .unwrap_or(10)
        } else {
            10
        };
        let mut draft = Self {
            context,
            document: None,
            estimated_minutes,
            activities: Vec::new(),
            section_manifest: None,
            section_bodies: HashMap::new(),
            capacity_note: None,
            revision: 0,
            findings: Vec::new(),
            viz_lint_events: 0,
            degraded_keys: Vec::new(),
        };
        draft.refresh_audit();
        draft
    }

    pub fn view(&self, draft_id: &str) -> LessonDraftView {
        LessonDraftView {
            draft_id: draft_id.to_owned(),
            course_title: self.context.course_title.clone(),
            module_title: self.context.module_title.clone(),
            lesson_title: self.context.lesson_title.clone(),
            purpose: self.context.purpose.clone(),
            grounding: {
                // 披露多片段结构（t3）：主引用路径 + 补充片段计数。ac16
                // 参考来源片段不进披露（图节点草稿的 disclosure 保持
                // 「course_brief」基线——来源留痕走 lesson-sources.jsonl），
                // 计数也只数库片段。
                let kb_fragments: Vec<&LessonExcerpt> = self
                    .context
                    .grounding()
                    .into_iter()
                    .filter(|excerpt| !excerpt.is_reference())
                    .collect();
                match kb_fragments.first() {
                    Some(excerpt) => {
                        let supplements = kb_fragments.len().saturating_sub(1);
                        if supplements > 0 {
                            format!("excerpt:{} +{supplements} 补充", excerpt.path)
                        } else {
                            format!("excerpt:{}", excerpt.path)
                        }
                    }
                    None => "course_brief".into(),
                }
            },
            revision: self.revision,
        }
    }

    /// Apply a batch of ops in order; each accepted op bumps the revision.
    /// Positions refer to the activity list at the moment the op applies.
    pub fn apply_ops(&mut self, ops: Vec<LessonOp>) -> LessonPatchReport {
        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        for op in ops {
            let op_name = op.name().to_owned();
            match self.apply_one(op) {
                Ok(summary) => {
                    self.revision += 1;
                    accepted.push(summary);
                }
                Err(reason) => rejected.push(LessonRejectedOp {
                    op: op_name,
                    reason,
                }),
            }
        }
        self.refresh_audit();
        LessonPatchReport {
            revision: self.revision,
            accepted,
            rejected,
            findings: self.findings.clone(),
        }
    }

    fn apply_one(&mut self, op: LessonOp) -> Result<String, String> {
        match op {
            LessonOp::SetDocument { document } => {
                let trimmed = document.trim().to_owned();
                if trimmed.is_empty() {
                    return Err("document must not be empty".into());
                }
                let chars = trimmed.chars().filter(|c| !c.is_whitespace()).count();
                self.document = Some(trimmed);
                Ok(format!("document replaced ({chars} non-whitespace characters)"))
            }
            LessonOp::SetSectionManifest {
                sections,
                capacity_note,
            } => {
                if sections.is_empty() {
                    return Err("section manifest must not be empty".into());
                }
                // f3：degraded 是终检系统 mutation 的节级标记，模型 op 不得
                // 走私（demo 硬门豁免只属于终检兜底面）——op 入口统一清零。
                let mut sections = sections;
                sections
                    .iter_mut()
                    .for_each(|section| section.degraded = false);
                let mut seen = HashSet::new();
                for (index, section) in sections.iter().enumerate() {
                    if section.title.trim().is_empty() {
                        return Err(format!(
                            "section {} has an empty title",
                            section.section_key
                        ));
                    }
                    if !seen.insert(section.section_key.as_str()) {
                        return Err(format!(
                            "duplicate section key {}",
                            section.section_key
                        ));
                    }
                    if section.kind == SectionKind::Practice && index != sections.len() - 1 {
                        return Err(
                            "the practice section must be the last section (exactly one)".into()
                        );
                    }
                    if matches!(
                        section.kind,
                        SectionKind::Concept | SectionKind::Example | SectionKind::Demo
                    ) {
                        if !VISUAL_OPTIONS.contains(&section.visual.trim()) {
                            return Err(format!(
                                "section {} ({}) must declare its planned visual, one of: {}",
                                section.section_key,
                                section.kind.label(),
                                VISUAL_OPTIONS.join(" / ")
                            ));
                        }
                    }
                    // Keep already-written bodies whose key survives the replan.
                    if let Some((body, _)) = self.section_bodies.get(&section.section_key) {
                        let body = body.clone();
                        self.section_bodies.insert(
                            section.section_key.clone(),
                            (body, Some(section.clone())),
                        );
                    }
                }
                if !sections.last().is_some_and(|section| section.kind == SectionKind::Practice) {
                    return Err(
                        "the manifest must close with exactly one practice section as its last section"
                            .into(),
                    );
                }
                self.section_manifest = Some(sections);
                // sr1：整组替换的真语义——清单外键的已写正文一并驱逐。重排
                // 换键（返工轮换名重规划）若不清孤儿，发布会把新旧两套节一
                // 并落库（9 节重复课时页实锤：G1-R 真实课程重生臂）。「已写
                // 正文按 key 保留」只属于幸存键（上方循环已搬运 planned）。
                let manifest_keys: std::collections::HashSet<&str> = self
                    .section_manifest
                    .as_ref()
                    .expect("manifest just set")
                    .iter()
                    .map(|section| section.section_key.as_str())
                    .collect();
                self.section_bodies
                    .retain(|key, _| manifest_keys.contains(key.as_str()));
                // 超容自报（k03）：只收下非空自报；开关 off 时按缺席处理
                // （旧行为）——形状条款零内容拦截，恶劣值裁 None 不退稿。
                self.capacity_note = if est_budget_enabled() {
                    normalize_capacity_note(capacity_note.as_deref())
                } else {
                    None
                };
                Ok("section manifest planned (write each body with set_section_body)".into())
            }
            LessonOp::SetSectionBody { section_key, body } => {
                let trimmed = body.trim().to_owned();
                if trimmed.is_empty() {
                    return Err("section body must not be empty".into());
                }
                // The manifest comes first: the kind's quality gate (length
                // floor, demo visualization, practice brevity) needs it.
                let planned = self
                    .section_manifest
                    .as_ref()
                    .and_then(|manifest| {
                        manifest
                            .iter()
                            .find(|section| section.section_key == section_key)
                    })
                    .cloned()
                    .ok_or_else(|| {
                        format!(
                            "section {section_key} is not in the manifest — call set_section_manifest first"
                        )
                    })?;
                let candidate = SectionPack {
                    section_key: section_key.clone(),
                    kind: planned.kind,
                    title: planned.title.clone(),
                    points: planned.points.clone(),
                    visual: planned.visual.clone(),
                    body_md: crate::generation::fix_mermaid_quotes(&trimmed),
                    degraded: false,
                };
                // f3 lint 打回通道（4.2）：lint 并入 validate_body，坏块 op 在
                // 接纳面被拒（拒绝理由含定位与处置指引）→ 模型重提或改申报；
                // 事件计数穿出 publish 帧（viz_lint_events 读数）。
                self.viz_lint_events +=
                    crate::models::lint_visual_blocks(&candidate.body_md).len();
                candidate.validate_body()?;
                let existed = self.section_bodies.contains_key(&section_key);
                let report_key = section_key.clone();
                let fixed = candidate.body_md.clone();
                self.section_bodies
                    .insert(section_key, (fixed, Some(planned)));
                Ok(format!(
                    "section {report_key} body {} ({chars} non-whitespace characters)",
                    if existed { "replaced" } else { "written" },
                    chars = candidate.body_md.chars().filter(|c| !c.is_whitespace()).count()
                ))
            }
            LessonOp::SetEstimatedMinutes { minutes } => {
                if !(1..=240).contains(&minutes) {
                    return Err(format!(
                        "estimated_minutes must be 1-240, got {minutes}"
                    ));
                }
                self.estimated_minutes = minutes;
                Ok(format!("estimated_minutes set to {minutes}"))
            }
            LessonOp::AddActivity { activity } => {
                if self.activities.len() >= MAX_ACTIVITIES {
                    return Err(format!(
                        "lesson already holds {} activities (cap {MAX_ACTIVITIES}); remove one first",
                        self.activities.len()
                    ));
                }
                let position = self.activities.len();
                self.activities.push(activity);
                Ok(format!("activity added at position {position}"))
            }
            LessonOp::UpdateActivity { position, activity } => {
                if position >= self.activities.len() {
                    return Err(format!(
                        "position {position} out of range (lesson holds {} activities, positions 0..{})",
                        self.activities.len(),
                        self.activities.len()
                    ));
                }
                self.activities[position] = activity;
                Ok(format!("activity at position {position} replaced"))
            }
            LessonOp::RemoveActivity { position } => {
                if position >= self.activities.len() {
                    return Err(format!(
                        "position {position} out of range (lesson holds {} activities, positions 0..{})",
                        self.activities.len(),
                        self.activities.len()
                    ));
                }
                self.activities.remove(position);
                Ok(format!("activity at position {position} removed"))
            }
        }
    }

    pub fn refresh_audit(&mut self) {
        let document = self.document.clone();
        let estimated_minutes = self.estimated_minutes;
        let activities = self.activities.clone();
        let section_manifest = self.section_manifest.clone();
        let section_bodies = self.section_bodies.clone();
        let capacity_note = self.capacity_note.clone();
        self.findings = audit_findings(
            &self.context,
            document.as_deref(),
            estimated_minutes,
            &activities,
            section_manifest.as_deref(),
            &section_bodies,
            capacity_note.as_deref(),
        );
    }

    /// The full findings text — the repair loop's primary input.
    pub fn audit_report(&self) -> String {
        if self.findings.is_empty() {
            return "课时草稿审计：无问题 — 可以调用 ls_finish 发布。".into();
        }
        let mut report = format!("课时草稿审计 — {} 条 finding：\n", self.findings.len());
        for finding in &self.findings {
            report.push_str(&format!(
                "- [{}] {}: {}\n",
                finding.severity, finding.kind, finding.message
            ));
        }
        report.push_str(
            "\n存在 [danger] 时发布会被门禁拒绝：逐条修复（ls_set_section_manifest / \
             ls_set_section_body / ls_patch_activities，修复轮另有 ls_set_document 单篇契约）\
             后重新 ls_audit。",
        );
        report
    }

    pub fn inspect(&self) -> LessonInspectView {
        let document = self.document.as_deref().unwrap_or_default();
        let document_sections: Vec<String> = if self.section_manifest.is_some() {
            // Sectioned drafts report the manifest with per-section status.
            self.section_manifest
                .as_ref()
                .map(|manifest| {
                    manifest
                        .iter()
                        .map(|section| {
                            let state =
                                if self.section_bodies.contains_key(&section.section_key) {
                                    "ready"
                                } else {
                                    "pending"
                                };
                            format!(
                                "{} [{}] {}（{state}）",
                                section.section_key,
                                section.kind.label(),
                                section.title.trim()
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            document
                .lines()
                .map(str::trim)
                .filter(|line| line.starts_with("## "))
                .map(str::to_owned)
                .collect()
        };
        LessonInspectView {
            revision: self.revision,
            document_written: self.document.is_some(),
            document_chars: document.chars().filter(|c| !c.is_whitespace()).count(),
            document_sections,
            estimated_minutes: self.estimated_minutes,
            capacity_note: self.capacity_note.clone(),
            section_bodies: self
                .section_manifest
                .as_ref()
                .map(|manifest| {
                    manifest
                        .iter()
                        .filter_map(|section| {
                            self.section_bodies
                                .get(&section.section_key)
                                .map(|(body, _)| LessonSectionBodySummary {
                                    section_key: section.section_key.clone(),
                                    chars: body.chars().filter(|c| !c.is_whitespace()).count(),
                                })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            activities: self
                .activities
                .iter()
                .enumerate()
                .map(|(position, activity)| LessonActivitySummary {
                    position,
                    kind: activity.kind.as_str().to_owned(),
                    prompt: activity.prompt.trim().chars().take(60).collect(),
                })
                .collect(),
            findings: self.findings.clone(),
        }
    }

    /// Ready sections as packs, ordered by the manifest. Legacy
    /// single-document drafts yield an empty list — the dual-read fallback
    /// renders the flat summary.
    pub fn sections(&self) -> Vec<crate::models::SectionPack> {
        let mut sections: Vec<crate::models::SectionPack> = self
            .section_bodies
            .iter()
            .filter_map(|(key, (body, planned))| {
                // sr1 防御纵深：只产出清单内键——孤儿正文即便因未来回归残
                // 留于 section_bodies，也进不了发布面。
                let in_manifest = self.section_manifest.as_ref().is_some_and(|manifest| {
                    manifest.iter().any(|item| &item.section_key == key)
                });
                if !in_manifest {
                    return None;
                }
                planned.as_ref().map(|planned| crate::models::SectionPack {
                    section_key: key.clone(),
                    kind: planned.kind,
                    title: planned.title.clone(),
                    points: planned.points.clone(),
                    visual: planned.visual.clone(),
                    body_md: body.clone(),
                    degraded: planned.degraded,
                })
            })
            .collect();
        sections.sort_by_key(|section| {
            self.section_manifest
                .as_ref()
                .and_then(|manifest| {
                    manifest
                        .iter()
                        .position(|item| item.section_key == section.section_key)
                })
                .unwrap_or(usize::MAX)
        });
        sections
    }

    /// Convert a gate-cleared draft into the generation stage's output.
    /// Only called after the finish gate. Sectioned drafts assemble the flat
    /// summary from their sections; legacy single-document drafts pass the
    /// document through (the dual-read fallback renders it).
    pub fn to_output(&self) -> LessonOutput {
        let sections = self.sections();
        let summary = if sections.is_empty() {
            self.document.clone().unwrap_or_default()
        } else {
            sections
                .iter()
                .map(|section| section.body_md.trim())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        LessonOutput {
            summary,
            estimated_minutes: self.estimated_minutes,
            activities: self.activities.clone(),
            sections,
            // f3：degraded_keys 从图线草稿穿出（不再恒空）——终检系统剔块的
            // 节落库 degraded 列；viz lint 事件计数随发布帧披露。
            degraded_keys: self.degraded_keys.clone(),
            capacity_note: self.capacity_note.clone(),
            viz_lint_events: self.viz_lint_events,
            // scope 边界词面 findings 计数（absorb-8 z03，报告-only）随发布
            // 帧披露（viz_lint_events 读数同缝——冒烟 scope_findings 读数行
            // 的数据源）。
            scope_findings: self
                .findings
                .iter()
                .filter(|finding| finding.kind == "scope_boundary_hit")
                .count(),
        }
    }

    /// f3 终检兜底（4.4/A4）：对每节已落库正文跑 lint，仍坏的围栏块系统
    /// 剔除（节其余保留）；该节 visual 声明按余块形态同步降级（无余块 →
    /// 无），节记 degraded（to_output 穿出落库 degraded 列）。系统
    /// mutation，非模型 op。返回剔除 findings（warning viz_block_lint_
    /// dropped）——调用方（finish 门）在 refresh_audit 之后追加，避免被
    /// 审计整表重算覆盖；tracing::warn 同步留痕（findings 无持久表）。
    pub(crate) fn sweep_broken_visual_blocks(&mut self) -> Vec<LessonFinding> {
        let mut dropped = Vec::new();
        let keys: Vec<String> = match self.section_manifest.as_ref() {
            Some(manifest) => manifest
                .iter()
                .map(|section| section.section_key.clone())
                .collect(),
            None => return dropped,
        };
        for key in keys {
            let Some((body, stored)) = self.section_bodies.get_mut(&key) else {
                continue;
            };
            let (stripped, removed) =
                crate::models::strip_broken_visual_blocks(body);
            if removed == 0 {
                continue;
            }
            let downgraded = crate::models::declared_visual_after_strip(&stripped);
            *body = stripped;
            let stored = stored.as_mut().expect("stored plan present");
            stored.visual = downgraded.to_owned();
            stored.degraded = true;
            if let Some(section) = self
                .section_manifest
                .as_mut()
                .and_then(|manifest| {
                    manifest
                        .iter_mut()
                        .find(|section| section.section_key == key)
                })
            {
                section.visual = downgraded.to_owned();
                section.degraded = true;
            }
            self.degraded_keys.push(key.clone());
            self.viz_lint_events += removed;
            dropped.push(LessonFinding {
                severity: SEV_WARNING,
                kind: "viz_block_lint_dropped".to_owned(),
                message: format!(
                    "节 {key} 的 {removed} 个坏可视化块已由终检系统剔除，visual 声明降为\
                     「{downgraded}」——修复该围栏块语法或改用表格/公式承载后可恢复原声明"
                ),
                section_key: Some(key.clone()),
            });
            tracing::warn!(
                target: "nomifun_learning",
                section_key = %key,
                removed,
                visual = %downgraded,
                "viz_block_lint_dropped"
            );
        }
        dropped
    }
}

// ── ac14 item 1：提示词内部标记泄露门（NOMI_LEARNING_INTERNAL_MARKER_GATE）──
//
// 证据：ac7 样本《读写反依赖》s1 原文整句输出系统提示词写作纪律编号——
// 「R16 分项落点：x 是同一数据项」（docs/tracker/learning-advanced-course-
// probe/assets/ac7-sample-set1-mvcc-2026-12-04.md，「正文泄漏系统提示词
// 编号」）。签名表单点单源、刻意保守（R2 = 决定系数/电子学里的合法正文词，
// 不得误伤）：字面内部词 + 「R + 1-2 位数字 + 0-2 字符内接条款词」形态。

/// 字面内部标记（不与数字绑定的独词——正文合法携带这些词的概率≈0）。
const INTERNAL_MARKER_LITERALS: &[&str] = &["分项落点", "写作成色", "受众语域（R"];

/// 条款词表（`R` + 1-2 位数字后 0-2 字符内接本表词即命中——「R16 分项」「R14
/// 条款」「R12，写作面」「R11）受众语域」形态）。三位数（R100+）不匹配；
/// 数字后随字母不匹配（`R2DBC` 不受伤）。
const INTERNAL_MARKER_RULE_TERMS: &[&str] = &[
    "条款", "规则", "纪律", "写作面", "材料面", "交付面", "受众语域", "分项",
];

/// 单条 finding 的摘录上限（防病态正文把 finding 撑爆；超额报总数）。
const INTERNAL_MARKER_EXCERPT_CAP: usize = 4;

/// ac14(1)：单段文本的内部标记命中（去重保序）。纯函数——开关不在这里读
/// （调用方读），同段双臂可测。
fn internal_marker_hits(text: &str) -> Vec<String> {
    fn push_unique(hits: &mut Vec<String>, value: String) {
        if !hits.contains(&value) {
            hits.push(value);
        }
    }
    let mut hits: Vec<String> = Vec::new();
    for literal in INTERNAL_MARKER_LITERALS {
        if text.contains(*literal) {
            push_unique(&mut hits, (*literal).to_owned());
        }
    }
    let chars: Vec<char> = text.chars().collect();
    for index in 0..chars.len() {
        if chars[index] != 'R' {
            continue;
        }
        let mut cursor = index + 1;
        let mut digits = 0usize;
        while cursor < chars.len() && chars[cursor].is_ascii_digit() && digits < 2 {
            cursor += 1;
            digits += 1;
        }
        // 恰 1-2 位数字：零数字跳过；第三位还是数字 = 别的编号体系，跳过。
        if digits == 0 || (cursor < chars.len() && chars[cursor].is_ascii_digit()) {
            continue;
        }
        for gap in 0..=2usize {
            let start = cursor + gap;
            for term in INTERNAL_MARKER_RULE_TERMS {
                let term_chars: Vec<char> = term.chars().collect();
                let end = start + term_chars.len();
                if end <= chars.len()
                    && chars[start..end]
                        .iter()
                        .copied()
                        .eq(term_chars.iter().copied())
                {
                    let matched: String = chars[index..end].iter().collect();
                    push_unique(&mut hits, matched);
                }
            }
        }
    }
    hits
}

/// ac14(1)：finding 摘录渲染（去重保序已由 [`internal_marker_hits`] 保证；
/// 超 [`INTERNAL_MARKER_EXCERPT_CAP`] 只列前 N 个并报总数）。
fn render_marker_excerpts(hits: &[String]) -> String {
    let listed = hits.len().min(INTERNAL_MARKER_EXCERPT_CAP);
    let mut text = hits[..listed]
        .iter()
        .map(|hit| format!("「{hit}」"))
        .collect::<Vec<_>>()
        .join("");
    if hits.len() > listed {
        text.push_str(&format!("（另有 {} 处不同标记）", hits.len() - listed));
    }
    text
}

/// The deterministic audit: the fallback pipeline's document + activity
/// rules, inlined with position-aware messages, plus draft-specific
/// warnings. DANGER findings block the finish gate.
fn audit_findings(
    context: &LessonGenerationContext,
    document: Option<&str>,
    estimated_minutes: i64,
    activities: &[ActivityPack],
    section_manifest: Option<&[SectionPack]>,
    section_bodies: &HashMap<String, (String, Option<SectionPack>)>,
    capacity_note: Option<&str>,
) -> Vec<LessonFinding> {
    let mut findings = Vec::new();
    let danger = |kind: &str, message: String| LessonFinding {
        severity: SEV_DANGER,
        kind: kind.to_owned(),
        message,
        section_key: None,
    };
    let section_danger = |section_key: &str, kind: &str, message: String| LessonFinding {
        severity: SEV_DANGER,
        kind: kind.to_owned(),
        message,
        section_key: Some(section_key.to_owned()),
    };
    let warning = |kind: &str, message: String| LessonFinding {
        severity: SEV_WARNING,
        kind: kind.to_owned(),
        message,
        section_key: None,
    };
    let section_warning = |section_key: &str, kind: &str, message: String| LessonFinding {
        severity: SEV_WARNING,
        kind: kind.to_owned(),
        message,
        section_key: Some(section_key.to_owned()),
    };

    // ── Content contract: sectioned drafts are the ADR-0002 shape; a
    // legacy single-document draft (set_document) stays valid so old
    // sessions and tests keep publishing. Exactly one of the two must hold.
    let sectioned = section_manifest.is_some() || !section_bodies.is_empty();
    if sectioned {
        match section_manifest {
            None => findings.push(danger(
                "sections_missing",
                "分节正文已写入但节清单缺失（先调用 ls_set_section_manifest）".into(),
            )),
            Some(manifest) => {
                for section in manifest {
                    match section_bodies.get(&section.section_key) {
                        None => findings.push(section_danger(
                            &section.section_key,
                            "section_body_missing",
                            format!(
                                "节 {} [{}] 「{}」还没有正文（ls_set_section_body）",
                                section.section_key,
                                section.kind.label(),
                                section.title.trim()
                            ),
                        )),
                        Some((body, _planned)) => {
                            let candidate = crate::models::SectionPack {
                                section_key: section.section_key.clone(),
                                kind: section.kind,
                                title: section.title.clone(),
                                points: section.points.clone(),
                                visual: section.visual.clone(),
                                body_md: body.clone(),
                                degraded: section.degraded,
                            };
                            if let Err(error) = candidate.validate_body() {
                                findings.push(section_danger(
                                    &section.section_key,
                                    "section_invalid",
                                    error,
                                ));
                            }
                            // f3 观察条（viz_block_lint warning，4.5）：存量正文
                            // 里的坏可视化块点名——修复对照行的触发源。正常路径
                            // op 接纳已拦死坏块，存量坏块只出现在重规划保留正文
                            // /跨版本续跑等旁路；danger 面由 section_invalid 承载。
                            let issues = crate::models::lint_visual_blocks(body);
                            if !issues.is_empty() {
                                let details = crate::models::lint_issue_details(&issues);
                                findings.push(section_warning(
                                    &section.section_key,
                                    "viz_block_lint",
                                    format!(
                                        "节 {} 的正文存在可视化块语法问题：{details}——\
                                         修复该围栏块语法，或改用表格/公式承载该节讲解",
                                        section.section_key
                                    ),
                                ));
                            }
                        }
                    }
                }
                // 「无」声明监督（ADR-0008）：概念/例题节全部声明 visual=无
                // 时给非阻断 warning——硬配额会误伤确实无法可视化的纯理论
                // 课时，但整课零可视化的「承诺兑现」形同虚设，值得在审计
                // 报告里点名，让修复轮与发布前自查都能看见。
                let content_sections: Vec<&SectionPack> = manifest
                    .iter()
                    .filter(|section| {
                        matches!(section.kind, SectionKind::Concept | SectionKind::Example)
                    })
                    .collect();
                if !content_sections.is_empty()
                    && content_sections
                        .iter()
                        .all(|section| section.visual.trim() == "无")
                {
                    findings.push(warning(
                        "visual_none_heavy",
                        format!(
                            "全部 {} 个概念/例题节都声明了 visual=无——除非本课时内容确实\
                             无法可视化，否则用 ls_set_section_manifest 重新规划，为承载核心\
                             讲解的节声明具体形态（{}）",
                            content_sections.len(),
                            visual_menu_text()
                        ),
                    ));
                }
            }
        }
    } else {
        match document {
            None => findings.push(danger(
                "document_missing",
                "学习内容尚未写入（先 ls_set_section_manifest 规划分节，再逐节 \
                 ls_set_section_body 写正文）"
                    .into(),
            )),
            Some(document) => {
                if let Err(error) = validate_lesson_document(document) {
                    findings.push(danger("document_invalid", error));
                }
            }
        }
    }

    // ── Activity count floors / caps (validate_lesson_activities rules) ──
    if activities.len() < LESSON_MIN_ACTIVITIES {
        findings.push(danger(
            "activities_too_few",
            format!(
                "lesson has {} activities, expected at least {LESSON_MIN_ACTIVITIES}",
                activities.len()
            ),
        ));
    }
    let objective = activities
        .iter()
        .filter(|activity| activity.kind != ActivityKind::Reflection)
        .count();
    if objective < LESSON_MIN_OBJECTIVE_ACTIVITIES {
        findings.push(danger(
            "objective_activities_too_few",
            format!(
                "lesson has {objective} objective activities, expected at least {LESSON_MIN_OBJECTIVE_ACTIVITIES}"
            ),
        ));
    }
    let reflections = activities.len() - objective;
    if reflections > LESSON_MAX_REFLECTION_ACTIVITIES {
        findings.push(danger(
            "reflections_too_many",
            format!(
                "lesson has {reflections} reflection questions, expected at most {LESSON_MAX_REFLECTION_ACTIVITIES}"
            ),
        ));
    }
    if activities.len() > 5 {
        findings.push(warning(
            "activities_over_target",
            format!("lesson has {} activities; the design guidance is 3-5", activities.len()),
        ));
    }
    // 证据回引（t2 → sq1 R-c 升 danger）：objective 题缺 evidence——判底
    // 揭底无源；传统线生成面硬门（evidence_missing 拒重试）在 agent 线
    // 整个丢失，审计面兜住回归（按代次发生的 evidence 全空课时实锤）。
    // 位置点名让修复轮 update_activity 按位补齐。
    let missing_evidence_positions: Vec<usize> = activities
        .iter()
        .enumerate()
        .filter(|(_, activity)| crate::generation::evidence_missing(activity))
        .map(|(position, _)| position)
        .collect();
    if !missing_evidence_positions.is_empty() {
        let positions = missing_evidence_positions
            .iter()
            .map(|position| position.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        findings.push(danger(
            "evidence_missing",
            format!(
                "objective question(s) at position(s) {positions} carry no evidence \
                 quote — the grade-time reveal shows nothing beneath the explanation；\
                 update_activity 为每道被点名的客观题补一条 ≤120 字逐字引用\
                 （word-for-word，改写不算）"
            ),
        ));
    }
    if reflections > 1 {
        findings.push(warning(
            "reflections_multiple",
            "prefer exactly one reflection question per lesson (more only when one question \
             cannot cover the whole lesson)"
                .into(),
        ));
    }

    // ── estimated_minutes sanity ──
    if !(5..=60).contains(&estimated_minutes) {
        findings.push(warning(
            "estimated_minutes_out_of_range",
            format!(
                "estimated_minutes is {estimated_minutes}; the design guidance is 5-60"
            ),
        ));
    }

    // ── 节点意图超载观察条（k03/#178，观察面非阻断）：规划面收敛不住
    // 「时长预算」（保 teaches 覆盖就必超）时的 capacity_note 点名留痕——
    // 它是上游 est 复议的信号，不是可写可不写的自报；让修复轮与发布前
    // 自查看得见。观察键沿用 over_capacity（telemetry 稳定键，语义已换血）。
    if let Some(note) = capacity_note {
        findings.push(warning(
            "over_capacity",
            format!(
                "节点意图超载（{estimated_minutes} 分钟预算收敛不住）：{note}——\
                 先砍雄心再砍内容（减题/并节/降示例密度，teaches 覆盖不可砍）；\
                 本条是上游 est 复议的信号"
            ),
        ));
    }

    // ── u07 节长上限 warning（`NOMI_LEARNING_TIER_PRIORITY` on 臂，warning
    // 不阻断）：审计此前只有下限无上限——负样本「中 250 预算」被 s1（1330
    // 字）突破、全公式推导挤掉认识性讲解。锚 = teaches 档位最高档的文字预
    // 算（[`tier_prose_budget_cap`]，与预算行同源），单节 prose（剥可视化
    // 块，`prose_char_count` 同下限口径）超过锚 2 倍即点名。修复轮与发布
    // 前自查看得见；off 臂零该 finding（基线逐字节）。
    if tier_priority_enabled() && sectioned {
        let teaches_tiers = context
            .graph
            .as_ref()
            .map(|graph| graph.teaches_tiers.as_slice())
            .unwrap_or(&[]);
        let anchor = tier_prose_budget_cap(teaches_tiers);
        let cap = anchor * 2;
        for (key, (body, planned)) in section_bodies {
            let Some(planned) = planned else { continue };
            let counted = crate::models::prose_char_count(body.trim());
            if counted > cap {
                findings.push(section_warning(
                    key,
                    "section_over_budget",
                    format!(
                        "section {key}（{}）纯文字 {counted} 字，超过节长预算锚 2 倍\
                         （锚 {anchor} 字 × 2 = 上限 {cap} 字）——按档位收敛正文\
                         （warning 留痕，不阻断发布）",
                        planned.title.trim()
                    ),
                ));
            }
        }
    }

    // ── sq2（R-b）：scope 排除词双粒度表——每课时提取一次，题面门与正文
    // 门同表（known_names 喂提取层定词干/整词粒度；名单缺席 = 空名单 =
    // 词干面激进——适用界原文「名单零命中才词干匹配」）。graph 缺席或
    // scope 空白 = 零排除面（旧档/传统课零开销）。
    let excluded_terms = context.graph.as_ref().and_then(|graph| {
        graph.scope.as_deref().map(|scope| {
            crate::learning_graph::scope_findings::excluded_terms_dual(
                scope,
                graph.known_names.as_deref().unwrap_or(&[]),
            )
        })
    });

    // ── Per-activity rules (shape), position-aware ──
    let mut seen_prompts: Vec<String> = Vec::new();
    for (position, activity) in activities.iter().enumerate() {
        let at = format!("activity at position {position}");
        if activity.prompt.trim().is_empty() {
            findings.push(danger("activity_prompt_empty", format!("{at}: prompt is empty")));
        }
        // Shared per-kind shape rules (all ten kinds); the generation
        // bounds (3-5 options for choice-like kinds) apply.
        if let Err(error) = activity.validate_shape((3, 5), true) {
            findings.push(danger("activity_shape_invalid", format!("{at}: {error}")));
        }
        // sq1（R-b）题面裸指代机械门：保守词表命中 objective 题面 =
        // danger——题面引用课内其它节材料而不重述，刷卡卡面（题面+选项+
        // 课时标题）不可答。修复指引点名重述；agent 修复轮按 findings
        // 自修，门与修复环闭合。词表与单题 validator 同源（两处永不漂移）。
        // reflection/open_question 不扫（票面口径：机械门只管客观题面）。
        if activity.kind.is_objective() {
            let hits =
                crate::generation::prompt_dangling_reference_hits(activity.prompt.trim());
            if !hits.is_empty() {
                findings.push(danger(
                    "activity_prompt_dangling_reference",
                    format!(
                        "{at}: 题面裸指代课内其它材料（命中：{}）——作答所需材料必须\
                         在题面原样重述（代码/数据/剧情/图示内容），先重述再提问；\
                         update_activity 重写该题题面",
                        hits.join("、")
                    ),
                ));
            }
        }
        // sq2（R-b/R-c）题面 scope 越界机械门：题干 + 全部选项，零豁免
        //（R-c 题面收窄——题面无「写边界」的合法场景，否定性提及同样把
        // 排除概念立成判定轴）；explanation 不入扫面（判底揭示面允许点名
        // 边界排除理由——裁决落地）；reflection/open_question 题干同扫
        //（契约口径「不得成为任何题的考点轴」）。danger 阻断发布：回收
        // 超纲题（position 7）的判定轴整条建立在 scope 排除概念上——
        // 修复指引点名换判据，agent 修复轮按 findings 自修。
        if let Some(terms) = &excluded_terms {
            let options: Vec<&str> = activity.options.iter().map(String::as_str).collect();
            let hits = crate::learning_graph::scope_findings::activity_boundary_hits(
                terms,
                activity.prompt.trim(),
                &options,
            );
            if !hits.is_empty() {
                findings.push(danger(
                    "activity_scope_boundary_hit",
                    format!(
                        "{at}: 题面/选项命中教学范围排除概念（命中：{}）——scope 声明\
                         点名的概念不得成为任何题的考点轴（正文边界句提及 ≠ 可考）；\
                         换用本节点已教判据重写：update_activity 重写该题题面与选项",
                        hits.join("、")
                    ),
                ));
            }
        }
        // ac14(1) 内部标记泄露门（题面半边）：题面/选项/解析同扫并聚合一条
        //（判底揭示面也不得携带提示词内部标签）。开关 on 臂 danger（挡
        // finish 闸，修复轮按 findings 重写）；off 臂零扫描零 finding（
        // findings 逐字节基线）。刻意不入生成环粘滞白名单（ai-agent
        // GENERATE_STICKY_FINDING_KINDS）：白名单坚持循证收口，本门尚无真机
        // 死磕实证——danger 挡 finish 闸已驱动修复环自修，待实测观察到
        // 「泄露在其它进展中持续 ≥5 份 patch 报告」再增补。
        if internal_marker_gate_enabled() {
            let mut hits = internal_marker_hits(activity.prompt.trim());
            for option in &activity.options {
                hits.extend(internal_marker_hits(option.as_str()));
            }
            hits.extend(internal_marker_hits(activity.explanation.as_str()));
            hits.sort();
            hits.dedup();
            if !hits.is_empty() {
                findings.push(danger(
                    "internal_marker_leak",
                    format!(
                        "{at}: 题面/选项/解析出现提示词内部标记{}——条款编号与规则标签\
                         不得进入学习者可见正文，update_activity 重写该题题面与选项",
                        render_marker_excerpts(&hits)
                    ),
                ));
            }
        }
        // pf5 注册表面：deprecated 题型（注册表 is_deprecated 派生）发
        // warning finding——存量兼容、不挡发布（「随重生成自然消失」）；
        // 修复轮看见即可，不强制动作。新生成契约已不再提供该题型。
        if activity.kind.is_deprecated() {
            findings.push(warning(
                "activity_kind_deprecated",
                format!(
                    "{at}: 题型「{}」已废弃（接替者 {}）——存量题判分与作答原样保留，\
                     随课时重生成自然消失，无需修复动作",
                    activity.kind.as_str(),
                    activity
                        .kind
                        .replaced_by()
                        .map(|replacement| replacement.as_str())
                        .unwrap_or("（无）")
                ),
            ));
        }
        // 重复题面（k04 升级）：三口径相似度 ≥0.7 命中即点名命中对与
        // 分值；开关 off 臂退回规范化精确相等（旧观察口径）。
        let prompt = activity.prompt.trim().to_owned();
        if !prompt.is_empty() {
            let hit = if crate::generation::qb_similarity_enabled() {
                crate::generation::similarity_hit(&prompt, &seen_prompts)
                    .map(|(previous, score)| (previous.to_owned(), Some(score)))
            } else {
                let normalized = crate::generation::normalize_prompt(&prompt);
                seen_prompts
                    .iter()
                    .find(|previous| crate::generation::normalize_prompt(previous) == normalized)
                    .map(|previous| (previous.clone(), None))
            };
            if let Some((previous, score)) = hit {
                let detail = match score {
                    Some(score) => format!(
                        "（相似度 {score:.2}，对照「{}」）",
                        previous.chars().take(40).collect::<String>()
                    ),
                    None => String::new(),
                };
                findings.push(warning(
                    "activity_prompt_duplicate",
                    format!("{at}: duplicates an earlier activity's prompt{detail}"),
                ));
            }
            seen_prompts.push(prompt);
        }
    }

    // ── 成色观察条（j07，观察面非阻断——写作纪律不机械化，这里只点名让
    // 修复轮与发布前自查看得见）：概念面（正文用名一致性 / 首现引入）与
    // R9 叙述声部（正文自称「本课」、开发面结构词不入正文）。
    let bodies: Vec<(String, &str)> = section_bodies
        .iter()
        .map(|(key, (body, _))| (key.clone(), body.as_str()))
        .chain(document.iter().map(|body| ("document".to_owned(), *body)))
        .collect();
    if !bodies.is_empty() {
        // 概念面观察（仅图节点路径：概念挂接只在图路径存在）。
        if let Some(faces) = context
            .graph
            .as_ref()
            .and_then(|graph| graph.concept_faces.as_ref())
        {
            let joined = bodies
                .iter()
                .map(|(_, body)| *body)
                .collect::<Vec<_>>()
                .join("\n");
            for (reference, canonical) in &faces.ref_names {
                let uses_reference = joined.contains(reference.as_str());
                let uses_canonical = joined.contains(canonical.as_str());
                if uses_reference && uses_canonical {
                    findings.push(warning(
                        "naming_mixed",
                        format!(
                            "概念「{canonical}」的正文同时出现引用名「{reference}」与正名——\
                             同一概念从头到尾用同一个名字（引用名开讲，正名仅首现括注）"
                        ),
                    ));
                } else if !uses_reference && uses_canonical {
                    findings.push(warning(
                        "naming_canonical_only",
                        format!(
                            "概念「{canonical}」的正文只用了正名，没有用声明的引用名「{reference}」开讲"
                        ),
                    ));
                }
            }
            for concept in &faces.first_seen {
                let mentioned = faces
                    .ref_names
                    .iter()
                    .find(|(_, canonical)| canonical == concept)
                    .map(|(reference, _)| joined.contains(reference.as_str()))
                    .unwrap_or_else(|| joined.contains(concept.as_str()));
                if !mentioned {
                    findings.push(warning(
                        "first_seen_unintroduced",
                        format!(
                            "首现概念「{concept}」的名字没有出现在任何正文里——\
                             首现概念应先用情境引出再给正式定义"
                        ),
                    ));
                }
            }
        }
        // ── scope 边界词面核对（absorb-8 z03，learnhub #205 Q1=b 域中立
        // 移植；sq2 双面收口）：「教学范围」声明排除段名词串（双粒度——
        // 词干/整词，与题面门同表）vs 节标题与正文。sq2 起未豁免命中升
        // **danger**（票面倾向落地：功能性提及正是超纲题的判死弹药——
        // 正文面自己就是弹药生产者，warning 报告面拦不住发布；否定性提及
        // 豁免保留，合法边界句不受伤）。scope 缺席/空白（旧档）= 零扫描
        // 零开销（模块对空 scope 恒返回空表）。
        if let Some(terms) = &excluded_terms {
            for section in section_manifest.into_iter().flatten() {
                let body = section_bodies
                    .get(&section.section_key)
                    .map(|(body, _)| body.as_str())
                    .unwrap_or("");
                for message in crate::learning_graph::scope_findings::scan_section_with_terms(
                    terms,
                    &section.section_key,
                    &section.title,
                    body,
                ) {
                    findings.push(section_danger(
                        &section.section_key,
                        "scope_boundary_hit",
                        message,
                    ));
                }
            }
            if let Some(document) = document {
                for message in crate::learning_graph::scope_findings::scan_body(terms, document) {
                    findings.push(danger("scope_boundary_hit", message));
                }
            }
        }
        // sq2（R-a 正文半禁令 1）跨节点承诺词面（warning 报告面）：正文预
        // 告其它节点教什么/何时教的指点措辞逐行点名——后续节点由教练独立
        // 生成，承诺不可验证；同节点内下一节预告合法（词表收「下一节点」
        // 不收「下一节」）。不阻断：题面危险已被题面门 danger 兜住，本条
        // 是生成纪律的观测面；换说法的语义越界不设机制面（R-d 归真机走查）。
        for (key, body) in &bodies {
            for line in body.lines() {
                for term in crate::learning_graph::scope_findings::cross_node_promise_hits(line)
                {
                    let where_ = if key == "document" {
                        "正文".to_owned()
                    } else {
                        format!("节 {key} 正文")
                    };
                    findings.push(warning(
                        "cross_node_promise",
                        format!(
                            "{where_}出现跨节点承诺措辞「{term}」——正文不得预告其它节点\
                             教什么/何时教（后续节点由教练独立生成，承诺不可验证）；\
                             边界说明只写「本节点不展开 X」形式，同节点内的下一节预告合法"
                        ),
                    ));
                }
            }
        }
        // R9 叙述声部（两条管线通用）：逐类点名命中节。
        const NARRATIVE_SELF: &[&str] = &["本课", "这一课", "本课时"];
        const STRUCTURE_WORDS: &[&str] = &["本节将", "下一节将", "接下来我们将", "如前所述"];
        for (kind, terms, label) in [
            (
                "narrative_self_reference",
                NARRATIVE_SELF,
                "正文自称「本课/这一课」（学习者读的是学习材料，不是课程导语）",
            ),
            (
                "narrative_structure_words",
                STRUCTURE_WORDS,
                "开发面结构词混入正文（结构导航是大纲的事，不是正文的）",
            ),
        ] {
            let mut hits: Vec<String> = Vec::new();
            for (key, body) in &bodies {
                let matched: Vec<&str> = terms
                    .iter()
                    .filter(|term| body.contains(**term))
                    .copied()
                    .collect();
                if !matched.is_empty() {
                    hits.push(format!("{}（{}）", key, matched.join("、")));
                }
            }
            if !hits.is_empty() {
                findings.push(warning(kind, format!("{label}：{}", hits.join("；"))));
            }
        }
        // ── ac14(1) 内部标记泄露门（正文半边，ac7 样本实证「R16 分项落点」
        // 整句入文，签名表见 INTERNAL_MARKER_LITERALS）：节正文与整课文档
        // 逐段扫，命中即发 **danger**（发布面不得携带提示词内部标记；节正
        // 文 finding 带 section_key 寻址，文档 finding 归整课）。off 臂零
        // 扫描零 finding（findings 逐字节基线）。
        if internal_marker_gate_enabled() {
            for (key, body) in &bodies {
                let hits = internal_marker_hits(body);
                if hits.is_empty() {
                    continue;
                }
                let core = format!(
                    "出现提示词内部标记{}——条款编号与规则标签不得进入学习者可见正文",
                    render_marker_excerpts(&hits)
                );
                if key == "document" {
                    findings.push(danger("internal_marker_leak", format!("正文{core}")));
                } else {
                    findings.push(section_danger(
                        key,
                        "internal_marker_leak",
                        format!("节 {key} 正文{core}"),
                    ));
                }
            }
        }
    }
    findings
}

/// The lesson-content agent engine seam: nomifun-learning owns the draft,
/// the deterministic audit and the finish gate; an injected engine (the
/// nomifun-ai-agent two-loop implementation) produces the content. Without
/// an engine, `generate_lesson_content` falls back to the legacy two-stage
/// one-shot pipeline.
#[async_trait::async_trait]
pub trait LessonContentAgentEngine: Send + Sync {
    /// Run the lesson agent loop; returns the audit-gated lesson output.
    async fn generate(
        &self,
        user_id: &nomifun_common::UserId,
        context: &LessonGenerationContext,
        model_override: Option<(&str, &str)>,
    ) -> Result<LessonOutput, nomifun_common::AppError>;

    /// Resume a live draft from a previous interrupted run: the opening
    /// user turn carries the draft's current state plus the archived round
    /// logs, so the model continues where it stopped instead of rebuilding
    /// from scratch (same mechanism as the learning-graph loop's resume).
    async fn resume(
        &self,
        user_id: &nomifun_common::UserId,
        draft_id: &str,
        context: &LessonGenerationContext,
        model_override: Option<(&str, &str)>,
    ) -> Result<LessonOutput, nomifun_common::AppError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> LessonGenerationContext {
        LessonGenerationContext {
            lesson_id: "lesson-1".into(),
            course_title: "测试课程".into(),
            course_description: "零基础期权入门".into(),
            module_title: "模块一".into(),
            module_index: 0,
            lesson_title: "课时一".into(),
            lesson_index: 0,
            total_lessons: 2,
            next_lesson_title: Some("课时二".into()),
            purpose: "理解期权的定义".into(),
            excerpt: Some(LessonExcerpt::text_only("docs/basics.md", "期权的定义……")),
            excerpts: Vec::new(),
            outline_tree: String::new(),
            adjacent_context: String::new(),
            graph: None,
            goal: None,
            forbidden_concepts: String::new(),
            usage: None,
            retry_feedback: None,
        }
    }

    /// ≥800 non-whitespace characters across the three required sections
    /// (10 × 30-char sentence per section = 912 including the headings).
    fn long_document() -> String {
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        format!("## 描述\n{body}\n## 例子\n{body}\n## 验证\n{body}\n")
    }

    fn activity_json(kind: &str, extra: serde_json::Value) -> ActivityPack {
        let mut value = serde_json::json!({
            "kind": kind,
            "prompt": "期权的本质是什么？",
            "explanation": "因为买方持有权利。"
        });
        if let (Some(object), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            object.extend(extra.clone());
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn empty_draft_audits_document_and_activity_dangers() {
        let draft = LessonDraft::new(context());
        let kinds: Vec<&str> = draft.findings.iter().map(|f| f.kind.as_str()).collect();
        assert!(kinds.contains(&"document_missing"));
        assert!(kinds.contains(&"activities_too_few"));
        assert!(kinds.contains(&"objective_activities_too_few"));
        assert!(draft.audit_report().contains("[danger]"));
    }

    /// pf5 审计面：deprecated 题型（首例 matching）的活动行发 warning
    /// finding——「存量兼容，随重生成自然消失」语义，不挡发布（只有
    /// danger 挡 finish 闸）；非 deprecated 活动不发该 finding。
    #[test]
    fn deprecated_kind_activity_audits_as_warning_without_blocking() {
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "matching",
                    serde_json::json!({ "options": ["左列A", "左列B"], "answer": ["右一", "右二"] }),
                ),
            },
        ]);
        let finding = draft
            .findings
            .iter()
            .find(|f| f.kind == "activity_kind_deprecated")
            .expect("deprecated matching row is named by an audit finding");
        assert_eq!(finding.severity, SEV_WARNING, "advisory, not gate-blocking");
        assert!(finding.message.contains("matching"), "finding names the kind");

        // 对照臂：active 题型不发 deprecated finding。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({ "options": ["权利", "义务", "债务"], "answer": "权利" }),
                ),
            },
        ]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "activity_kind_deprecated"),
            "active kinds carry no deprecated finding"
        );
    }

    /// sq1（R-b）：题面裸指代机械门——保守词表命中 objective 题面 =
    /// danger finding（挡 finish 闸），message 点名命中词 + 修复指引
    /// （重述材料）+ 可寻址位置；干净题面零该 finding；非 objective
    /// 题面（reflection）不发（机械门只扫 objective 题面，票面口径）。
    /// 误伤裁决（票面倾向落地）：题面自带完整材料后「对上例判断」类合法
    /// 用法不豁免——重述材料后改措辞即可，词表保守面无豁免分支。
    #[test]
    fn dangling_reference_prompts_audit_as_danger_and_clean_prompts_stay_silent() {
        // 命中臂：ordering 题面裸指代「演示中」（sq1 取证的实锤形态）。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "ordering",
                    serde_json::json!({
                        "prompt": "把演示中值建立与失效的先后顺序排好。",
                        "options": ["主流程建立局部量", "返回值装入引用"],
                        "answer": ["主流程建立局部量", "返回值装入引用"]
                    }),
                ),
            },
        ]);
        let finding = draft
            .findings
            .iter()
            .find(|f| f.kind == "activity_prompt_dangling_reference")
            .expect("bare-pointer prompt is named by an audit finding");
        assert_eq!(finding.severity, SEV_DANGER, "裸指代是 danger：挡 finish 闸");
        assert!(finding.message.contains("演示中"), "finding 点名命中词");
        assert!(finding.message.contains("重述"), "finding 带修复指引（重述材料）");
        assert!(
            finding.message.contains("position 0"),
            "finding 位置可寻址（修复轮按位修）：{}",
            finding.message
        );

        // 多词命中 + 位置留痕：第二个活动题面命中「上例」「前文」两个词。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "options": ["权利", "义务", "债务"], "answer": "权利"
                    }),
                ),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "true_false",
                    serde_json::json!({
                        "prompt": "结合上例与前文判断：权利可以放弃。",
                        "answer": true
                    }),
                ),
            },
        ]);
        let finding = draft
            .findings
            .iter()
            .find(|f| f.kind == "activity_prompt_dangling_reference")
            .expect("multi-term hit is named by one finding");
        assert!(finding.message.contains("position 1"), "{}", finding.message);
        assert!(finding.message.contains("上例"), "{}", finding.message);
        assert!(finding.message.contains("前文"), "{}", finding.message);

        // 静默臂：材料在题面重述的干净题面零该 finding；reflection 命中
        // 词表也不发（机械门只扫 objective 题面）。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "prompt": "主流程建立「订单名」时，这个名字的值存放在哪里？",
                        "options": ["栈区", "堆区", "寄存器"], "answer": "栈区"
                    }),
                ),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "reflection",
                    serde_json::json!({
                        "prompt": "结合演示中的时序，说说哪些值活不过函数返回。",
                        "answer": null
                    }),
                ),
            },
        ]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "activity_prompt_dangling_reference"),
            "干净题面与 reflection 题面零裸指代 finding：{:?}",
            draft.findings
        );
    }

    /// sq1（R-c）：objective 题缺 evidence = danger finding（升级自
    /// warning——传统线生成面硬门在 agent 线整个丢失，审计面兜住；判底
    /// 揭底有源）。message 点名缺失位置让修复轮按位补齐；带 evidence 的
    /// objective 题与 reflection 不发该 finding。
    #[test]
    fn objective_activities_without_evidence_audit_as_danger_with_positions() {
        // 缺失臂：一道 single_choice 无 evidence → danger + 位置点名。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "options": ["权利", "义务", "债务"], "answer": "权利"
                    }),
                ),
            },
        ]);
        let finding = draft
            .findings
            .iter()
            .find(|f| f.kind == "evidence_missing")
            .expect("objective activity without evidence is named");
        assert_eq!(
            finding.severity, SEV_DANGER,
            "缺 evidence 升 danger：挡 finish 闸（agent 线唯一闸）"
        );
        assert!(
            finding.message.contains("position(s) 0"),
            "finding 点名缺失位置：{}",
            finding.message
        );

        // 静默臂：objective 题带 evidence、reflection 无 evidence —— 零该
        // finding。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "options": ["权利", "义务", "债务"], "answer": "权利",
                        "evidence": "买方持有权利，卖方负有义务。"
                    }),
                ),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "reflection",
                    serde_json::json!({ "answer": null }),
                ),
            },
        ]);
        assert!(
            !draft.findings.iter().any(|f| f.kind == "evidence_missing"),
            "带 evidence 的 objective 题与 reflection 零 finding：{:?}",
            draft.findings
        );
    }

    /// pf2 审计面：classify 形状违约发 danger finding（挡 finish 闸）——
    /// categories normalize 查重的机械断言在这里对生成面生效（短标签下查
    /// 重真正有效：近重复类别标签在审计即被打回）。合法 classify（走
    /// objects 契约键）零 shape finding；deprecated finding 不误发。
    #[test]
    fn classify_shape_violations_audit_as_danger_and_valid_rows_stay_silent() {
        // 近重复类别（normalize 后 distinct 违约）：字面 distinct 骗过不了
        // 机械断言——pf2 取证场景的题型级消除。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "classify",
                    serde_json::json!({
                        "objects": ["对象一", "对象二"],
                        "categories": ["堆区", "堆区 "],
                        "answer": ["堆区", "堆区"]
                    }),
                ),
            },
        ]);
        let finding = draft
            .findings
            .iter()
            .find(|f| f.kind == "activity_shape_invalid")
            .expect("normalize-duplicate categories are named by a danger finding");
        assert_eq!(finding.severity, SEV_DANGER, "shape violations block the finish gate");
        assert!(finding.message.contains("classify"), "finding names the kind");

        // 合法 classify：无 shape finding、无 deprecated finding。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "classify",
                    serde_json::json!({
                        "objects": ["对象一", "对象二"],
                        "categories": ["堆区", "栈区"],
                        "answer": ["堆区", "栈区"]
                    }),
                ),
            },
        ]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "activity_shape_invalid"),
            "valid classify rows carry no shape finding"
        );
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "activity_kind_deprecated"),
            "classify is active: no deprecated finding"
        );
    }

    /// 成色观察条（j07，观察面非阻断）：概念面（用名混用/只用正名/首现
    /// 未引入）与 R9 叙述声部——warning 级、不阻断发布；传统路径（无概念
    /// 面）不产生概念面观察。
    #[test]
    fn audit_observes_content_discipline_without_blocking() {
        let mut ctx = context();
        ctx.graph = Some(GraphLessonContext {
            goal: "g".into(),
            degree_statement: "d".into(),
            prerequisite_path: String::new(),
            upcoming_nodes: String::new(),
            concept_faces: Some(GraphConceptFaces {
                first_seen: vec!["Delta".into()],
                returning: vec![],
                ref_names: vec![("Delta".into(), "德尔塔".into())],
                aliases: vec![],
            }),
            est_minutes: Some(20),
            known_names: None,
            teaches_tiers: Vec::new(),
            precedents: Vec::new(),
            intent: None,
            scope: None,
            learner_basis: String::new(),
            node_difficulty: None,
        });
        let mut draft = LessonDraft::new(ctx);
        // 正文同时出现引用名与正名（混用）+ 首现名在场 + R9 自称。
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!(
                "## 描述\n{body}Delta 与德尔塔是同一回事。本课将介绍它的用法。\n## 例子\n{body}\n## 验证\n{body}\n"
            ),
        }]);
        assert!(
            draft
                .findings
                .iter()
                .any(|f| f.severity == SEV_WARNING && f.kind == "naming_mixed"),
            "mixed naming observed: {:?}",
            draft.findings
        );
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "first_seen_unintroduced"),
            "first-seen name present → no unintroduced observation"
        );
        assert!(
            draft
                .findings
                .iter()
                .any(|f| f.severity == SEV_WARNING && f.kind == "narrative_self_reference"),
            "R9 self-reference observed"
        );
        // 观察面不阻断：danger 只来自活动下限等既有契约。
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.severity == SEV_DANGER && f.kind.contains("narrative"))
        );

        // 只用正名、不用引用名 → naming_canonical_only；首现名缺席 →
        // first_seen_unintroduced。
        let mut ctx = context();
        ctx.graph = Some(GraphLessonContext {
            goal: "g".into(),
            degree_statement: "d".into(),
            prerequisite_path: String::new(),
            upcoming_nodes: String::new(),
            concept_faces: Some(GraphConceptFaces {
                first_seen: vec!["Vega".into()],
                returning: vec![],
                ref_names: vec![("Delta".into(), "德尔塔".into())],
                aliases: vec![],
            }),
            est_minutes: Some(20),
            known_names: None,
            teaches_tiers: Vec::new(),
            precedents: Vec::new(),
            intent: None,
            scope: None,
            learner_basis: String::new(),
            node_difficulty: None,
        });
        let mut draft = LessonDraft::new(ctx);
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!("## 描述\n{body}德尔塔的定义。\n## 例子\n{body}\n## 验证\n{body}\n"),
        }]);
        assert!(
            draft
                .findings
                .iter()
                .any(|f| f.kind == "naming_canonical_only")
        );
        assert!(
            draft
                .findings
                .iter()
                .any(|f| f.kind == "first_seen_unintroduced")
        );

        // 传统路径（graph None）：概念面观察缺席，R9 观察仍然生效。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!("## 描述\n{body}本课将介绍。\n## 例子\n{body}\n## 验证\n{body}\n"),
        }]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind.starts_with("naming_"))
        );
        assert!(
            draft
                .findings
                .iter()
                .any(|f| f.kind == "narrative_self_reference")
        );
    }

    /// scope 边界词面核对（absorb-8 z03 移植；sq2 双面收口）：图路径 scope
    /// 声明排除段名词串撞节标题/正文 → `scope_boundary_hit` **danger**
    ///（sq2 倾向落地：未豁免命中升 danger 挡 finish 闸——功能性提及是超纲
    /// 题的判死弹药）；否定性提及豁免保留（合法边界句零 finding）；scope
    /// 缺席/空（旧档）与传统路径零扫描零 finding。
    #[test]
    fn audit_scope_boundary_hits_block_the_gate_and_negations_stay_exempt() {
        let graph_ctx = |scope: Option<&str>| {
            let mut ctx = context();
            ctx.graph = Some(GraphLessonContext {
                goal: "g".into(),
                degree_statement: "d".into(),
                prerequisite_path: String::new(),
                upcoming_nodes: String::new(),
                concept_faces: None,
                est_minutes: Some(20),
                known_names: None,
                teaches_tiers: Vec::new(),
                precedents: Vec::new(),
                intent: None,
                scope: scope.map(str::to_owned),
                learner_basis: String::new(),
                node_difficulty: None,
            });
            ctx
        };
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        // 播种负样本（票面场景）：scope「不引入方程」+ 节标题含「方程」→
        // 命中一条，指名来源与位置；sq2 起升 danger（挡 finish 闸）。
        let mut draft = LessonDraft::new(graph_ctx(Some("教四则运算；不引入方程")));
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!("## 描述\n{body}\n## 例子·方程的初步认识\n{body}\n## 验证\n{body}\n"),
        }]);
        let hits: Vec<&LessonFinding> = draft
            .findings
            .iter()
            .filter(|f| f.kind == "scope_boundary_hit")
            .collect();
        assert_eq!(hits.len(), 1, "标题命中一条：{:?}", draft.findings);
        assert_eq!(
            hits[0].severity, SEV_DANGER,
            "sq2 升 danger：未豁免的功能性提及挡发布"
        );
        assert!(
            hits[0].message.contains("方程")
                && hits[0].message.contains("教学范围")
                && hits[0].message.contains("节标题"),
            "finding 指名来源字段与命中位置：{}",
            hits[0].message
        );

        // 否定性提及豁免保留：正文只在否定子句里点名边界 = 零 finding。
        let mut draft = LessonDraft::new(graph_ctx(Some("教四则运算；不引入方程")));
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!(
                "## 描述\n{body}本课不引入方程，后续课程再展开。\n## 例子\n{body}\n## 验证\n{body}\n"
            ),
        }]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "scope_boundary_hit"),
            "否定性提及豁免不报：{:?}",
            draft.findings
        );

        // 旧档零扫描：scope None / 空串（DB 默认）= 正文撞词也不报。
        for scope in [None, Some("")] {
            let mut draft = LessonDraft::new(graph_ctx(scope));
            draft.apply_ops(vec![LessonOp::SetDocument {
                document: format!("## 描述·方程\n{body}\n## 例子\n{body}\n## 验证\n{body}\n"),
            }]);
            assert!(
                !draft
                    .findings
                    .iter()
                    .any(|f| f.kind == "scope_boundary_hit"),
                "旧档（scope {scope:?}）零扫描零 finding"
            );
        }

        // 传统路径（graph None）：无声明面，恒零扫描。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!("## 描述·方程\n{body}\n## 例子\n{body}\n## 验证\n{body}\n"),
        }]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "scope_boundary_hit"),
            "传统路径零扫描"
        );
    }

    // ── ac14 item 1：提示词内部标记泄露门（NOMI_LEARNING_INTERNAL_MARKER_GATE）──
    //
    // 票面证据：ac7 样本《读写反依赖》s1 原文整句输出系统提示词写作纪律
    // 编号「R16 分项落点：x 是同一数据项」
    //（docs/tracker/learning-advanced-course-probe/assets/ac7-sample-set1-
    // mvcc-2026-12-04.md，「正文泄漏系统提示词编号」）。签名表刻意保守
    // （R2 = 决定系数/电子学里的合法正文词，不受伤）。

    /// ac14 内部标记门 env 窗口（`switch_env_guard` 便捷形）。
    fn internal_marker_env_guard(value: &'static str) -> impl Drop {
        crate::switches::switch_env_guard(crate::INTERNAL_MARKER_GATE_SWITCH_ENV, Some(value))
    }

    /// ac7 实证泄露形态的逐字正文（整课文档路径）。
    fn marker_leaked_document() -> String {
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        format!(
            "## 描述\n{body}R16 分项落点：x 是同一数据项（两处必须同一个）。\n## 例子\n{body}\n## 验证\n{body}\n"
        )
    }

    /// off 臂（缺省关）：正文携带「R16 分项落点」也不产生任何
    /// `internal_marker_leak` finding——findings 相对今日逐字节基线（本门
    /// off 臂零扫描零 finding 是机械保证）。
    #[test]
    #[serial_test::serial]
    fn internal_marker_leak_off_arm_yields_no_finding() {
        let _gate = internal_marker_env_guard("off");
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: marker_leaked_document(),
        }]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "internal_marker_leak"),
            "off 臂零泄露 finding（逐字节基线）: {:?}",
            draft.findings
        );
    }

    /// on 臂：泄露正文发 **danger** `internal_marker_leak`，message 带命中
    /// 摘录与修复指引（条款编号与规则标签不得进入学习者可见正文）。
    #[test]
    #[serial_test::serial]
    fn internal_marker_leak_fires_as_danger_with_excerpt_when_enabled() {
        let _gate = internal_marker_env_guard("on");
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: marker_leaked_document(),
        }]);
        let hits: Vec<&LessonFinding> = draft
            .findings
            .iter()
            .filter(|f| f.kind == "internal_marker_leak")
            .collect();
        assert_eq!(hits.len(), 1, "泄露正文恰一条 finding: {:?}", hits);
        assert_eq!(hits[0].severity, SEV_DANGER, "泄露门挡 finish 闸");
        assert!(
            hits[0].message.contains("R16 分项"),
            "finding 带命中摘录: {}",
            hits[0].message
        );
        assert!(
            hits[0].message.contains("条款编号与规则标签不得进入学习者可见正文"),
            "finding 带修复指引: {}",
            hits[0].message
        );
    }

    /// on 臂分节面 + 题面半边：节正文命中带 `section_key` 寻址；题面/选项/
    /// 解析同扫并聚合成一条 finding（位置可寻址）。
    #[test]
    #[serial_test::serial]
    fn internal_marker_leak_scans_section_bodies_and_activity_fields_when_enabled() {
        let _gate = internal_marker_env_guard("on");
        let mut draft = LessonDraft::new(context());
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(12);
        let leaked_section_body = format!(
            "## 概念：期权的定义\n\n| 头寸 | 权利 |\n| --- | --- |\n| 买方 | 有 |\n\n{body}\nR14 条款：先实算再写入正文。\n"
        );
        let report = draft.apply_ops(vec![
            LessonOp::SetSectionManifest {
                sections: serde_json::from_value(serde_json::json!([
                    { "section_key": "s1", "kind": "concept", "title": "概念：期权的定义", "points": "权利义务不对称", "visual": "表格" },
                    { "section_key": "s2", "kind": "practice", "title": "练习：期权判断", "points": "判断题自测", "visual": "无" }
                ]))
                .expect("manifest sections"),
                capacity_note: None,
            },
            LessonOp::SetSectionBody {
                section_key: "s1".into(),
                body: leaked_section_body,
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "prompt": "以下哪一项是 R16 分项落点 的要求？",
                        "options": ["符号逐项说明指代对象", "随机撒点", "只写结论"],
                        "answer": "符号逐项说明指代对象",
                        "explanation": "写作成色条款要求逐项落点。",
                        "evidence": "概念节逐项说明了每个符号指代什么对象。"
                    }),
                ),
            },
        ]);
        assert!(
            report.rejected.is_empty(),
            "fixture ops must land, rejected: {:?}",
            report.rejected
        );
        let hits: Vec<&LessonFinding> = draft
            .findings
            .iter()
            .filter(|f| f.kind == "internal_marker_leak")
            .collect();
        assert_eq!(hits.len(), 2, "节正文一条 + 题面一条: {:?}", hits);
        let section_hit = hits
            .iter()
            .find(|f| f.section_key.as_deref() == Some("s1"))
            .expect("节正文 finding 带 section_key 寻址");
        assert_eq!(section_hit.severity, SEV_DANGER);
        assert!(section_hit.message.contains("R14 条款"), "{}", section_hit.message);
        let activity_hit = hits
            .iter()
            .find(|f| f.section_key.is_none())
            .expect("题面 finding");
        assert!(
            activity_hit.message.contains("activity at position 0"),
            "题面 finding 位置可寻址: {}",
            activity_hit.message
        );
        assert!(activity_hit.message.contains("R16 分项"), "{}", activity_hit.message);
        assert!(activity_hit.message.contains("写作成色"), "解析也入扫: {}", activity_hit.message);
    }

    /// on 臂负样本（保守签名集的反向钉）：`R2 = 0.99`（决定系数）、`R²`、
    /// `R2DBC`（无空格纯字母）、单独「规则」——都不得开火。
    #[test]
    #[serial_test::serial]
    fn internal_marker_leak_negative_controls_stay_silent() {
        let _gate = internal_marker_env_guard("on");
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        for marker in ["R2 = 0.99", "R²", "R2DBC", "该回归的 R2 很高", "这条规则很基础"] {
            let mut draft = LessonDraft::new(context());
            draft.apply_ops(vec![LessonOp::SetDocument {
                document: format!("## 描述\n{body}样本内容：{marker}。\n## 例子\n{body}\n## 验证\n{body}\n"),
            }]);
            assert!(
                !draft
                    .findings
                    .iter()
                    .any(|f| f.kind == "internal_marker_leak"),
                "负样本「{marker}」不得开火: {:?}",
                draft
                    .findings
                    .iter()
                    .filter(|f| f.kind == "internal_marker_leak")
                    .collect::<Vec<_>>()
            );
        }
    }

    /// sq2（R-b/R-c）题面 scope 越界机械门：题干/选项命中 scope 排除概念
    /// → `activity_scope_boundary_hit` danger（挡 finish 闸，message 点名
    /// 命中词 + 「换用本节点已教判据重写」修复指引 + 可寻址位置）；题面
    /// **零豁免**（否定性提及也命中——R-c 题面收窄）；reflection 题干同扫
    ///（「任何题」口径）；explanation 不入扫面（判底揭示面允许点名边界排除
    /// 理由——裁决落地）；干净题面零该 finding；词干粒度拦同根变体
    ///（「回收细节」拦「回收路径」），整词面不误伤已立名域（「引用语法」
    /// 拦不住「引用」单独出现）。
    #[test]
    fn activity_scope_boundary_hits_audit_as_danger_without_negation_exemption() {
        let graph_ctx = |scope: Option<&str>| {
            let mut ctx = context();
            ctx.graph = Some(GraphLessonContext {
                goal: "g".into(),
                degree_statement: "d".into(),
                prerequisite_path: String::new(),
                upcoming_nodes: String::new(),
                concept_faces: None,
                est_minutes: Some(20),
                known_names: Some(vec!["引用".to_owned(), "局部变量".to_owned()]),
                teaches_tiers: Vec::new(),
                precedents: Vec::new(),
                intent: None,
                scope: scope.map(str::to_owned),
                learner_basis: String::new(),
                node_difficulty: None,
            });
            ctx
        };
        // 真实 scope（票面取证原文）：「回收细节」→ 词干「回收」（名单零
        // 命中）；「引用语法」→ 整词（「引用」已立名）。
        let scope = "教栈上临时量与堆上长存数据的分界；不教指针/引用语法，不教回收细节，留待后续";
        let mut draft = LessonDraft::new(graph_ctx(Some(scope)));
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            // 命中臂（票面实锤形态）：选项判定轴 = 回收路径与持有者
            //（position 7 的 s4 单选题重演）。
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "prompt": "下列哪种写法的回收路径与持有者判断正确？",
                        "options": ["值仍在堆区，再也用不到", "由引用计数立即回收"],
                        "answer": "值仍在堆区，再也用不到"
                    }),
                ),
            },
        ]);
        let finding = draft
            .findings
            .iter()
            .find(|f| f.kind == "activity_scope_boundary_hit")
            .expect("越界题面被机械门点名");
        assert_eq!(
            finding.severity, SEV_DANGER,
            "题面 scope 越界是 danger：挡 finish 闸"
        );
        assert!(finding.message.contains("回收"), "finding 点名命中词干：{}", finding.message);
        assert!(
            finding.message.contains("position 0") && finding.message.contains("update_activity"),
            "finding 位置可寻址 + 带修复指引：{}",
            finding.message
        );

        // 零豁免臂：题面的否定性提及同样命中（R-c 收窄——题面无「写边界」
        // 合法场景）；reflection 题干同扫（「任何题」口径）；explanation
        // 命中不入扫面（裁决落地）；整词面不误伤「引用」合法使用。
        let mut draft = LessonDraft::new(graph_ctx(Some(scope)));
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "true_false",
                    serde_json::json!({
                        "prompt": "本题不涉及回收细节：局部变量离开作用域后值仍在堆区。",
                        "answer": true
                    }),
                ),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "reflection",
                    serde_json::json!({
                        "prompt": "结合本节内容，谈谈回收机制与值生命周期的关系。",
                        "answer": null
                    }),
                ),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "prompt": "函数返回指向该对象的引用时，值存放在哪里？",
                        "options": ["栈区", "堆区", "寄存器"],
                        "answer": "堆区",
                        "explanation": "回收细节留待后续课程，此处只考存储位置。"
                    }),
                ),
            },
        ]);
        let hits: Vec<&LessonFinding> = draft
            .findings
            .iter()
            .filter(|f| f.kind == "activity_scope_boundary_hit")
            .collect();
        assert_eq!(
            hits.len(),
            2,
            "否定性题面 + reflection 题干命中，explanation 与「引用」合法句不命中：{:?}",
            hits
        );
        assert!(
            hits.iter().any(|hit| hit.message.contains("position 0")),
            "true_false 否定性题面命中（零豁免）：{:?}",
            hits
        );
        assert!(
            hits.iter().any(|hit| hit.message.contains("position 1")),
            "reflection 题干命中（任何题口径）：{:?}",
            hits
        );

        // scope 缺席（graph 无声明面）= 题面门零扫描。
        let mut draft = LessonDraft::new(graph_ctx(None));
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::AddActivity {
                activity: activity_json(
                    "single_choice",
                    serde_json::json!({
                        "prompt": "下列哪种写法的回收路径正确？",
                        "options": ["引用计数"], "answer": "引用计数"
                    }),
                ),
            },
        ]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "activity_scope_boundary_hit"),
            "scope 缺席 = 题面门零扫描：{:?}",
            draft.findings
        );
    }

    /// sq2（R-a 正文半禁令 1）跨节点承诺词面（warning 报告面）：正文
    /// 「下一节点起再谈」类指点措辞逐条点名；同节点内「下一节」预告合法
    ///（「下一节」不是「下一节点」的匹配命中）；否定性边界句「本节点不
    /// 展开 X」不含承诺词零 finding。
    #[test]
    fn cross_node_promise_phrases_audit_as_warnings_and_same_node_previews_stay_silent() {
        let body = "这是一个用于测试的完整段落，覆盖课时要求的知识点并且足够长。".repeat(10);
        // 命中臂（票面实锤形态）：s3 收尾「此处不展开那套机制，下一节点起再谈」。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!("## 描述\n{body}此处不展开那套机制，下一节点起再谈。\n## 例子\n{body}\n## 验证\n{body}\n"),
        }]);
        let hits: Vec<&LessonFinding> = draft
            .findings
            .iter()
            .filter(|f| f.kind == "cross_node_promise")
            .collect();
        assert_eq!(hits.len(), 1, "承诺措辞一条：{:?}", draft.findings);
        assert_eq!(hits[0].severity, SEV_WARNING, "正文纪律越界是报告面");
        assert!(
            hits[0].message.contains("下一节点") && hits[0].message.contains("不可验证"),
            "finding 点名措辞并说明理由：{}",
            hits[0].message
        );

        // 静默臂：同节点内下一节预告（「下一节」）与「本节点不展开 X」
        // 边界句零 finding。
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: format!(
                "## 描述\n{body}这里只立概念，下一节我们算具体数字；本节点不展开回收细节。\n## 例子\n{body}\n## 验证\n{body}\n"
            ),
        }]);
        assert!(
            !draft
                .findings
                .iter()
                .any(|f| f.kind == "cross_node_promise"),
            "同节点预告与边界句零承诺 finding：{:?}",
            draft.findings
        );
    }

    #[test]
    fn gate_rules_mirror_validate_lesson_contract() {
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: long_document(),
        }]);
        // Document only: activities dangers remain, document dangers gone.
        let kinds: Vec<&str> = draft.findings.iter().map(|f| f.kind.as_str()).collect();
        assert!(!kinds.contains(&"document_missing"));
        assert!(!kinds.contains(&"document_invalid"));
        assert!(kinds.contains(&"activities_too_few"));

        // A short document fails the length floor through the same validator.
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: "## 描述\n太短\n## 例子\n还是短\n## 验证\n依然短".into(),
        }]);
        assert!(draft
            .findings
            .iter()
            .any(|f| f.kind == "document_invalid"
                && f.message.contains("non-whitespace characters")));

        // 补齐客观题后客观题下限告警消失（概念绑定校验已随概念体系退役，
        // 题目不再携带 concept 绑定）。
        draft.apply_ops(vec![LessonOp::SetDocument {
            document: long_document(),
        }]);
        draft.apply_ops(vec![
            LessonOp::AddActivity {
                activity: activity_json("single_choice", serde_json::json!({
                    "options": ["权利", "义务", "债务"], "answer": "权利"
                })),
            },
            LessonOp::AddActivity {
                activity: activity_json("true_false", serde_json::json!({ "answer": true })),
            },
            LessonOp::AddActivity {
                activity: activity_json("reflection", serde_json::json!({ "answer": null })),
            },
        ]);
        assert!(!draft
            .findings
            .iter()
            .any(|f| f.kind == "objective_activities_too_few"));
        assert!(!draft
            .findings
            .iter()
            .any(|f| f.severity == SEV_DANGER && f.kind.starts_with("activity")));
    }

    #[test]
    fn finish_gate_converts_a_clean_draft_into_lesson_output() {
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![
            LessonOp::SetDocument {
                document: long_document(),
            },
            LessonOp::SetEstimatedMinutes { minutes: 15 },
            LessonOp::AddActivity {
                activity: activity_json("single_choice", serde_json::json!({
                    "options": ["权利", "义务", "债务"], "answer": "权利",
                    // sq1（R-c）：evidence_missing 升 danger——objective 题
                    // 缺 evidence 挡发布，fixture 带逐字引用（已知变更）。
                    "evidence": "买方持有权利，卖方负有义务。"
                })),
            },
            LessonOp::AddActivity {
                activity: activity_json("true_false", serde_json::json!({
                    "answer": false, "evidence": "买方持有权利，卖方负有义务。"
                })),
            },
            LessonOp::AddActivity {
                activity: activity_json("reflection", serde_json::json!({ "answer": null })),
            },
        ]);
        assert!(draft.findings.iter().all(|f| f.severity != SEV_DANGER));
        let output = draft.to_output();
        assert_eq!(output.estimated_minutes, 15);
        assert_eq!(output.activities.len(), 3);
        assert!(output.summary.contains("## 描述"));
        // The gate itself lives on the service facade; here only the shape.
        assert_eq!(draft.view("d1").grounding, "excerpt:docs/basics.md");
    }

    #[test]
    fn rejected_ops_do_not_bump_the_revision() {
        let mut draft = LessonDraft::new(context());
        let report = draft.apply_ops(vec![
            LessonOp::RemoveActivity { position: 3 },
            LessonOp::SetEstimatedMinutes { minutes: 0 },
        ]);
        assert_eq!(report.accepted.len(), 0);
        assert_eq!(report.rejected.len(), 2);
        assert_eq!(report.revision, 0, "no accepted op, no revision bump");
        assert_eq!(report.rejected[0].op, "remove_activity");
        assert!(report.rejected[1].reason.contains("1-240"));

        let report = draft.apply_ops(vec![LessonOp::SetEstimatedMinutes { minutes: 20 }]);
        assert_eq!(report.revision, 1);
        assert_eq!(draft.estimated_minutes, 20);
    }

    fn manifest_pack(key: &str, kind: SectionKind, visual: &str) -> SectionPack {
        SectionPack {
            section_key: key.into(),
            kind,
            title: format!("t-{key}"),
            points: String::new(),
            visual: visual.into(),
            body_md: String::new(),
            degraded: false,
        }
    }

    /// f3 图线打回通道（4.2/A3）：坏 mermaid 的 op 被 validate_body 拒（拒绝
    /// 理由含 lint 定位与处置指引），正文不入库；重提合法 mermaid 过闸。
    /// lint 打回事件计数留痕（publish 帧 viz_lint_events 的数据源）。
    #[test]
    fn viz_lint_rejects_the_bad_mermaid_op_then_accepts_the_fixed_resubmit() {
        let mut draft = LessonDraft::new(context());
        draft
            .apply_ops(vec![LessonOp::SetSectionManifest {
                sections: vec![
                    manifest_pack("s1", SectionKind::Concept, "流程图"),
                    manifest_pack("s2", SectionKind::Practice, "无"),
                ],
                capacity_note: None,
            }])
            .accepted
            .into_iter()
            .next()
            .expect("manifest accepted");
        let prose =
            "这是一个足够长的概念讲解正文段落，用于通过节级质检门的文字下限要求。".repeat(6);
        // op 面红样取 fix_mermaid_quotes 不可吸收的形态（两个 `[` 开、无闭合
        // `]`——无引号跨度可包裹，fix 原样返回，块级净差 +2 必红）。法证原行
        // 本体在 lint 层红样钉死（models::viz_lint_tests）；它经 fix 的引号改
        // 写后括号恰被"配平"（现行为不动，蓝图禁区），op 面不再对它打回。
        let bad = format!(
            "## t-s1\n\n```mermaid\nflowchart TD\n\
             A[本金 P -->|算利息| B[利息1\n```\n\n{prose}"
        );
        let report = draft.apply_ops(vec![LessonOp::SetSectionBody {
            section_key: "s1".into(),
            body: bad,
        }]);
        assert_eq!(report.rejected.len(), 1, "坏块 op 被拒");
        assert!(
            report.rejected[0]
                .reason
                .contains("invalid visualization block syntax"),
            "{}",
            report.rejected[0].reason
        );
        assert!(
            report.rejected[0].reason.contains("修复该围栏块语法"),
            "{}",
            report.rejected[0].reason
        );
        assert!(draft.section_bodies.is_empty(), "被拒正文不入库");
        // 计数按 issue 条：该坏块两条查项同时命中（括号净差 +2 + 泄漏端点
        // 「P」无形状定义）→ 2 条事件。
        assert_eq!(draft.viz_lint_events, 2, "lint 打回事件计数");

        // 重提合法 mermaid 过闸；观察条不误报。
        let good = format!(
            "## t-s1\n\n```mermaid\nflowchart TD\n\
             A[本金] -->|计息| B[本息]\n```\n\n{prose}"
        );
        let report = draft.apply_ops(vec![LessonOp::SetSectionBody {
            section_key: "s1".into(),
            body: good,
        }]);
        assert_eq!(report.accepted.len(), 1, "合法 mermaid 过闸");
        assert_eq!(draft.viz_lint_events, 2, "合法重提不计事件");
        assert!(!draft.findings.iter().any(|f| f.kind == "viz_block_lint"));

        // 模型不得走私 degraded 豁免（f3：系统 mutation 专属标记，op 入口
        // 统一清零——demo 硬门豁免只属于终检兜底面）。
        let smuggled: LessonOp = serde_json::from_value(serde_json::json!({
            "op": "set_section_manifest",
            "sections": [
                { "section_key": "s1", "kind": "concept", "title": "t-s1",
                  "points": "", "visual": "流程图", "degraded": true },
                { "section_key": "s2", "kind": "practice", "title": "t-s2",
                  "points": "", "visual": "无", "degraded": true }
            ]
        }))
        .expect("op JSON parses");
        draft.apply_ops(vec![smuggled]);
        assert!(
            draft
                .section_manifest
                .iter()
                .flatten()
                .all(|section| !section.degraded),
            "op 入口的 degraded 被清零"
        );
    }

    /// f3 观察条（4.5）：存量坏块（重规划保留/跨版本续跑等旁路入库形态）
    /// 在审计里以 viz_block_lint warning 点名（修复对照行的触发源）；
    /// danger 面由 section_invalid 承载（lint 已并入 validate_body）。
    #[test]
    fn audit_names_stored_broken_visual_blocks_as_viz_block_lint_warnings() {
        let mut draft = LessonDraft::new(context());
        draft
            .apply_ops(vec![LessonOp::SetSectionManifest {
                sections: vec![
                    manifest_pack("s1", SectionKind::Concept, "流程图"),
                    manifest_pack("s2", SectionKind::Practice, "无"),
                ],
                capacity_note: None,
            }])
            .accepted
            .into_iter()
            .next()
            .expect("manifest accepted");
        let prose =
            "这是一个足够长的概念讲解正文段落，用于通过节级质检门的文字下限要求。".repeat(6);
        let bad = format!(
            "## t-s1\n\n```mermaid\nflowchart TD\n\
             A[[\"第1期 本金 P] -->|\"算利息 P×利率\"| B[利息1\"]\n```\n\n{prose}"
        );
        // 旁路入库（字段直塞，不过 op）——lint 落地前已存量的正文形态。
        draft.section_bodies.insert(
            "s1".to_owned(),
            (
                bad,
                Some(manifest_pack("s1", SectionKind::Concept, "流程图")),
            ),
        );
        draft.refresh_audit();
        let warning = draft
            .findings
            .iter()
            .find(|finding| finding.kind == "viz_block_lint")
            .expect("存量坏块被点名");
        assert_eq!(warning.severity, SEV_WARNING, "观察条非阻断");
        assert!(warning.message.contains("s1"), "{}", warning.message);
        assert!(warning.message.contains("修复该围栏块语法"));
        assert!(
            draft.findings.iter().any(|finding| finding.kind == "section_invalid"
                && finding.severity == SEV_DANGER),
            "lint 违约经 validate_body 进 danger"
        );
    }

    /// 「无」声明监督（ADR-0008）：概念/例题节全部声明 visual=无 时审计给
    /// 非阻断 warning 点名；只要有一节声明了具体形态，警告即消失。
    #[test]
    fn visual_none_heavy_warns_when_every_content_section_declares_none() {
        let mut draft = LessonDraft::new(context());
        draft
            .apply_ops(vec![LessonOp::SetSectionManifest {
                sections: vec![
                    manifest_pack("s1", SectionKind::Concept, "无"),
                    manifest_pack("s2", SectionKind::Example, "无"),
                    manifest_pack("s3", SectionKind::Practice, "无"),
                ],
                capacity_note: None,
            }])
            .accepted
            .into_iter()
            .next()
            .expect("manifest accepted");
        let warning = draft
            .findings
            .iter()
            .find(|f| f.kind == "visual_none_heavy")
            .expect("an all-无 manifest must be named");
        assert_eq!(warning.severity, SEV_WARNING, "supervision warns, it never blocks");
        assert!(warning.message.contains("visual=无"));

        // 具体声明落位（练习节无关本检查）——警告消失。
        draft
            .apply_ops(vec![LessonOp::SetSectionManifest {
                sections: vec![
                    manifest_pack("s1", SectionKind::Concept, "表格"),
                    manifest_pack("s2", SectionKind::Example, "公式"),
                    manifest_pack("s3", SectionKind::Practice, "无"),
                ],
                capacity_note: None,
            }])
            .accepted
            .into_iter()
            .next()
            .expect("replan accepted");
        assert!(!draft
            .findings
            .iter()
            .any(|f| f.kind == "visual_none_heavy"));
    }

    /// sr1：manifest 重排真整组替换——被放弃键的已写正文机械驱逐，孤儿不
    /// 进发布面；幸存键的「已写正文按 key 保留」语义原样（G1-R 真实课程
    /// 重生臂 9 节重复课时页实锤的回归钉）。
    #[test]
    fn manifest_replan_evicts_orphan_bodies_and_sections_follow_manifest() {
        let mut draft = LessonDraft::new(context());
        let prose =
            "这是一个足够长的概念讲解正文段落，用于通过节级质检门的文字下限要求。".repeat(6);
        let concept_body = |heading: &str| {
            format!(
                "## {heading}\n\n```mermaid\nflowchart TD\nA[本金] -->|计息| B[本息]\n```\n\n{prose}"
            )
        };
        // 首排：s1 概念 + s2 练习；s1 写正文。
        draft
            .apply_ops(vec![LessonOp::SetSectionManifest {
                sections: vec![
                    manifest_pack("s1", SectionKind::Concept, "流程图"),
                    manifest_pack("s2", SectionKind::Practice, "无"),
                ],
                capacity_note: None,
            }])
            .accepted
            .into_iter()
            .next()
            .expect("manifest accepted");
        draft.apply_ops(vec![LessonOp::SetSectionBody {
            section_key: "s1".into(),
            body: concept_body("t-s1"),
        }]);
        assert!(
            draft.section_bodies.contains_key("s1"),
            "s1 正文过可视化门落库（测试自身的红绿前提）"
        );

        // 重排换键名：sA 概念 + s2 练习——s1 被放弃。
        draft
            .apply_ops(vec![LessonOp::SetSectionManifest {
                sections: vec![
                    manifest_pack("sA", SectionKind::Concept, "流程图"),
                    manifest_pack("s2", SectionKind::Practice, "无"),
                ],
                capacity_note: None,
            }])
            .accepted
            .into_iter()
            .next()
            .expect("replan accepted");

        // 被放弃键 s1 的正文被驱逐；清单内键不受影响。
        assert!(
            !draft.section_bodies.contains_key("s1"),
            "被放弃键 s1 的已写正文被整组替换驱逐"
        );
        assert!(draft.section_bodies.len() <= 2, "无清单外残留");
        // 孤儿不进发布面（此刻清单内仅 sA 已写正文）。
        let sections = draft.sections();
        assert!(
            sections.iter().all(|section| section.section_key != "s1"),
            "s1 孤儿不进发布面"
        );

        // 幸存键 s2 语义原样 + 新键 sA 写正文后发布 = 清单序 [sA, s2]。
        draft.apply_ops(vec![LessonOp::SetSectionBody {
            section_key: "sA".into(),
            body: concept_body("t-sA"),
        }]);
        let s2_report = draft.apply_ops(vec![LessonOp::SetSectionBody {
            section_key: "s2".into(),
            body: "## t-s2\n\n练习节只写能力目标与作答引导，不超过两百五十字的正文字数上限要求；作答前先圈出每个值，再逐值写依据。".into(),
        }]);
        assert!(
            s2_report.rejected.is_empty(),
            "s2 正文被拒: {:?}",
            s2_report.rejected
        );
        let sections = draft.sections();
        assert_eq!(
            sections
                .iter()
                .map(|section| section.section_key.as_str())
                .collect::<Vec<_>>(),
            vec!["sA", "s2"],
            "发布节集合=清单数且顺序=清单序"
        );
    }

    /// ── k03：est 时长预算行 + 超容自报 capacity_note ──

    /// 预算行装配：est 值逐字在场；开关取值判定只认 off/0/false。
    #[test]
    fn est_budget_line_embeds_est_and_switch_values_are_strict() {
        let line = render_est_budget_line(20);
        assert!(line.contains("时长预算：20 分钟"), "{line}");
        assert!(line.contains("节点尺寸锚"), "{line}");
        for value in ["off", "OFF", "0", "false", " False "] {
            assert!(!est_budget_enabled_value(Some(value)), "{value:?} 关");
        }
        for value in ["on", "1", "true", "", "disable"] {
            assert!(est_budget_enabled_value(Some(value)), "{value:?} 不关");
        }
    }

    /// ── n3：Known Names 行 / teaches 档位行 / 先例块（渲染面）──

    /// Known Names 行：名单逐字在场 + 边界措辞；空名单整行省略（None）。
    #[test]
    fn known_names_line_renders_the_boundary_and_omits_empty() {
        assert_eq!(render_known_names_line(&[]), None, "空名单整行省略");
        let line = render_known_names_line(&["对数收益率".into(), "历史波动率".into()])
            .expect("非空名单有行");
        assert!(line.contains("课程已知概念"), "{line}");
        assert!(line.contains("对数收益率、历史波动率"), "{line}");
        assert!(line.contains("本课已教 ∪ 已会声明"), "{line}");
        assert!(line.contains("名单外的领域名词不引入"), "{line}");
    }

    /// teaches 档位行：深度角（概念（档位））逐字在场；空 teaches 省行。
    #[test]
    fn teaches_tier_line_renders_the_depth_anchor_and_omits_empty() {
        assert_eq!(render_teaches_tier_line(&[]), None, "空 teaches 省行");
        let line = render_teaches_tier_line(&[("历史波动率".into(), "知道".into())])
            .expect("非空档位有行");
        assert!(line.contains("节点档位"), "{line}");
        assert!(line.contains("历史波动率（知道）"), "{line}");
        assert!(line.contains("内容形态与练习形态按档位定"), "{line}");
    }

    /// 先例块（p02 双传收敛）：概念 ← 节点映射只承载概念归属 + 用名纪律
    /// 所需的最小事实——前置路径条目已带节点要点摘要，本块不再重复节
    /// 清单（无括注尾巴、无「正文未生成」标记）；空先例整块省略。
    #[test]
    fn precedent_block_renders_concept_node_mapping_and_omits_empty() {
        assert_eq!(render_precedent_block(&[]), None, "空先例整块省略");
        let block = render_precedent_block(&[
            LessonPrecedent {
                concept: "对数收益率".into(),
                node_name: "收益率与对数收益率".into(),
            },
            LessonPrecedent {
                concept: "历史波动率".into(),
                node_name: "未生成节点".into(),
            },
        ])
        .expect("非空先例有块");
        assert!(block.contains("已建立先例"), "{block}");
        assert!(block.contains("概念「对数收益率」← 节点「收益率与对数收益率」"), "{block}");
        assert!(block.contains("概念「历史波动率」← 节点「未生成节点」"), "{block}");
        // 双传收敛：节清单不进先例块（细节由前置路径承载），零正文场景
        // 不再有「（正文未生成）」尾巴。
        assert!(!block.contains("概念：对数收益"), "{block}");
        assert!(!block.contains("例题：换算"), "{block}");
        assert!(!block.contains("正文未生成"), "{block}");
    }

    /// 前置路径块头（p02 B 双头合并）：单一头吸收「前置契约」句——不再
    /// 出现独立的「前置契约：」行；档位标尺括注由 render_prerequisite_path
    /// 保留一次。空/空白路径整块省略（起点节点「没有前置」句照走旧分支）。
    #[test]
    fn prerequisite_path_block_renders_single_merged_head() {
        assert_eq!(render_prerequisite_path_block(""), None, "空路径整块省略");
        assert_eq!(
            render_prerequisite_path_block("   \n"),
            None,
            "空白路径按缺席折叠"
        );
        let block = render_prerequisite_path_block(
            "- 对数收益率（学习者应已掌握到「会用」）：\n   定义：价格比取对数的一阶近似收益度量",
        )
        .expect("非空路径有块");
        assert!(
            block.starts_with(
                "前置路径（学习者到达本节点前应已掌握，按学习顺序；概念已由其他节点教到标注档位——不要重新讲授，只在必要时按该档位复述或引用。条目下的要点是各前置实际教过的内容——不要重复讲授）：\n"
            ),
            "{block}"
        );
        assert!(block.contains("- 对数收益率"), "{block}");
        // 单头单次：块内不再有独立「前置契约：」行。
        assert!(!block.contains("前置契约："), "{block}");
    }

    /// 图臂头两行（p02 C 空值行省略）：goal/degree 齐全两行在场；degree
    /// 空白省「程度声明」行；全空两行全省（known_names 省行先例同形）。
    #[test]
    fn graph_goal_degree_lines_omit_empty_values() {
        let both = render_graph_goal_degree_lines(
            "  理解衍生品的基础计量工具  ",
            "聚焦场内标准期权，不含结构性产品",
        );
        assert_eq!(
            both,
            "学习目标：理解衍生品的基础计量工具\n程度声明：聚焦场内标准期权，不含结构性产品\n",
            "{both}"
        );
        let no_degree = render_graph_goal_degree_lines("理解衍生品的基础计量工具", "   ");
        assert_eq!(
            no_degree,
            "学习目标：理解衍生品的基础计量工具\n",
            "{no_degree}"
        );
        assert!(!no_degree.contains("程度声明"), "{no_degree}");
        let all_empty = render_graph_goal_degree_lines("", "  ");
        assert_eq!(all_empty, "", "全空两行全省");
    }

    /// 「学习者基础声明」行（ac6-1）：声明非空（trim 后）渲染一行、格式
    /// 逐字固定（真机冒烟机械 grep 面）；空/空白整行省略（`None`——受众
    /// 行/known_names 行省行先例同形）。
    #[test]
    fn learner_basis_line_renders_only_when_declared() {
        let declared = render_learner_basis_line("已修完宏观经济学与线性代数");
        assert_eq!(
            declared.as_deref(),
            Some("学习者基础声明：已修完宏观经济学与线性代数\n"),
            "{declared:?}"
        );
        // 首尾空白折叠（行值 trim 后原样）。
        let padded = render_learner_basis_line("  已修完线性代数  ");
        assert_eq!(
            padded.as_deref(),
            Some("学习者基础声明：已修完线性代数\n"),
            "{padded:?}"
        );
        // 未声明臂：空与空白整行省略。
        assert_eq!(render_learner_basis_line(""), None, "空串 = 未声明，整行省略");
        assert_eq!(render_learner_basis_line("   "), None, "空白串 = 未声明，整行省略");
    }

    /// 无简报尾注（p02 C，真机 L33）：列项动态拼装——空值项省略，不再
    /// 指向空白程度声明；两项齐全时逐字等于旧行（既有形态零变化）。
    #[test]
    fn graph_no_brief_note_omits_empty_items() {
        let full = render_graph_no_brief_note("理解衍生品的基础计量工具", "聚焦场内标准期权");
        assert_eq!(
            full,
            "\n学习图节点没有课程简报：内容忠于学习目标、程度声明与前置/后续节点段落。\n",
            "{full}"
        );
        let no_degree = render_graph_no_brief_note("理解衍生品的基础计量工具", " ");
        assert_eq!(
            no_degree,
            "\n学习图节点没有课程简报：内容忠于学习目标与前置/后续节点段落。\n",
            "{no_degree}"
        );
        let all_empty = render_graph_no_brief_note("", "");
        assert_eq!(
            all_empty,
            "\n学习图节点没有课程简报：内容忠于前置/后续节点段落。\n",
            "{all_empty}"
        );
    }

    /// 旧叫法行方向化（p02 D）：「本课现用名（旧称：…）」——首现概念与
    /// 旧叫法并读不再可能误读（真机首现概念恰为行内正名，「X 又叫 Y +
    /// 正文不使用」的方向读法易误伤）；数据面零改动（aliases 仍为活跃
    /// 别名池投影）。夹具用「实际波动率」作历史波动率的同义名（u11 同款
    /// 事实勘误：贝塔系数是市场敏感度，不是波动率的别名）。ac14 item 2 起
    /// `render_text` 读进程 env（别名措辞开关）——env 是进程全局态：
    /// `#[serial]` + 缺省臂（无守卫即基线）。
    #[test]
    #[serial_test::serial]
    fn concept_faces_aliases_line_reads_direction_explicitly() {
        let faces = GraphConceptFaces {
            first_seen: vec!["历史波动率".into()],
            returning: Vec::new(),
            ref_names: Vec::new(),
            aliases: vec![(
                "历史波动率".into(),
                vec!["实际波动率".into(), "Beta".into()],
            )],
        };
        let text = faces.render_text();
        assert!(
            text.contains(
                "- 本课现用名（别处可能见过的旧叫法正文不使用，必要时括注一次帮助辨认）：历史波动率（旧称：实际波动率/Beta）"
            ),
            "{text}"
        );
        // 旧方向措辞退场：「X 又叫 Y」不再出现。
        assert!(!text.contains("又叫"), "{text}");
    }

    /// ac14 item 2 别名行措辞（`NOMI_LEARNING_ALIAS_WORDING`，纯函数双臂
    /// 面——env 不进单测）：off 臂 = 基线行逐字（「旧称：」标签 +「必要时
    /// 括注一次」指令——真机 ac7 样本里模型把标签格式照抄进正文的病灶
    /// 行）；on 臂 =「现用名 X（别处也叫 a / b）」+ 指令改「正文只用现用名
    /// ……不要把别名清单抄进正文」，全段零「旧称」子串（ac14(1) 泄露门
    /// 若扩到标签措辞，两者不互搏）。无别名的概念面两臂逐字节一致（开关
    /// 只碰别名行）。
    #[test]
    fn concept_faces_alias_wording_off_arm_is_baseline_and_on_arm_drops_the_label() {
        let faces = GraphConceptFaces {
            first_seen: vec!["历史波动率".into()],
            returning: Vec::new(),
            ref_names: Vec::new(),
            aliases: vec![(
                "历史波动率".into(),
                vec!["实际波动率".into(), "Beta".into()],
            )],
        };
        // off 臂：基线逐字——整段全等断言（CR-06 补审收口：别名行
        // contains 之上加全文全等，off 臂与开关前基线逐字节同源，
        // ac5-2/ac13 同款钉法；字面 = p02 D 钉测试的行 + 段骨架）。
        let off = faces.render_text_with_alias_wording(false);
        assert_eq!(
            off,
            "概念面（本节点要教的概念如何登场——只约束本节点 teaches 的概念）：\n\
             - 登场纪律：首现概念先用情境引出再给正式定义；非首现概念一两句话回收即可，不重新讲授。\n\
             - 用名纪律：正文以本节点标注的名字开讲（前置路径标了引用名的用引用名），正名只在首次出现时括注一次；同一概念从头到尾用同一个名字，不混用别名。\n\
             - 首现（先引入再定义）：历史波动率\n\
             - 本课现用名（别处可能见过的旧叫法正文不使用，必要时括注一次帮助辨认）：历史波动率（旧称：实际波动率/Beta）"
        );
        assert!(
            off.contains(
                "- 本课现用名（别处可能见过的旧叫法正文不使用，必要时括注一次帮助辨认）：历史波动率（旧称：实际波动率/Beta）"
            ),
            "{off}"
        );

        // on 臂：标签格式整段退场，改「别处也叫」方向 + 指令改写。
        let on = faces.render_text_with_alias_wording(true);
        assert!(
            on.contains("现用名 历史波动率（别处也叫 实际波动率 / Beta）"),
            "{on}"
        );
        assert!(
            on.contains(
                "正文只用现用名；学习者可能在别处见过别的叫法，首次出现时可以括注『亦称 X』一次，不要把别名清单抄进正文"
            ),
            "{on}"
        );
        assert!(!on.contains("旧称"), "on 臂零「旧称」子串: {on}");
        assert!(
            !on.contains("别处可能见过的旧叫法正文不使用"),
            "旧指令整句退场: {on}"
        );

        // 无别名：开关只碰别名行——两臂逐字节一致。
        let mut no_aliases = faces.clone();
        no_aliases.aliases = Vec::new();
        assert_eq!(
            no_aliases.render_text_with_alias_wording(true),
            no_aliases.render_text_with_alias_wording(false),
            "无别名的概念面两臂逐字节一致"
        );
    }

    /// 声明面骨架行（absorb-8 z03，learnhub #205 契约 v2.17）：两字段齐 =
    /// 两行在场；单缺席 = 只渲染在场行；全空/全缺席 = 整段省略（`None`，
    /// 旧档零变化——Known Names 省行先例同形）。
    #[test]
    fn intent_scope_lines_render_present_rows_and_omit_absent() {
        // 全缺席（旧档）与全空串（DB 默认折叠后的等价形）= 整段省略。
        assert_eq!(render_intent_scope_lines(None, None), None, "旧档整段省略");
        assert_eq!(
            render_intent_scope_lines(Some(""), Some("   ")),
            None,
            "空串/空白串按缺席折叠"
        );
        // 两字段齐：两行逐字在场（行格式逐字固定——真机冒烟机械 grep 面）。
        let both = render_intent_scope_lines(
            Some("在收益率之后解释波动率，承接换算例题"),
            Some("教波动率的直观刻画；不引入 GARCH 模型"),
        )
        .expect("两字段齐有两行");
        assert!(both.contains("创建意图：在收益率之后解释波动率，承接换算例题\n"), "{both}");
        assert!(
            both.contains("教学范围：教波动率的直观刻画；不引入 GARCH 模型（范围外内容不教，越界点名不构成引用）\n"),
            "{both}"
        );
        // 单缺席：只渲染在场行（缺 intent 只出范围行，反之亦然）。
        let scope_only =
            render_intent_scope_lines(None, Some("教基本运算；不展开对数")).expect("有 scope 有行");
        assert!(scope_only.starts_with("教学范围："), "{scope_only}");
        assert!(!scope_only.contains("创建意图"), "{scope_only}");
        let intent_only =
            render_intent_scope_lines(Some("补齐内存安全主线"), None).expect("有 intent 有行");
        assert!(intent_only.starts_with("创建意图："), "{intent_only}");
        assert!(!intent_only.contains("教学范围"), "{intent_only}");
    }

    /// est 铸值（k03/#178）：图节点带 est 时草稿 estimated_minutes 以节点
    /// 尺寸锚开盘（模型仍可 set_estimated_minutes 复议）；传统课时维持旧
    /// 默认 10；越界 est（>240）不铸回旧默认。
    #[test]
    // 读 `NOMI_LEARNING_EST_BUDGET` 开关（est_budget_enabled）——必须与改写
    // 该环境变量的 serial 开关臂测试互斥（并行读到 off 臂 = 铸值消失）。
    #[serial_test::serial]
    fn draft_seeds_estimated_minutes_from_the_node_est() {
        let mut ctx = context();
        ctx.graph = Some(GraphLessonContext {
            goal: "g".into(),
            degree_statement: "d".into(),
            prerequisite_path: String::new(),
            upcoming_nodes: String::new(),
            concept_faces: None,
            est_minutes: Some(20),
            known_names: None,
            teaches_tiers: Vec::new(),
            precedents: Vec::new(),
            intent: None,
            scope: None,
            learner_basis: String::new(),
            node_difficulty: None,
        });
        assert_eq!(LessonDraft::new(ctx).estimated_minutes, 20, "节点 est 铸值");

        // 传统课时（graph None）：旧默认。
        assert_eq!(LessonDraft::new(context()).estimated_minutes, 10);

        // 越界 est 不铸（草稿键值域 1-240）。
        let mut ctx = context();
        ctx.graph = Some(GraphLessonContext {
            goal: "g".into(),
            degree_statement: "d".into(),
            prerequisite_path: String::new(),
            upcoming_nodes: String::new(),
            concept_faces: None,
            est_minutes: Some(500),
            known_names: None,
            teaches_tiers: Vec::new(),
            precedents: Vec::new(),
            intent: None,
            scope: None,
            learner_basis: String::new(),
            node_difficulty: None,
        });
        assert_eq!(LessonDraft::new(ctx).estimated_minutes, 10, "越界 est 回默认");
    }

    /// 开关生效：off 时 est_budget_enabled() 为 false（默认开）。
    #[test]
    #[serial_test::serial]
    fn est_budget_switch_toggles_the_env_gate() {
        let _off = crate::switches::switch_env_guard(EST_BUDGET_SWITCH_ENV, Some("off"));
        assert!(!est_budget_enabled(), "off 臂关闭预算行与自报");

        drop(_off);
        let _on = crate::switches::switch_env_guard(EST_BUDGET_SWITCH_ENV, Some("on"));
        assert!(est_budget_enabled(), "on 臂开启");
    }

    /// capacity_note 形状三态：缺席合法 / 非空通过（trim 保留）/ 空白串
    /// 按空裁成 None——恶劣值永不退稿。
    #[test]
    #[serial_test::serial]
    fn capacity_note_shape_is_non_empty_string_or_absent() {
        assert_eq!(normalize_capacity_note(None), None, "缺席合法");
        assert_eq!(
            normalize_capacity_note(Some("  节 s2 明显超容，约多 8 分钟  ")),
            Some("节 s2 明显超容，约多 8 分钟".into()),
            "非空自报 trim 保留"
        );
        assert_eq!(normalize_capacity_note(Some("   \n\t ")), None, "空白按缺席");

        // 计划 op 三态走通：只收非空自报，不产生 danger。
        let mut draft = LessonDraft::new(context());
        let report = draft.apply_ops(vec![LessonOp::SetSectionManifest {
            sections: vec![
                manifest_pack("s1", SectionKind::Concept, "表格"),
                manifest_pack("s2", SectionKind::Practice, "无"),
            ],
            capacity_note: Some("  s1 规划偏长，预计超 6 分钟 ".into()),
        }]);
        assert_eq!(report.accepted.len(), 1);
        assert_eq!(
            draft.capacity_note.as_deref(),
            Some("s1 规划偏长，预计超 6 分钟")
        );
        assert!(!draft
            .findings
            .iter()
            .any(|f| f.severity == SEV_DANGER && f.kind == "over_capacity"));
        // 观察条点名（warning 非阻断）。
        assert!(
            draft
                .findings
                .iter()
                .any(|f| f.severity == SEV_WARNING && f.kind == "over_capacity"),
            "自报进观察条: {:?}",
            draft.findings
        );

        // 空白自报 → 缺席（重规划覆盖）。
        draft.apply_ops(vec![LessonOp::SetSectionManifest {
            sections: vec![
                manifest_pack("s1", SectionKind::Concept, "表格"),
                manifest_pack("s2", SectionKind::Practice, "无"),
            ],
            capacity_note: Some("   ".into()),
        }]);
        assert_eq!(draft.capacity_note, None);
        assert!(!draft.findings.iter().any(|f| f.kind == "over_capacity"));
    }

    /// 开关 off 臂：计划工具的自报键按缺席处理（=旧行为）。
    #[test]
    #[serial_test::serial]
    fn capacity_note_is_ignored_when_the_switch_is_off() {
        let _restore = crate::switches::switch_env_guard(EST_BUDGET_SWITCH_ENV, Some("off"));

        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetSectionManifest {
            sections: vec![
                manifest_pack("s1", SectionKind::Concept, "表格"),
                manifest_pack("s2", SectionKind::Practice, "无"),
            ],
            capacity_note: Some("超容 10 分钟".into()),
        }]);
        assert_eq!(draft.capacity_note, None, "off 臂忽略自报键");
    }

    /// 透传：inspect 投影与 to_output 报告面都带自报；旧课时包（无键）
    /// 反序列化兼容为 None。
    #[test]
    #[serial_test::serial]
    fn capacity_note_projects_to_inspect_and_output_and_old_packages_still_parse() {
        let mut draft = LessonDraft::new(context());
        draft.apply_ops(vec![LessonOp::SetSectionManifest {
            sections: vec![
                manifest_pack("s1", SectionKind::Concept, "表格"),
                manifest_pack("s2", SectionKind::Practice, "无"),
            ],
            capacity_note: Some("s1 偏长".into()),
        }]);
        assert_eq!(draft.inspect().capacity_note.as_deref(), Some("s1 偏长"));
        assert_eq!(draft.to_output().capacity_note.as_deref(), Some("s1 偏长"));

        // 旧包（无 capacity_note 键）→ None，不报错。
        let legacy: LessonOutput = serde_json::from_value(serde_json::json!({
            "summary": "## 描述\n旧正文\n",
            "estimated_minutes": 15,
            "activities": [],
            "sections": [],
            "degraded_keys": []
        }))
        .expect("旧课时包可反序列化");
        assert_eq!(legacy.capacity_note, None);
        // 未自报的草稿同样缺席。
        assert_eq!(LessonDraft::new(context()).to_output().capacity_note, None);
    }

    /// e1 段级续跑读数：inspect 视图的 section_bodies 按清单序携带已落库
    /// 节（key + 非空字符数）；缺正文的节不出现；单篇旧草稿（无清单）为
    /// 空。生成面幂等跳过与续跑开场都读这份投影（认知与执法单源）。
    #[test]
    fn inspect_view_carries_section_body_summaries_in_manifest_order() {
        let mut draft = LessonDraft::new(context());
        // 清单前不产生投影（无清单 = 单篇形态）。
        assert!(draft.inspect().section_bodies.is_empty());

        draft.apply_ops(vec![LessonOp::SetSectionManifest {
            sections: vec![
                manifest_pack("s1", SectionKind::Concept, "表格"),
                manifest_pack("s2", SectionKind::Practice, "无"),
            ],
            capacity_note: None,
        }]);
        assert!(draft.inspect().section_bodies.is_empty(), "规划后未写正文仍为空");

        draft.apply_ops(vec![
            LessonOp::SetSectionBody {
                section_key: "s2".into(),
                // 练习节下限 40 非空字符（只写能力目标与作答引导）。
                body: format!("## t-s2\n\n完成以下判断题，检验对本节要点的掌握；{}", "作答后阅读解析回顾关键区别。".repeat(2)),
            },
            LessonOp::SetSectionBody {
                section_key: "s1".into(),
                // 概念节：清单声明了「表格」visual，正文须真带表格（承诺兑现
                // 门）且剥可视化后纯文字过下限（ComplexityTier::Low 150）。
                body: format!(
                    "## t-s1\n\n| 要点 | 说明 |\n| --- | --- |\n| 甲 | 乙 |\n\n{}\n",
                    "这是一段足够长的概念讲解正文，用于通过节级质检门的文字下限。".repeat(8)
                ),
            },
        ]);
        let bodies = draft.inspect().section_bodies;
        assert_eq!(bodies.len(), 2, "两节都已落库");
        // 清单序（s1, s2），不随写入序漂移。
        assert_eq!(bodies[0].section_key, "s1");
        assert_eq!(bodies[1].section_key, "s2");
        // 非空字符口径：与节级质检长度底数一致（尾随空白不计）。
        let s1_body = format!(
            "## t-s1\n\n| 要点 | 说明 |\n| --- | --- |\n| 甲 | 乙 |\n\n{}\n",
            "这是一段足够长的概念讲解正文，用于通过节级质检门的文字下限。".repeat(8)
        );
        assert_eq!(bodies[0].chars, s1_body.chars().filter(|c| !c.is_whitespace()).count());
    }

    // ── u07：档位优先序开关 + 节长上限 warning ──────────────────────────

    use crate::LearningService;

    /// NOMI_LEARNING_* 开关 env 窗口单源在 `crate::switches::switch_env_guard`
    ///（四份脚手架收拢）；本面便捷形（串行写 env——并行测试互踩的竞态教训）。
    fn tier_priority_env_guard(value: &'static str) -> impl Drop {
        crate::switches::switch_env_guard(TIER_PRIORITY_SWITCH_ENV, Some(value))
    }

    /// 档位优先序开关（u07）的取值判定断言住 `crate::switches`（三件套收拢
    /// 面同一份纯函数测试）；本文件只留进程读数的行为臂（见下方 env 守卫
    /// 的 on/off 两臂测试）。

    /// 节长预算锚映射（u07）：teaches 档位最高档 → 文字预算档（与
    /// prose_budget_rules 同源 ComplexityTier::prose_budget）——知道 = 低
    /// 150、会用 = 中 250、能教 = 高 400；混档取最高；无档位（传统线/零
    /// teaches）= 中档。上限 = 锚 × 2（票面口径），由消费面乘。
    #[test]
    fn tier_prose_budget_cap_maps_teaching_tier_to_budget_anchor() {
        let tiers = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
            rows.iter()
                .map(|(name, tier)| ((*name).to_owned(), (*tier).to_owned()))
                .collect()
        };
        assert_eq!(
            tier_prose_budget_cap(&tiers(&[("历史波动率", "知道")])),
            ComplexityTier::Low.prose_budget(),
            "知道档 = 低档锚"
        );
        assert_eq!(
            tier_prose_budget_cap(&tiers(&[("期权定价", "会用")])),
            ComplexityTier::Mid.prose_budget(),
            "会用档 = 中档锚"
        );
        assert_eq!(
            tier_prose_budget_cap(&tiers(&[("希腊字母", "能教")])),
            ComplexityTier::High.prose_budget(),
            "能教档 = 高档锚"
        );
        assert_eq!(
            tier_prose_budget_cap(&tiers(&[("历史波动率", "知道"), ("希腊字母", "能教")])),
            ComplexityTier::High.prose_budget(),
            "混档取最高（深度上限跟着最深概念走）"
        );
        assert_eq!(
            tier_prose_budget_cap(&[]),
            ComplexityTier::Mid.prose_budget(),
            "无档位（传统线/零 teaches）= 中档锚"
        );
        assert_eq!(
            tier_prose_budget_cap(&tiers(&[("旧档节点", "?")])),
            ComplexityTier::Mid.prose_budget(),
            "无法识别的档位标签落中档（不猜测）"
        );
    }

    /// 知道档概念节：带表格（兑现 visual 承诺）+ prose 超过低档锚 2 倍。
    fn tier_over_budget_body() -> String {
        format!(
            "## t-s1\n\n| 概念 | 直观 |\n| --- | --- |\n| 波动率 | 离散度 |\n\n{}",
            "认识性讲解的正文段落，不引入逐步实算的推导，只建立直观。".repeat(14)
        )
    }

    /// 知道档概念节：prose 低于锚 2 倍但高于下限（150）——不触发 warning。
    fn tier_within_budget_body() -> String {
        format!(
            "## t-s1\n\n| 概念 | 直观 |\n| --- | --- |\n| 波动率 | 离散度 |\n\n{}",
            "认识性讲解的正文段落，不引入逐步实算的推导，只建立直观。".repeat(6)
        )
    }

    /// u07 节长上限 warning（on 臂）：单节 prose 超过预算锚 2 倍 →
    /// `section_over_budget`（warning 不阻断——发布照常成功，正优化协议
    /// 第 3 条：新检查只走 warning 留痕）；锚按 teaches 档位映射（知道 =
    /// 低档 150 → 上限 300）；预算内不报；off 臂零该 finding（基线逐字节）。
    #[tokio::test]
    #[serial_test::serial]
    async fn audit_warns_section_over_budget_only_on_tier_priority_arm() {
        let database = nomifun_db::init_database_memory().await.unwrap();
        let service = LearningService::new(database.pool().clone());

        // 知道档节点（低档锚 150 → 上限 300）。
        let mut ctx = context();
        ctx.graph = Some(GraphLessonContext {
            goal: "g".into(),
            degree_statement: "d".into(),
            prerequisite_path: String::new(),
            upcoming_nodes: String::new(),
            concept_faces: None,
            est_minutes: Some(20),
            known_names: None,
            teaches_tiers: vec![("历史波动率".to_owned(), "知道".to_owned())],
            precedents: Vec::new(),
            intent: None,
            scope: None,
            learner_basis: String::new(),
            node_difficulty: None,
        });

        // on 臂 + 超锚：warning 在案（severity warning、kind 点名、message
        // 带节 key 与锚口径），且不阻断（无 danger 新增）。
        let _env = tier_priority_env_guard("on");
        let view = service.create_lesson_draft(ctx.clone()).unwrap();
        service
            .patch_lesson_draft(
                &view.draft_id,
                vec![
                    LessonOp::SetSectionManifest {
                        sections: vec![
                            manifest_pack("s1", SectionKind::Concept, "表格"),
                            manifest_pack("s2", SectionKind::Practice, "无"),
                        ],
                        capacity_note: None,
                    },
                    LessonOp::SetSectionBody {
                        section_key: "s1".into(),
                        body: tier_over_budget_body(),
                    },
                ],
            )
            .unwrap();
        let findings = service.inspect_lesson_draft(&view.draft_id).unwrap().findings;
        let hits: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == "section_over_budget")
            .collect();
        assert_eq!(hits.len(), 1, "超锚 warning 在案：{findings:?}");
        assert_eq!(hits[0].severity, SEV_WARNING);
        assert!(hits[0].message.contains("s1"), "{hits:?}");
        let anchor = ComplexityTier::Low.prose_budget();
        assert!(
            hits[0].message.contains(&(anchor * 2).to_string()),
            "message 带上限口径（锚 {anchor} × 2）：{hits:?}"
        );
        // 超锚只产 warning：无任何 danger 级新键（不阻断面——既有 danger
        // 全来自未完成的草稿本身，与本检查无关）。
        assert!(
            !findings
                .iter()
                .any(|finding| finding.severity == SEV_DANGER
                    && finding.kind.contains("budget")),
            "超锚不得产生 danger（正优化协议第 3 条）：{findings:?}"
        );

        // on 臂 + 预算内：零该 finding（下限门照旧独立工作）。
        let within = service.create_lesson_draft(ctx.clone()).unwrap();
        service
            .patch_lesson_draft(
                &within.draft_id,
                vec![
                    LessonOp::SetSectionManifest {
                        sections: vec![
                            manifest_pack("s1", SectionKind::Concept, "表格"),
                            manifest_pack("s2", SectionKind::Practice, "无"),
                        ],
                        capacity_note: None,
                    },
                    LessonOp::SetSectionBody {
                        section_key: "s1".into(),
                        body: tier_within_budget_body(),
                    },
                ],
            )
            .unwrap();
        let findings = service.inspect_lesson_draft(&within.draft_id).unwrap().findings;
        assert!(
            !findings.iter().any(|finding| finding.kind == "section_over_budget"),
            "预算内零 warning：{findings:?}"
        );

        // off 臂（基线）：同一超锚正文零该 finding（逐字节回基线行为）。
        drop(_env);
        let _env = tier_priority_env_guard("off");
        let off = service.create_lesson_draft(ctx).unwrap();
        service
            .patch_lesson_draft(
                &off.draft_id,
                vec![
                    LessonOp::SetSectionManifest {
                        sections: vec![
                            manifest_pack("s1", SectionKind::Concept, "表格"),
                            manifest_pack("s2", SectionKind::Practice, "无"),
                        ],
                        capacity_note: None,
                    },
                    LessonOp::SetSectionBody {
                        section_key: "s1".into(),
                        body: tier_over_budget_body(),
                    },
                ],
            )
            .unwrap();
        let findings = service.inspect_lesson_draft(&off.draft_id).unwrap().findings;
        assert!(
            !findings.iter().any(|finding| finding.kind == "section_over_budget"),
            "off 臂零该 finding（基线行为）：{findings:?}"
        );
    }

    /// ac3 Step 2 (Fix 2): `LessonOp` dual deserialization — accepts both the new
    /// single-level flat shape (`{"op":"add_activity","kind":...}`) and the legacy
    /// nested shape (`{"op":"add_activity","activity":{...}}`), for both
    /// `add_activity` and `update_activity`, across activity kinds including
    /// `fill_in_blank`, `classify` (`objects` alias), `numeric` (`tol`), and
    /// `reflection`, while tolerating a stray `position` key on `add_activity`
    /// and still rejecting missing required fields.
    #[test]
    fn lesson_op_deserializes_both_flat_and_legacy_nested_activity_shapes() {
        let flat_ops: Vec<LessonOp> = serde_json::from_value(serde_json::json!([
            {
                "op": "add_activity",
                "kind": "single_choice",
                "prompt": "边界层内主导输运机制是什么？",
                "options": ["黏性剪切", "纯惯性", "辐射"],
                "answer": "黏性剪切",
                "explanation": "近壁处速度梯度大，黏性不可忽略。",
                "evidence": "黏性效应集中在贴壁薄层内。",
                "position": 4
            },
            {
                "op": "add_activity",
                "kind": "fill_in_blank",
                "prompt": "壁面处流体速度为零称为___条件。",
                "answer": ["无滑移", "no-slip"],
                "distractors": ["绝热", "等温"],
                "explanation": "黏性流体在固体壁面满足无滑移条件。",
                "evidence": "流体紧贴壁面时相对速度为零（无滑移条件）。"
            },
            {
                "op": "add_activity",
                "kind": "classify",
                "prompt": "将以下流动区域归类。",
                "objects": ["贴壁薄层", "远场来流"],
                "categories": ["黏性主导", "无黏近似"],
                "answer": ["黏性主导", "无黏近似"],
                "explanation": "边界层内黏性主导，外流区可作无黏近似。",
                "evidence": "边界层内黏性主导，外流区可作无黏近似。"
            },
            {
                "op": "add_activity",
                "kind": "numeric",
                "prompt": "若特征厚度为 2 mm，其一半是多少 mm？",
                "answer": 1.0,
                "tol": 0.05,
                "explanation": "2 / 2 = 1.0。",
                "evidence": "特征厚度按半值估算。"
            },
            {
                "op": "add_activity",
                "kind": "reflection",
                "prompt": "为什么边界层很薄却决定壁面摩阻？",
                "answer": null,
                "explanation": "速度在极薄厚度内从零升至来流速度，梯度极大。"
            },
            {
                "op": "update_activity",
                "position": 0,
                "kind": "single_choice",
                "prompt": "更新后的题干",
                "options": ["A", "B", "C"],
                "answer": "A",
                "explanation": "解析",
                "evidence": "逐字引用"
            }
        ]))
        .expect("flat activity ops must deserialize cleanly");

        assert_eq!(flat_ops.len(), 6);
        match &flat_ops[0] {
            LessonOp::AddActivity { activity } => {
                assert_eq!(activity.kind, ActivityKind::SingleChoice);
                assert_eq!(activity.options.len(), 3);
                assert_eq!(activity.evidence.as_deref(), Some("黏性效应集中在贴壁薄层内。"));
            }
            other => panic!("expected AddActivity, got {other:?}"),
        }
        match &flat_ops[1] {
            LessonOp::AddActivity { activity } => {
                assert_eq!(activity.kind, ActivityKind::FillInBlank);
                assert_eq!(activity.distractors, vec!["绝热", "等温"]);
            }
            other => panic!("expected AddActivity, got {other:?}"),
        }
        match &flat_ops[2] {
            LessonOp::AddActivity { activity } => {
                assert_eq!(activity.kind, ActivityKind::Classify);
                assert_eq!(activity.options, vec!["贴壁薄层", "远场来流"]);
                assert_eq!(activity.categories, vec!["黏性主导", "无黏近似"]);
            }
            other => panic!("expected AddActivity, got {other:?}"),
        }
        match &flat_ops[3] {
            LessonOp::AddActivity { activity } => {
                assert_eq!(activity.kind, ActivityKind::Numeric);
                assert_eq!(activity.tol, Some(0.05));
            }
            other => panic!("expected AddActivity, got {other:?}"),
        }
        match &flat_ops[4] {
            LessonOp::AddActivity { activity } => {
                assert_eq!(activity.kind, ActivityKind::Reflection);
                assert!(activity.answer.is_null());
            }
            other => panic!("expected AddActivity, got {other:?}"),
        }
        match &flat_ops[5] {
            LessonOp::UpdateActivity { position, activity } => {
                assert_eq!(*position, 0);
                assert_eq!(activity.kind, ActivityKind::SingleChoice);
                assert_eq!(activity.prompt, "更新后的题干");
            }
            other => panic!("expected UpdateActivity, got {other:?}"),
        }

        // Legacy nested shape must remain 100% backward-compatible.
        let nested_ops: Vec<LessonOp> = serde_json::from_value(serde_json::json!([
            {
                "op": "add_activity",
                "activity": {
                    "kind": "true_false",
                    "prompt": "壁面处满足无滑移条件。",
                    "answer": true,
                    "explanation": "黏性流体附着于壁面。",
                    "evidence": "无滑移条件。"
                }
            },
            {
                "op": "update_activity",
                "position": 1,
                "activity": {
                    "kind": "numeric",
                    "prompt": "数值题",
                    "answer": 3.5,
                    "tol": 0.1,
                    "explanation": "直接读数",
                    "evidence": "数值为 3.5。"
                }
            }
        ]))
        .expect("legacy nested activity ops must still deserialize");
        assert_eq!(nested_ops.len(), 2);
        assert!(matches!(
            &nested_ops[0],
            LessonOp::AddActivity { activity } if activity.kind == ActivityKind::TrueFalse
        ));
        assert!(matches!(
            &nested_ops[1],
            LessonOp::UpdateActivity { position: 1, activity } if activity.kind == ActivityKind::Numeric && activity.tol == Some(0.1)
        ));

        // Strict required-field validation: missing `kind` or missing `position` still fails.
        assert!(
            serde_json::from_value::<LessonOp>(serde_json::json!({
                "op": "add_activity",
                "prompt": "缺 kind"
            }))
            .is_err(),
            "add_activity without kind must fail"
        );
        assert!(
            serde_json::from_value::<LessonOp>(serde_json::json!({
                "op": "update_activity",
                "kind": "true_false",
                "prompt": "缺 position"
            }))
            .is_err(),
            "update_activity without position must fail"
        );
    }
}
