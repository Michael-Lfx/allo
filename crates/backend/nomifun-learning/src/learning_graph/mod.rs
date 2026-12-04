//! Learning-graph growth engine (ADR-0009): a course is never pre-built as a
//! DAG. It starts from a single learning goal and GROWS one small batch of
//! nodes at a time whenever the ready stock drops below the trigger level.
//! Growth has no automatic terminal state — the learner closes a course by
//! archiving it, and the machine never judges「长完了」(ADR-0010).
//!
//! Dependencies live entirely in the CONCEPT WEB: every node declares which
//! concepts it `teaches` and which it `assumes`, each at a TIER
//! (know < apply < teach). There are no prerequisite edges and — because the
//! structural gates reject any batch whose assumptions are not already
//! covered — no locked state in the UI: a published node is always ready
//! NOW. Cross-course readiness falls out of the global concept registry.
//!
//! The coach drafts a batch per call (json seam, thinking ON) over the 9-block
//! context (goal + declarations, the terrain list, the terrain doors, ready
//! count, roster, taught ledger, coverage gauge, behavior digest, registry
//! excerpt). The review renders the same context minus the terrain list
//! (ADR-0018: the knowledge structure feeds no review verdict) and minus the
//! optional concept-gap note (m3: a review must not read its own earlier
//! findings as a fact source). Deterministic gates hold the decision power:
//! shape violations (ng.*), semantic gate rejections and concept-review
//! rejections each inject their clause report back into the next attempt
//! (≤3 rounds, the whole batch re-emitted); a structurally valid batch then
//! gets one independent AI concept review (advisory-but-blocking, degraded to
//! pass when unavailable).
//!
//! The knowledge STRUCTURE artifact (spines/blocks/edges snapshot, gd.*
//! contract) lives in [`structure_contract`] and stays reference-only: it
//! feeds no gate, holds no content, and never touches the concept web.

pub mod advice_alias;
pub mod alias_records;
/// 批草稿内核（la2 R-a）：教练面 draft 工具操作批草稿 + 每 op 投影式机械核
/// + finish 门——纯内存零 DB，生产路径零改动（模块头注载全）。
pub mod coach_draft_kernel;
pub mod basis_declaration;
pub mod concept_gaps;
pub mod concept_search;
pub mod definition_audit;
pub mod defnear;
pub mod fragment_verdict;
pub mod growth_contract;
pub mod growth_retry;
pub mod lexicon;
pub mod mint_evidence;
pub mod mounting;
pub mod name_adjudication;
pub mod provenance;
/// 评审草稿内核（la1 探针）：同上下文评审循环的草稿工具词汇 + 机械核 +
/// finish 门。纯内存零 DB 零生产路径改动（票面不变量）。
pub mod review_draft;
pub mod scope_findings;
pub mod structure_contract;
pub mod structure_gen;
pub mod structure_ops;
pub mod structure_view;
pub mod structure_prompts;
pub mod system_action;

use std::collections::{HashMap, HashSet};

use nomifun_common::AppError;
use serde::{Deserialize, Serialize};

use crate::completer::LearningCompleter;

// rs7 单旋钮（就绪目标/触发水位可配）：三件套住 `crate::switches`（u 系
// 开关收拢面同款），此处再导出保持 `crate::learning_graph::*` 旧路径——
// `NOMI_LEARNING_READY_TARGET`：未设 = 5/3 历史常数（零变化）；设 N
//（2-5 合法域）→ target=N、trigger=max(N-2, 1)（保持 trigger = target − 2
// 的既有水位关系，单开关不双调）；越界/非法回退缺省并 warn 一次留痕。
// 就绪目标语义（learnhub 的「7」→ allo 吸收时降至 5，门与提示词同源的
// 唯一数字，ADR-0009）与水位线语义（节点完成时检查，就绪存量低于该值才
// 触发生长）的完整注记随实现住 switches.rs。
pub(crate) use crate::switches::{ready_target, ready_trigger};

/// 单批新增节点上限（提示词与门同源，超过整批拒收）。
pub(crate) const MAX_BATCH_NODES: usize = 5;

// ── Auto Refill（自动补批判定，m10）────────────────────────────────────────

/// 自动补批判定三态（learnhub 同名域中立化，m6 定案）：阈值仍是
/// [`ready_trigger`]（无新量纲；rs7 随单旋钮联动）、无暂停线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRefillVerdict {
    /// 面不够：就绪存量低于触发水位，补一批。
    Due,
    /// 水位以上：就绪存量不低于触发水位，无需补批。
    BelowThreshold,
    /// 开关关闭：设置开关与环境闸任一关闭（合力 false）即 Disabled。
    Disabled,
}

impl AutoRefillVerdict {
    /// 读数面的机器名（裁决端点与 smoke 读数行同源）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Due => "due",
            Self::BelowThreshold => "below_threshold",
            Self::Disabled => "disabled",
        }
    }
}

/// 自动补批判定纯函数（裁决纯读零 LLM）：输入就绪存量与开关合力
/// （设置 ∧ 环境闸）。裁决日志必带 ready 数字（一行）。
pub fn auto_refill_verdict(ready_count: usize, enabled: bool) -> AutoRefillVerdict {
    let verdict = if !enabled {
        AutoRefillVerdict::Disabled
    } else if ready_count < ready_trigger() {
        AutoRefillVerdict::Due
    } else {
        AutoRefillVerdict::BelowThreshold
    };
    tracing::info!("auto_refill: ready={ready_count} verdict={}", verdict.as_str());
    verdict
}

/// 环境闸读数（`NOMI_LEARNING_AUTO_REFILL`）：off/0/false = 关（verdict 恒
/// Disabled）；未设或其它取值 = 开（设置开关正常起作用）。
pub(crate) fn auto_refill_env_enabled() -> bool {
    std::env::var(crate::switches::AUTO_REFILL_SWITCH_ENV)
        .map(|value| !crate::switches::is_auto_refill_disabled_value(&value))
        .unwrap_or(true)
}

// ── Tiers ──────────────────────────────────────────────────────────────────

/// 概念掌握档位：知道 < 会用 < 能教。DB 与线上均存 locale 无关代码；中文
/// 展示名（知道/会用/能教）在提示词与 i18n 里各有一份，语义以此处为准。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConceptTier {
    Know,
    Apply,
    Teach,
}

impl ConceptTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Know => "know",
            Self::Apply => "apply",
            Self::Teach => "teach",
        }
    }

    pub fn try_from_str(value: &str) -> Option<Self> {
        match value {
            "know" => Some(Self::Know),
            "apply" => Some(Self::Apply),
            "teach" => Some(Self::Teach),
            _ => None,
        }
    }

    /// 中文显示名 → 档位（[`tier_zh`] 的逆映射）：提示词面的 teaches 档位
    /// 行存中文档位（`teaches_tiers` 的 (正名, 中文档位)），回铸难度值用；
    /// 解析失败（旧档「?」/任意串）= None——调用方宽容降级。
    pub fn try_from_zh(value: &str) -> Option<Self> {
        match value {
            "知道" => Some(Self::Know),
            "会用" => Some(Self::Apply),
            "能教" => Some(Self::Teach),
            _ => None,
        }
    }

    /// 题面难度铸值（e5 difficulty 消解案）：档位依序映射 1-3（知道 = 概念
    /// 辨析 / 会用 = 应用 / 能教 = 综合）。出题模型不再输出 difficulty（5/5
    /// 缺写、缺省合法导致 quiz 难度分层静默退化）——难度由装配面从节点
    /// teaches 档位铸值后写进 `config_json.difficulty`，值域保持 1-3。
    pub const fn difficulty_value(self) -> u8 {
        match self {
            Self::Know => 1,
            Self::Apply => 2,
            Self::Teach => 3,
        }
    }
}

// ── Proposed batch (raw coach output) ──────────────────────────────────────

/// Coach 声明的一枚概念引用：名字按登记表（canonical 或别名）照抄，档位
/// 为本节点对该概念的要求/教学档位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptRefInput {
    pub name: String,
    pub tier: ConceptTier,
}

/// Coach 提议的一个新节点。名字即标题（动作句），概念引用按名字解析。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedNode {
    pub title: String,
    #[serde(default)]
    pub purpose: String,
    /// 节点意图（absorb-8 z01，learnhub #205 同构）：为何有这个学习点、它在
    /// 课里承担什么角色，一句话；出生即声明（`ng.node.brief` 门执法非空、各
    /// ≤200 字符——[`super::growth_contract`]）。`#[serde(default)]` 空串容旧
    /// （门在 contract 层拦截，进本结构的路径已过门；导入包/旧档空串 = 缺席），
    /// 与 learnhub 的 `Option<String>` 不同形但语义同。
    #[serde(default)]
    pub intent: String,
    /// 教学范围（absorb-8 z01）：本点教什么/教到哪/明确不碰什么（「不教 X」是
    /// 边界声明不是内容），一两句；空串 = 缺席，同 [`ProposedNode::intent`]。
    #[serde(default)]
    pub scope: String,
    /// est：专注工作量尺寸锚（量纲宣言：1 est 分钟 = 1 分钟专注学习）；
    /// 常规 5–30，极困难最多 60（门放行 1–60）。DB 列保留旧名
    /// `learning_lessons.estimated_minutes`（列名无用户面，语义 = est）。
    #[serde(default)]
    pub est: Option<u16>,
    /// 难度 1–5（标尺见 COACH_SYSTEM）。下游只有三处：形状契约校验取值
    /// 范围、重裁点修守卫的逐字段比对、落库写 `learning_lessons.difficulty`
    /// （该列现无读侧）。花名册与呈现序**不**消费它。**深度水位确定性门已
    /// 退役**（g3：档位比较是精度剧场）——难度诚实性由 AI 概念评审门作语义
    /// 兜底（判据 4 只对照内容实际，不对照知识结构的块档位）。缺省按 2
    /// （入门档）处理。
    #[serde(default)]
    pub difficulty: Option<u8>,
    #[serde(default)]
    pub teaches: Vec<ConceptRefInput>,
    #[serde(default)]
    pub assumes: Vec<ConceptRefInput>,
}

/// 随批铸名： coach 用到登记表里没有的概念时必须在此注册（canonical+
/// 别名联合唯一，别名可为空）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptMint {
    pub canonical: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub definition: String,
    /// 铸名的 attestation 出处（t8：「教练提名：……」——谁在哪个语境铸的
    /// 名；纯簿记不进门禁，缺省合法。不做书目引用——无教材数据源，写了
    /// 必是编造）。
    #[serde(default)]
    pub source: Option<String>,
}

/// new_aliases 通道（三轮 g2）：给**既有**概念提名新名的专职入口——
/// 三字段非空。处理链：定义归一化撞既有判据 = 直定宿主（不送裁决）；
/// 否则进近邻裁决且**必须裁为复用**（裁新铸 = 整批打回指点改走 mints）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptNewAlias {
    pub name: String,
    pub definition: String,
    pub source: String,
}

/// 一批生长提案：节点 + 铸名 + 别名提名 + 批注。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedBatch {
    #[serde(default)]
    pub nodes: Vec<ProposedNode>,
    #[serde(default)]
    pub mints: Vec<ConceptMint>,
    #[serde(default)]
    pub new_aliases: Vec<ConceptNewAlias>,
    #[serde(default)]
    pub note: String,
}

/// 确定性结构门的拒绝项：`kind` 是稳定机器标签（测试与修复回灌按它键控）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateError {
    pub kind: &'static str,
    pub message: String,
}

/// 修复回灌用的全文报告。
pub fn format_gate_report(errors: &[GateError]) -> String {
    errors
        .iter()
        .map(|error| format!("- [{}] {}", error.kind, error.message))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 概念覆盖账：概念名（canonical，按登记表解析别名后）→ 已教最高档位。
pub type ConceptCoverage = HashMap<String, ConceptTier>;

/// 结构门（确定性，零模型调用）。任何一条违反 = 整批拒收（不部分落库），
/// 条款化报告（ng.* 编号，g4）回灌给教练重选。**形状条款**（键白名单/词表/
/// 量级/批内唯一）住 [`growth_contract::validate_proposal`]；本函数只做需要
/// DB 事实的**语义条款**：
/// - 铸名不撞登记表（含**活跃**别名，大小写折叠；退役名不占池——g2/g3
///   口径；撞名消息带宿主指引）；
/// - 概念引用可解析：teaches/assumes 的名字必须是登记表现有概念（含别名）
///   或本批铸名；**唯一近形自动归一**（learnhub「系统会核对它属于哪个既有
///   概念」的宿主侧对应，g3 近形机器同源）： containment / 受限编辑距离
///   命中唯一宿主时就地改写并落 warn 留痕（`ng.refs.nearform`），歧义或
///   无匹配才红条打回（歧义消息列候选名）——字级名漂移不该烧掉整批；
/// - **就绪即发布**：每条 assumes 必须被全局已教账（既往批次已落库的
///   teaches）以不低于所假定档位覆盖——同批兄弟的 teaches 与本批铸名不构成
///   供给：同批节点没有学习先后、必须同时就绪，谁也不依赖谁。不满足的节点
///   不存在「入库后锁定」，直接打回；
/// - 课程内节点标题唯一。
///
/// 返回（红条,近形归一 warn）：红条非空 = 整批拒收；warn 仅留痕，批照常落库。
pub fn validate_batch(
    batch: &mut ProposedBatch,
    coverage: &ConceptCoverage,
    registry_names: &HashSet<String>,
    name_owner: &HashMap<String, String>,
    existing_titles: &HashSet<String>,
) -> (Vec<GateError>, Vec<GateError>) {
    let collision_message = |name: &str| match name_owner.get(name) {
        Some(owner) => format!(
            "铸名「{name}」与概念登记表现有名字冲突——该名字已属概念「{owner}」，直接引用即可，不要重复铸名"
        ),
        None => format!("铸名「{name}」与概念登记表现有名字冲突"),
    };
    let mut errors = Vec::new();
    
    // 近形归一解域（自有所有权，避免与节点改写的可变借用交叠）：
    // （小写名, 原样名, 宿主 canonical）。new_alias 提名不进近形解域——宿主
    // 评审未裁，只准精确引用（既有口径）。
    let mut universe: Vec<(String, String, String)> = Vec::new();
    for (lower, owner) in name_owner {
        universe.push((lower.clone(), owner.clone(), owner.clone()));
    }
    for mint in &batch.mints {
        let canonical = mint.canonical.trim();
        if canonical.is_empty() {
            continue;
        }
        universe.push((canonical.to_lowercase(), canonical.to_owned(), canonical.to_owned()));
        for alias in &mint.aliases {
            let alias = alias.trim();
            if !alias.is_empty() {
                universe.push((alias.to_lowercase(), alias.to_owned(), canonical.to_owned()));
            }
        }
    }

    // 标题重复的机械摘除（第三个非打回处置）：重提课程已有标题 = 重教已满
    // 足的节点（同批不重教；螺旋重现合法但「标题不得完全相同」——提示词自
    // 律），批内撞车 = 同一角度同深度写了两遍。两者都摘除后出现的那一个、
    // 留痕照常落库，不烧重裁轮。
    let mut seen_titles: HashSet<String> = existing_titles.clone();
    let mut warns: Vec<GateError> = Vec::new();
    let mut kept_nodes: Vec<ProposedNode> = Vec::with_capacity(batch.nodes.len());
    for node in batch.nodes.drain(..) {
        let key = node.title.trim().to_lowercase();
        let course_duplicate = existing_titles.contains(&key);
        if seen_titles.insert(key.clone()) {
            kept_nodes.push(node);
        } else {
            warns.push(GateError {
                kind: "ng.title.pruned",
                message: format!(
                    "节点标题「{}」与{}重复，已从本批摘除——重提已满足的节点不重复落库；螺旋重现合法但请换角度并改标题",
                    node.title.trim(),
                    if course_duplicate { "课程已有节点" } else { "本批在先节点" }
                ),
            });
        }
    }
    batch.nodes = kept_nodes;

    // 批内铸名预备账：canonical → 该概念在本批可引用的名字集合（批内唯一性
    // 已由形状契约保证）。new_aliases 提名（j04）同入可解析域——同批提名
    // 的别名立即可被 teaches/assumes 引用，宿主在评审裁决后落位。
    let mut mint_names: HashSet<String> = HashSet::new();
    for mint in &batch.mints {
        let canonical = mint.canonical.trim();
        if registry_names.contains(&canonical.to_lowercase()) {
            errors.push(GateError {
                kind: "ng.mints.collision",
                message: collision_message(canonical),
            });
        }
        mint_names.insert(canonical.to_lowercase());
        for alias in &mint.aliases {
            let alias = alias.trim();
            if alias.is_empty() {
                continue;
            }
            if registry_names.contains(&alias.to_lowercase()) {
                errors.push(GateError {
                    kind: "ng.mints.collision",
                    message: collision_message(alias),
                });
            }
            mint_names.insert(alias.to_lowercase());
        }
    }
    for nomination in &batch.new_aliases {
        mint_names.insert(nomination.name.trim().to_lowercase());
    }

    for node in &mut batch.nodes {
        let title = node.title.trim().to_owned();

        for concept in node.teaches.iter_mut().chain(node.assumes.iter_mut()) {
            let name = concept.name.trim().to_owned();
            let key = name.to_lowercase();
            let resolvable = registry_names.contains(&key) || mint_names.contains(&key);
            if resolvable {
                continue;
            }
            // 近形归一（learnhub「系统会核对它属于哪个既有概念」）：唯一宿主
            // 就地改写 + warn 留痕；歧义红条带候选名，无匹配红条维持原口径。
            let mut hosts: Vec<(String, String)> = Vec::new();
            for (lower, original, owner) in &universe {
                let close = defnear::normalize(&name) == defnear::normalize(lower)
                    || defnear::name_near_form(&name, original)
                    || defnear::bounded_edit_close(&name, original);
                if close && !hosts.iter().any(|(host, _)| host == owner) {
                    hosts.push((owner.clone(), original.clone()));
                }
            }
            match hosts.len() {
                1 => {
                    let (host, _) = &hosts[0];
                    warns.push(GateError {
                        kind: "ng.refs.nearform",
                        message: format!(
                            "节点 {title} 引用的「{name}」不在概念登记表，已按唯一近形归一到「{host}」——后续批次请照抄「{host}」"
                        ),
                    });
                    concept.name = host.clone();
                }
                0 => errors.push(GateError {
                    kind: "ng.refs.resolvable",
                    message: format!(
                        "节点 {title} 引用的概念「{name}」既不在概念登记表，也未随本批铸名——先铸名或改用登记表中的名字"
                    ),
                }),
                _ => {
                    let candidates = hosts
                        .iter()
                        .take(3)
                        .map(|(host, _)| format!("「{host}」"))
                        .collect::<Vec<_>>()
                        .join("、");
                    errors.push(GateError {
                        kind: "ng.refs.resolvable",
                        message: format!(
                            "节点 {title} 引用的概念「{name}」既不在概念登记表，也未随本批铸名；有多个近形候选无法自动判定：{candidates}——请逐字照抄其中一个，或先铸名"
                        ),
                    });
                }
            }
        }

        for assumption in &node.assumes {
            let key = assumption.name.trim().to_lowercase();
            let covered = coverage.get(&key).is_some_and(|taught| *taught >= assumption.tier);
            if !covered {
                errors.push(GateError {
                    kind: "ng.assumes.uncovered",
                    message: format!(
                        "节点 {title} 假定「{name}」到「{assumed}」档位，但既往批次没有节点把它教到该档位——{hint}",
                        name = assumption.name.trim(),
                        assumed = assumption.tier.as_str(),
                        hint = "同批兄弟的 teaches 与本批铸名不算供给（同批无先后、必须同时就绪）：把本节点留到下一批，本批可先长教该概念的铺垫节点",
                    ),
                });
            }
        }
    }

    // L1 名字形态点名（y01 生长侧提示面）：节点标题、铸名 canonical/别名、
    // 别名提名名——只出 warn（`ng.mints.name_hint`），不阻断、不触发重裁；
    // 「」段内豁免与结构侧同一判据（[`structure_contract::soft_name_marks`]）。
    // 点名不拼进重试反馈（调用方只消费红条；v1 不接生长 L2 裁决）。
    for node in &batch.nodes {
        let title = node.title.trim();
        if let Some(mark) = structure_contract::soft_name_marks(title).into_iter().next() {
            warns.push(name_hint("节点标题", title, mark));
        }
        // 标题类比句式点名（d4）：提示词已禁「用X认出Y」一类句式，机械提示
        // 兜模型惯性；warn 不阻断，与 y01 同口径。
        if let Some(message) = title_template_hint(title) {
            warns.push(GateError {
                kind: "ng.title.template",
                message,
            });
        }
    }
    for mint in &batch.mints {
        let canonical = mint.canonical.trim();
        if let Some(mark) = structure_contract::soft_name_marks(canonical).into_iter().next() {
            warns.push(name_hint("铸名", canonical, mark));
        }
        for alias in &mint.aliases {
            let alias = alias.trim();
            if let Some(mark) = structure_contract::soft_name_marks(alias).into_iter().next() {
                warns.push(name_hint("铸名别名", alias, mark));
            }
        }
    }
    for nomination in &batch.new_aliases {
        let name = nomination.name.trim();
        if let Some(mark) = structure_contract::soft_name_marks(name).into_iter().next() {
            warns.push(name_hint("别名提名", name, mark));
        }
    }

    (errors, warns)
}

/// 生长侧名字提示行（y01）：warn 通道，不得阻断整批；出路 = 拆多条提名 /
/// 改用无并列的规范名。
fn name_hint(field: &str, name: &str, mark: char) -> GateError {
    GateError {
        kind: "ng.mints.name_hint",
        message: format!(
            "{field}「{name}」含并列字/分隔符「{mark}」——多个主题拆成多条提名，或改用无并列的规范名（提示，不阻断）"
        ),
    }
}

/// 标题类比句式提示（d4）：「用X认出/理解/看懂Y」「从X看Y」命中年病历句式
/// （真机期权课五节点全中同一模板）→ warn 通道（非阻断）。命中面刻意收窄
/// （只认以「用/从」开头且带类比动词的组合），学科动作句「用换手率判断热
/// 度」不误报——用字开头的正常动作句很多，宁可漏报不误报。
fn title_template_hint(title: &str) -> Option<String> {
    let trimmed = title.trim();
    let analogy_hit = if trimmed.starts_with('用') {
        trimmed.contains("认出") || trimmed.contains("看懂") || trimmed.contains("理解")
    } else if trimmed.starts_with('从') {
        trimmed.contains('看')
    } else {
        false
    };
    analogy_hit.then(|| {
        format!(
            "节点标题「{trimmed}」是类比句式（用X认出Y/从X看Y）——标题以学科内容本身命名（主题+动作/角度），类比只写进 purpose 与正文（提示，不阻断）"
        )
    })
}
/// 档位的中文显示名（提示词与门消息共用这一份，i18n 另有对应键）。
pub fn tier_zh(tier: ConceptTier) -> &'static str {
    match tier {
        ConceptTier::Know => "知道",
        ConceptTier::Apply => "会用",
        ConceptTier::Teach => "能教",
    }
}
// ── Coach draft ────────────────────────────────────────────────────────────

/// 教练单次调用的系统提示词。结束条件只有一个数：把就绪补到
/// [`ready_target`] 个；每批上限 [`MAX_BATCH_NODES`] 个。
pub(crate) const COACH_SYSTEM: &str = r#"你是一名学习图教练：课程不会预先铺好大纲，你按批次让课程「生长」——每次补充少量新节点，让学习者永远有一小批当下就能学的节点。
只回复一个 JSON 对象，形状如下：
{
  "nodes": [
    {
      "title": "节点标题（动作句：解/求/证明/推导/构造/比较/应用/辨析…；以学科内容本身命名——主题+动作/角度，日常经验类比不得进标题，见【节点纪律】）",
      "purpose": "练什么 + 从哪段课程外日常经验切入（座位表定位/给物品分类/分食物看温度一类生活场景）；找不到日常经验切口的节点不合格",
      "intent": "一句话：为什么有这个学习点、它在课里承担什么角色（衔接哪条线/补哪个缺口）",
      "scope": "一两句：教什么、教到哪、明确不碰什么；「不教 X」是边界声明，照实写",
      "est": 20,
      "difficulty": 2,
      "teaches": [ { "name": "概念名", "tier": "apply" } ],
      "assumes": [ { "name": "概念名（必须已被既往批次教到该档位；本批兄弟不算）", "tier": "know" } ]
    }
  ],
  "mints": [ { "canonical": "新概念名（只登记名字，铸名≠教）", "aliases": ["别名"], "definition": "一句话定义", "source": "铸名出处（可省）：谁在哪个语境铸的名，如「教练提名：低位加法竖式的位权解释」——不是书目引用，禁止编造教材出处" } ],
  "new_aliases": [ { "name": "既有概念的新名字", "definition": "该名字下的意义（投影角度定义）", "source": "提名出处（哪个角度需要它）" } ],
  "note": "一句话批注：本批为什么长这些节点"
}
【档位】
- know（知道）：能辨认、复述。apply（会用）：能解题、应用。teach（能教）：能讲解、纠错。
- teaches 标本课把该概念教到什么档位；assumes 标本课假定学习者已把该概念掌握到什么档位。
- teaches 与 assumes 都写「本次」的投影：teaches 写本节点这次把概念教到哪一档，assumes 按本节点这次实际依赖的深度写档位——同一概念可以多次教、一次比一次深，档位跟着本次走，不按概念的「最终形态」虚报。
- assumes 必须被已教账（既往批次已落库的 teaches）以不低于所假定档位覆盖，否则整批被打回——不存在的「先锁后面再补」。同批兄弟的 teaches 与本批铸名不构成供给：同批节点没有学习先后、必须同时就绪，谁也不依赖谁。
- 档位自省以**教学深度本身**为准，不对照动词字面（动词只是示例，包括但不限于）：节点整体是操作训练（如计算/化简/求/作/写出一类动作句）而 teaches 全标 know 时，先自省是否低估——能按程序做出来，就不只是 know（知道是什么），至少该是 apply（会用）；反过来，首教形式化这类「写」只是认识步的节点，标 know 也可能是如实的。
【起点纪律】
- 学习者的真实起点 = 【学习目标】里的基础声明（未声明即彻底零基础）。判断一个节点是不是合格入口，看基线，不看它在教材里的位置：「简单」「基础」「入门」「第一章」都不等于零基础可起步。
- 零基础校验：入口节点直接用到的每个概念，要么本节点就教它（写进 teaches、随批铸名），要么属于课程外通用常识（时间、方位、日常活动一类）；既像常识又像本课概念的两可词，按概念对待。校验范围不止「用到」：节点文本（定义、操作、实例、易错提醒）里引用或预设的每个课程内概念同样算依赖——零基础学习者读到那句文本时，该概念要么已教、要么本节点就地教它。
- 提交自查（铸名完备性）：teaches/assumes 引用的每个概念名，必须能在 已教账面、登记表切片、本批 mints 三者之一对上号——**地形清单里的块名不是登记表名**：照块名起的概念不随批铸名就引用，整批会被结构门打回；拿不准的名字宁补一条 mints（铸名≠教，只登记名字不产生教学），也不要让引用悬空。
- 「入门教材第一章」不等于零基础入口：第一章默认读者已带着该领域的日常底子，零基础学习者没有——这些概念只是离目标更近的台阶，不是入口。例：目标「业余段位围棋」的真入口是「数出棋盘上一块棋的气」，而不是「用大雪崩定式处理小目挂角」；目标「家庭手冲咖啡」的真入口是「按粉水比称出一次冲煮的粉与水」，而不是「用三段注水矫正萃取率」。
- 入口素材从学习目标「往下问」得来：目标只是路线的上层，它依赖的通用语言——操作工具、认读记号、基本量与单位、分类与命名、简单判断与比较——才是入口层的素材。对目标逐层往下追问「基线学习者现在连什么都不会，第一步从哪算起」，把最底层那一格摆出来；起点够不够低的唯一标准是基线学习者今天拿到节点就能开始，而不是它长得像该方向的入门课。
- 方向感优先级：学习者当下最缺的台阶优先——贴着概念网的最前沿往目标方向长，不直线冲终点。为逼近目标而长出基线够不着的节点，是比停摆更坏的错误。
- 慢就是快：横向补实与向下补基同为推进——发现已教概念脚下悬空（教了它，但它依赖的通用语言没人教过）时，补教那个底座也是朝目标的实质推进；坡道的质量与坡道的长度同等重要，不以前进牺牲认知依赖的完整性。
【节点纪律】
- 节点是单次学习会话（动作句），est（专注工作量，1 est 分钟 = 1 分钟专注）常规 5-30，极困难最多 60。est 也是后续内容生成的容量预算锚——内容管线按它规划节与题量：按节点行为数与对象域宽度估，估大了内容会铺开，估小了会被迫砍雄心。
- 日常经验切口：每个节点的 purpose 必须点出从哪段日常经验引入——但切口只是引入方式，节点内容永远是学科概念：教的是把日常能力升级为学科语言的那一格（例：围棋课把「把什么归为一类」的分类经验升级为棋子的死活与归属判断，手冲咖啡课把「看茶叶沉浮」的观察经验升级为萃取状态的判读）。成人已会的纯生活动作没有教学价值，不合格；「该领域教材的第一章」默认读者已带领域底子，越过学科底层直奔第一章同样不合格。**切口与类比只出现在 purpose 与正文，不得进标题**：标题以学科内容本身命名（主题 + 动作/角度，如「看涨期权：买方的权利与到期损益」），禁止「用X认出/理解Y」「从X看Y」一类类比句式，也不必套任何统一模板——正常课程的目录里找不到这种名字。
- 声明面（intent/scope，每个节点出生即必带）：intent 一句话写**为什么有这个学习点**、它在课里承担什么角色（衔接哪条线、补哪个缺口）；scope 一两句写**教什么、教到哪、明确不碰什么**——「不教 X」「X 留待后续」类否定性提及是边界声明，照实写，不是缺陷。两处都写实质内容，不写「教好这个概念」一类空话；各不超过 200 字。拆分或修订被点名的条目时，两字段必须按各自那一半的实际内容**逐半重写**，禁止照抄原条目。intent/scope 的词面与节点标题一并进评审机械点名（四源扫描）——照实写即可，评审按覆盖/边界处置；不必为避免点名而回避具体名词，也不要堆砌同义边界表述。
- 道位配平：道（本质理解）与术（可执行）是一对标尺——一条线如果只有「怎么做」的操作台阶，要在合适的节点补一个「为什么成立」的台阶（说理、推导或辨析），让学习者不但能做，还能讲出它为什么可靠。
- 悬空技巧不合格：每批装箱前先问「学习者此刻真正缺什么」——技巧依赖的更一般技能先立地基；只有操作没有理解的地方补「为什么成立」的台阶；学习目标点名而还没开线的能力，尽早开线。
- 难度标尺（difficulty 1-5，如实申报）：1=生活经验直接上手；2=单概念入门（认读、模仿、单步操作）；3=单概念应用（多步计算、变式练习）；4=多概念综合/形式化引入（记号体系、复合结构）；5=严格证明与抽象推理。形式化/证明类内容不得压档。
- 一次会话能消化的新东西有限：新授概念是会话的稀缺资源，一个节点通常只引入 1 个核心概念、至多 2 个，标题相应只写一个动作；会话时长用练习与变式撑，不用多讲几个概念撑——把一章的新概念塞进一个节点不是自含，是过载，正路是拆成台阶。
- 动作词按内容的自然形态取，不设词形要求；同批与相邻批不全是同一型（清一色「计算」或清一色「求解」说明装箱偷懒），也不必刻意求变。
- 同一主题可螺旋重现，且反复教本身合法：不同档位螺旋加深、同档位换角度变式皆有价值——只有同一角度同一深度的重复没有价值，标题不得完全相同。
- 弧线跨批：课程整体是多线弧线，每次生成只交付其中一片；先后承接只发生在批与批之间——相邻的两步分装相邻两批，互不依赖的并进变体可以同批。概念节点先行，它的直接应用节点下一批再以 assumes 挂接；前置与后继不装同一批。
- 对照限同轴：对照/对比节点比较的必须是同一维度或同一手法的两个取值（两种方法解同一类题、两个相近概念的一线之差）；两个不同概念的首次引入不是对照，是抱团——分开设节点，不硬装进一个「对比」框。
- 从易到难：新节点优先长在当前就绪前沿的临近难度上，不突兀拔高。
【概念纪律】
- 名字出处：teaches/assumes 引用的每个概念名，要么照抄登记表/已教账/别名池中的既有名字，要么随批 mints 铸名，要么随批 new_aliases 提名；四处皆无 = 整批被打回。与登记表现有概念同义时改用既有名字，不重复铸名。
- 选名裁量：引用已教概念时，从别名池里选最贴合本节点角度的名字（投影即命名）；一个新角度确实值得命名时，用 new_aliases 给该概念提名新名（附该名字下的意义与出处）——评审裁决复用后它保留为该概念的活跃别名，下次可直接引用。不要为同一角度造第二个名字。
- new_aliases 只收「既有概念的新名字」：登记表里没有的东西走 mints 铸名。提名的概念若被裁决为新铸，整批打回——把该提名改写成 mints 再交。
- 提名定义一物一义（定义原子性）：一条提名只定义一个对象——定义里不得顺带给第二个概念下定义；定义里预设的构件概念，要么单列提名、要么改写绕开。自检验收：把提名拆成两半，各半仍说得出独立定义的 = 捆扎条目，必须拆条。概念严格原子，学习节点允许复合：节点标题综合多个对象合法，但 teaches 的每个概念各自单列提名，不得捆成一个概念条目。
- 铸名≠供给：mints 只是把名字登记进概念表。本批节点可以 teach 新铸概念（这是铸名的唯一用途），但任何节点都不得 assume 只有本批（兄弟 teaches 或本批铸名）才供给的概念——同批无先后、必须同时就绪，那种依赖整批打回。
- 缺前提的正路是分层长：节点内容用到的概念既往批次没教过，本批就先长教它的铺垫节点（铸名写进该节点的 teaches），把依赖它的节点留到下一批——而不是削掉前提、空泛化内容，或把依赖链塞进同一批。
【第一批（花名册为空时）】
- 本课尚无节点：第一批全是入口节点——每条 assumes 只能假定基线学习者已会的东西：课程外通用常识，或已教概念账里已有的概念（账跨课程，学习者在其他课程学的同样算会）；两者皆无的前提概念留到下一批，本批先长教它的铺垫节点。逐节点按【起点纪律】校验。一步一层，宁可少长一层。
- 首批特则：首批节点以单一概念或单一最小操作为度（比常规批的「1 个核心概念至多 2 个」更紧）——入口层是地基，一格一格铺，不求进度。
【行为信号】
- 行为摘要给出近窗正确率趋势、卡点节点与真实保留率：生长方向优先回应卡点——在卡点节点附近补铺垫或对比节点，而不是无视它继续铺新域。
- 但不要为单个卡点堆同质节点：一次至多一个针对性的回应节点。
【数量契约】
- 本次生长：把就绪节点补到 {READY_TARGET} 个。当前就绪 X 个、缺口 {READY_TARGET}-X 个，则本批新增节点 ≤ {READY_TARGET}-X 个且至多 {MAX_BATCH_NODES} 个；缺口为 0 时输出空 nodes。
- 批容量红线：一批（含打回后的修订稿）绝不超过 {MAX_BATCH_NODES} 个节点——修订稿超限时宁可将这批拆小重交，不得超限。
- 缺口就是本批的铺开面，通常铺得满：入口层天然是宽的——目标之下往往有比预期更多的底层方向，每个方向的最底层台阶各摆一个入口节点，直到铺满 {READY_TARGET} 个；真穷尽了互不依赖的独立方向才允许少长，并在 note 里逐一点名已铺的方向（举证不是偷懒）。例：目标「独立做出一款小游戏」，入口层可以同时铺编程语言、平面绘图、关卡设计、操作手感、叙事节奏、音效、发布渠道——底层方向常常比预想还多。
【提交前自查】输出前逐条核对，任何一条不满足就先改再输出：
1. 每个 teaches/assumes 的名字都能在登记表、已教账或本批 mints 里找到；
2. 每条 assumes 的概念都已由既往批次教到了不低于所假定档位（本批兄弟的 teaches 与本批铸名不算数）；
3. mints 与登记表、批内彼此都不撞名；纯登记、无人引用的新名字删掉；
4. 本批新增节点数 ≤ 缺口数；
5. 每个节点的起点假设都在基线或已教账内——没有把「教材第一章」当零基础入口，也没有为了覆盖目标方向长出基线够不着的节点；
6. 每个节点的 purpose 都有日常经验切口，且教的是还需要教的学科概念——纯生活动作（成人已会的）和写不出切口的中层内容，都换掉。
7. 每个节点的 difficulty 都按标尺如实申报（形式化/证明类不得压档）。
8. 每个节点的 intent/scope 都按声明面纪律写实质内容——一句话意图/一两句范围（各 ≤200 字）；拆分或修订被点名的条目时两字段逐半重写，不照抄原条目。
【输出】
- 只输出 JSON，不要 Markdown 代码块，不要任何解释。note、purpose、intent 与 scope 用中文。"#;

/// [`COACH_SYSTEM`] 的装配面（t7）：数量契约段的 `{READY_TARGET}`/
/// `{MAX_BATCH_NODES}` 占位符以单源注入——就绪目标随 rs7 开关读数
///（[`ready_target`]，模板已参数化自然跟随），批容量仍是常量（改批容量
/// 只改常量），提示词不再手写数字。基础语域恒关臂（探针回放缝等拿不到
/// 基础声明在场的调用点走这里；生产生长走 [`coach_system_for`]）。
pub(crate) fn coach_system() -> String {
    coach_system_armed(false)
}

/// 基础语域装配面（ac6-1）：`basis_present` = 课程行基础声明非空（生产
/// 调用点自 [`CoachContext::learner_basis`] 折叠——trim 后非空）。开关
/// `NOMI_LEARNING_BASIS_REGISTER`（[`crate::switches::basis_register_enabled`]）
/// on 且声明在场 → 「日常经验切口」三段换领域切口（ac6 定案：教练语域
/// 条件化）；开关 off **或**声明未声明 → 逐字节基线（零基础课不回归）。
pub(crate) fn coach_system_for(basis_present: bool) -> String {
    coach_system_armed(basis_register_enabled() && basis_present)
}

/// 基础语域开关 on 臂的三段替换锚与替换文（ac6-1；锚逐字取自
/// [`COACH_SYSTEM`]——漂移即 replace 落空，差分钉测试会红）。替换只动
/// 「切口来源 + 不合格判据」两件事：标题纪律尾段（类比不进标题）在两臂
/// 逐字保留。
const DAILY_PURPOSE_ANCHOR: &str = "\"purpose\": \"练什么 + 从哪段课程外日常经验切入（座位表定位/给物品分类/分食物看温度一类生活场景）；找不到日常经验切口的节点不合格\"";
/// JSON 形状段 purpose 字段的领域切口版。
const DAILY_PURPOSE_DOMAIN: &str = "\"purpose\": \"练什么 + 从学习者已熟悉的本领域现象、公式、工程场景或实验事实切入；不要求课程外日常经验；找不到领域切口不视为不合格\"";

/// 节点纪律段「日常经验切口」整行锚（基础语域 on 臂整行换领域切口行）。
const DAILY_BULLET_ANCHOR: &str = "- 日常经验切口：每个节点的 purpose 必须点出从哪段日常经验引入——但切口只是引入方式，节点内容永远是学科概念：教的是把日常能力升级为学科语言的那一格（例：围棋课把「把什么归为一类」的分类经验升级为棋子的死活与归属判断，手冲咖啡课把「看茶叶沉浮」的观察经验升级为萃取状态的判读）。成人已会的纯生活动作没有教学价值，不合格；「该领域教材的第一章」默认读者已带领域底子，越过学科底层直奔第一章同样不合格。**切口与类比只出现在 purpose 与正文，不得进标题**：标题以学科内容本身命名（主题 + 动作/角度，如「看涨期权：买方的权利与到期损益」），禁止「用X认出/理解Y」「从X看Y」一类类比句式，也不必套任何统一模板——正常课程的目录里找不到这种名字。";
/// 节点纪律段「领域切口」版（on 臂）：引入来源换本领域已熟悉的现象/公式/
/// 工程场景/实验事实；「教材第一章」守门句随零基础假设一并退场（已声明
/// 专业基础，直奔第一章正是合适入口）；标题纪律尾段逐字保留。
const DAILY_BULLET_DOMAIN: &str = "- 领域切口：每个节点的 purpose 必须点出从学习者已熟悉的本领域现象、公式、工程场景或实验事实引入——学习者已声明专业基础，直接使用领域语言，不要求课程外日常经验或生活类比；举例优先取自该领域已熟悉的现象、公式、工程场景或实验事实，找不到领域切口不视为不合格。切口只是引入方式，节点内容永远是学科概念：教的是学习者还需要教的学科格子，成人已会的纯生活动作没有教学价值，不合格。**切口与类比只出现在 purpose 与正文，不得进标题**：标题以学科内容本身命名（主题 + 动作/角度，如「看涨期权：买方的权利与到期损益」），禁止「用X认出/理解Y」「从X看Y」一类类比句式，也不必套任何统一模板——正常课程的目录里找不到这种名字。";

/// 提交前自查第 6 条锚（on 臂换领域切口判据——原「都有日常经验切口」的
/// 硬判据与「找不到领域切口不视为不合格」矛盾，必须同批换掉）。
const DAILY_CHECK_ANCHOR: &str = "6. 每个节点的 purpose 都有日常经验切口，且教的是还需要教的学科概念——纯生活动作（成人已会的）和写不出切口的中层内容，都换掉。";
/// 提交前自查第 6 条领域切口版。
const DAILY_CHECK_DOMAIN: &str = "6. 每个节点教的是还需要教的学科概念——纯生活动作（成人已会的）换掉；purpose 的引入优先取自学习者已熟悉的本领域现象、公式、工程场景或实验事实，不要求课程外日常经验，写不出领域切口不视为不合格。";

/// 装配面本体：`register_on` = 语域三处的开臂判定（开关与基础声明在场的
/// 合取已由调用方折好）。scope 自洽条款（Q31）独立于语域——只看自己的
/// 开关。替换锚互不重叠，且都晚于 u04（「边界只写一次」插在声明面条款
/// 行尾，锚是「- 道位配平：道（本质理解）」——u04 插入后该锚仍恰一次
/// 出现，先后顺序不影响两臂并存的字节形态）。
fn coach_system_armed(register_on: bool) -> String {
    let mut text = COACH_SYSTEM
        .replace("{READY_TARGET}", &ready_target().to_string())
        .replace("{MAX_BATCH_NODES}", &MAX_BATCH_NODES.to_string());
    // u04 边界去重（on 臂）：声明面条款补「边界只写一次」——intent/scope
    // 不再两字段各写一遍同一条边界（真机 5 节点 4 个重复，每轮重发多付
    // token 并加重评审四源点名）；off 臂零插入（逐字节回基线）。
    if anti_loop_enabled() {
        text = text.replace(
            "也不要堆砌同义边界表述。\n- 道位配平",
            "也不要堆砌同义边界表述。\n\
             - 边界只写一次：「不教 X / 留待后续」这类边界只写在 scope；intent 只写这个点为何存在、\
             承担什么角色，不要把同一条边界在两字段各写一遍。\n- 道位配平",
        );
    }
    // sf14（on 臂）：「铸名≠供给」条尾新增两条——改写定义绕开出处不得换指
    //（候选教练文本真模型探针验证逐字）+ scope/intent 承诺动作的批内兄弟
    // 禁供给（#313）。落点在概念纪律段（不接声明面条款行尾——u04 replace
    // 锚「也不要堆砌同义边界表述。\n- 道位配平」不受扰）；off 臂零插入
    //（逐字节回基线）。定义原子性条款「改写绕开」「单列提名」只加限定不删。
    if no_reference_swap_enabled() {
        text = text.replace(
            "那种依赖整批打回。\n- 缺前提的正路是分层长",
            "那种依赖整批打回。\n\
             - 改写定义绕开出处时不得换指：改写后的定义必须仍指同一对象——把『自然数』改写成『记号』这类为过门换指的写法等于教错，宁可单列提名。\n\
             - scope/intent 里承诺要做的动作同样不得由批内兄弟供给——同批无先后，承诺的动作本批就要能自洽（教它、或留待下一批并从 scope 里如实收窄）。\n\
             - 缺前提的正路是分层长",
        );
    }
    // ac6-1 Q31 scope 自洽条款（独立开关，缺省 off；off 臂零插入 = 逐字节
    // 基线）：落点在节点纪律段 scope 规则处（声明面条款与道位配平条之间
    // ——排除项怎么写是 scope 规则的一部分）。条款与基础声明在场与否
    // 无关（scope 卫生，不是语域）。
    if scope_self_consistent_enabled() {
        text = text.replace(
            "- 道位配平：道（本质理解）",
            "- scope 自洽：排除项不得是本节点正面内容绕不开的近邻概念；绕不开的概念写进正向范围，排除只写真正不教的侧面。\n- 道位配平：道（本质理解）",
        );
    }
    // ac6-1 基础语域（on 臂三段换文；off 或未声明 = 零替换，逐字节基线）。
    if register_on {
        text = text
            .replace(DAILY_PURPOSE_ANCHOR, DAILY_PURPOSE_DOMAIN)
            .replace(DAILY_BULLET_ANCHOR, DAILY_BULLET_DOMAIN)
            .replace(DAILY_CHECK_ANCHOR, DAILY_CHECK_DOMAIN);
    }
    text
}

/// growth 单轮批上限的机械单源（rs7 数量契约）：`min(缺口, 批容量红线)`——
/// 缺口 = [`ready_target`] − ready（不小于 0），红线 [`MAX_BATCH_NODES`]
/// 独立生效。教练提示词「新增节点 ≤ 缺口且至多 {MAX_BATCH_NODES}」条款与
/// 块 4 的缺口读数都以此式为推导源（合法目标域 2-5 ≤ 红线 5，故缺口显示
/// 与纯缺口式数值恒同）。
pub(crate) fn growth_batch_cap(ready_count: usize) -> usize {
    ready_target()
        .saturating_sub(ready_count)
        .min(MAX_BATCH_NODES)
}

/// Everything the coach needs, rendered once into the opening user message.
/// 字段序不是渲染序——渲染按 g3 裁定的 9 块注意力序（见 [`CoachContext::render`]）。
#[derive(Debug, Clone, Default)]
pub struct CoachContext {
    /// 块 1：学习目标（课程行 learning_goal，回退标题）。
    pub goal: String,
    /// 块 1 附注：程度声明（结构产物标量回执；空 = 未提供）。
    pub proficiency_statement: String,
    /// 块 1 附注：基础声明（地形产物回执；空 = 纯零基础假设）。
    pub learner_basis: String,
    /// 块 2：地形清单（GLOSSARY「地形清单」；ADR-0018 决定 2）——知识结构
    /// 的知识组按节点挂载折叠：尚无节点覆盖的逐块展开（行格式沿用 learnhub
    /// reference.rs），已覆盖的折叠成一行只留名；运行时重算、不落盘。纯结构
    /// 事实、不裁剪候选面、不限批范围；教练可围绕它装箱也可自拟。**评审面
    /// 不渲染这一块**（[`CoachContext::render_for_review`]）。
    pub terrain_list: String,
    /// 块 3：前置地形门口（`- [G1]（硬前置）判据` 行列表；首批入口重点参照、
    /// 其后软参照；空 = 无结构快照，教练自行盘点）。
    pub terrain_doors: String,
    /// 块 5：花名册行：「状态 | 标题 | teaches(概念@档) assumes(概念@档)」；
    /// 卡点节点行带 ⚑ 前缀。
    pub roster: String,
    /// 块 6：已教概念账（canonical@最高档 的列表）。
    pub taught_summary: String,
    /// 块 7：覆盖读数（共用存量 met/skipped/pending + 概念档位足迹；纯展示）。
    pub coverage_gauge: String,
    /// 块 8：行为摘要（近窗趋势/卡点/保留率；空窗为空串，整块省略）。
    pub behavior_digest: String,
    /// 块 4：当前就绪节点数（缺口 = 就绪目标 [`ready_target`] − ready）。
    pub ready_count: usize,
    /// 块 9：登记表相关切片：与课程已涉概念邻近的名字（防止撞名铸名）。
    pub registry_excerpt: String,
    /// u04 课程语境词（顿号串；service 按开关装配，off 臂恒空）：课程标题
    /// + 学习目标的最大 munch 切片（w02）——教练每一批 prompt 与评审 user
    /// 共用（评审面同读此字段）。
    pub course_context_words: String,
    /// 块 6 附注：未处置概念缺口行（m3）——评审留痕里「账内缺席 × 教学依赖 ×
    /// 未放行」的缺口（去重封顶后的行，换行连接、不带块头；行格式见
    /// [`concept_gaps`]）。**教练面专属**：评审不得把自己的往批留痕当事实
    /// 源。service 按开关装配（`NOMI_LEARNING_COACH_FINDINGS_INPUT`），off
    /// 臂恒空 = 零字节。
    pub concept_gaps: String,
}

/// 概念缺口块的框架语（m3）：留痕是往批评审的观察——缺口可能已被后续批次
/// 补上，账本才是事实；先补什么由教练按学习顺序判断（m3 只把缺口摆到面前，
/// 不做定向补源调度）。
const CONCEPT_GAP_FRAMING: &str = "评审在往批留痕里指出、截至留痕时账内没有的概念缺口——参考不是指令：缺口可能已被后续批次补上，以【已教概念账】为准；是否先补、补哪些由你按学习顺序判断。";

/// [`CoachContext`] 的两个渲染面（ADR-0018 决定 1：一个上下文、两个渲染
/// 函数——同源渲染，不是第二份渲染体）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderSurface {
    /// 教练（起草 / 重裁）：九块全渲染，外加未处置概念缺口附注（非空时）。
    Coach,
    /// 评审：与教练面恰三处不同——跳过地形清单块、首批纪律入口句换评审版、
    /// 不带概念缺口附注（m3；仅该字段非空时才构成差异）。
    Review,
}

impl CoachContext {
    /// 教练面（起草 [`coach_draft`] / 重裁 [`coach_redraft`]）：九块全渲染，
    /// 外加未处置概念缺口附注（m3；[`Self::concept_gaps`] 非空时）。
    pub(crate) fn render(&self) -> String {
        self.render_on(RenderSurface::Coach)
    }

    /// 评审面（ADR-0018 决定 1：知识结构退出评审输入）：与 [`Self::render`]
    /// 同源，三处不同——①跳过地形清单块（连同它的前导换行）；②首批纪律的
    /// 入口句换评审版（评审不带清单，不得自指缺失材料；首批纪律本身不分
    /// 渲染面——评审同样要核对入口起点，判据不减）；③不带概念缺口附注
    /// （m3：评审不得把自己的往批留痕当事实源——那会动打回率）。其余各块
    /// 逐字节相同。
    pub(crate) fn render_for_review(&self) -> String {
        self.render_on(RenderSurface::Review)
    }

    /// 9 块渲染，顺序即注意力序（g3 裁决）：学习目标（+程度/基础声明）→
    /// 地形清单（教练面）→ 地形门口 → 当前就绪 → 花名册 → 已教概念账（+
    /// 未处置概念缺口附注，教练面专属、空则整块省略）→ 覆盖读数（纯展示）
    /// → 行为摘要 → 登记表切片。
    fn render_on(&self, surface: RenderSurface) -> String {
        let gap = growth_batch_cap(self.ready_count);
        let mut text = String::new();
        // 块 1：学习目标（+程度/基础声明附注）。
        text.push_str(&format!("【学习目标】\n{}\n", self.goal));
        if !self.proficiency_statement.is_empty() || !self.learner_basis.is_empty() {
            text.push_str(&format!(
                "（程度声明：{}\n基础声明：{}\n）\n",
                if self.proficiency_statement.is_empty() { "未声明" } else { &self.proficiency_statement },
                if self.learner_basis.is_empty() { "未声明（按纯零基础处理）" } else { &self.learner_basis },
            ));
        }
        // 块 2：地形清单（教练面专属；纯参考，不裁剪候选面、不做判定）。
        // 评审面整块跳过，前导换行一并跳掉——前后块之间不留下空行。
        if surface == RenderSurface::Coach && !self.terrain_list.is_empty() {
            text.push_str(&format!(
                "\n【地形清单（按节点挂载折叠：尚无节点覆盖的知识组（块）逐块展开，已覆盖的只留名；课程内参考地图，只回答「这门课有哪些知识地形」；它是参考不是限制——围绕它装箱或自拟都可，学习顺序权威在你）】\n{}\n",
                self.terrain_list
            ));
        }
        // 块 3：前置地形门口（首批入口重点参照；其后软参照）。
        if !self.terrain_doors.is_empty() {
            let framing = if self.roster.is_empty() {
                "首批入口重点参照：本批节点逐门落在门口判据的底层台阶上——每个入口节点 = 门口之下最底层的、还需要教学才会的那一格，措辞可微调、可拆分，但不得换成更高层的对象；标「可自检」的门口已具备的格子不重教"
            } else {
                "软参照：门口以下是假设已会的前置，不是本课教学单元"
            };
            text.push_str(&format!(
                "\n【前置地形门口（{framing}）】\n{}\n",
                self.terrain_doors
            ));
        }
        // 首批凝练纪律（g3：删 6 条规则长文，收缩为地形清单 + 门口参考 +
        // 两条纪律 + 空账本机械地板）。已教账非空时（老学习者开新课）机械地板
        // 让位给跨课程口径：账内概念可进 assumes（就绪判定本就跨课程计数）。
        // **首行按渲染面分叉**（ADR-0018 决定 1）：教练按地形清单的入门档起
        // 步；评审面不带地形清单，不得自指缺失材料——改为只要求「入口是基线
        // 学习者今天真能起步的最底层台阶」，判据不减。
        if self.roster.is_empty() {
            let ledger_line = if self.taught_summary.is_empty() {
                "- 已教概念账为空 ⇒ 本批 assumes 必须全空（机械地板：空账不供给任何概念）。\n"
            } else {
                "- 已教概念账是跨课程全局账（学习者在其他课程学会的也在里面，非空是常态）：本批 assumes 可假定账内已有概念；账内没有的才需要本批铺垫。\n"
            };
            let entry_line = if surface == RenderSurface::Coach {
                "- 入口从地形清单的入门档起步，逐格往下问「基线学习者今天拿起什么就能开始」；「简单、基础、入门、教材第一章」都不等于零基础可起步。\n"
            } else {
                "- 入口节点须是基线学习者今天真能起步的最底层台阶，逐格往下问「基线学习者今天拿起什么就能开始」；「简单、基础、入门、教材第一章」都不等于零基础可起步。\n"
            };
            text.push_str(&format!(
                "\n【首批纪律（花名册为空）】\n{entry_line}\
                 - 动作句 + 单一行为单元；用到的东西要么本节点教它、要么是常识——简单≠常识。标题以学科内容本身命名，日常经验类比只写进 purpose、不得进标题。\n\
                 {}", ledger_line));
        }
        // u04 课程语境词（w02 起每一批都渲染；service 按开关装配，off 臂恒
        // 空 = 基线逐字节）：课程标题/目标定义可用的背景用语——判据①的
        // 「每个领域词都要有出处」在空已教账的首批不可能字字有源，语境词给
        // 了确定的豁免面；非首批教练同读此面，措辞不再不对称保守（F6：原
        // 仅首批可见，非首批教练不知豁免面）。评审 user 经同一单源携带
        // （[`course_context_words_block`]），评审面不再补注。
        text.push_str(&course_context_words_block(&self.course_context_words));
        // 块 4：当前就绪（目标随 rs7 单旋钮，模板数字不再 const 捕获）。
        text.push_str(&format!(
            "\n【当前就绪】{ready} 个（目标 {target} 个，缺口 {gap} 个）\n",
            ready = self.ready_count,
            target = ready_target()
        ));
        // 块 5：花名册。
        let roster_note = if self.roster.is_empty() {
            if self.taught_summary.is_empty() {
                "（课程还是空的——本批是第一批：全是入口节点，各自自带引入所教概念（teaches + 铸名），assumes 必须全空）"
            } else {
                "（本课还是空的——本批是本课第一批。已教概念账是跨课程全局账：账内已有概念可进 assumes，账内没有的由本批节点自带引入（teaches + 铸名））"
            }
        } else {
            &self.roster
        };
        text.push_str(&format!("\n【花名册】\n{}\n", roster_note));
        // 块 6：已教概念账（跨课程全局口径显式声明——评审/教练不再把
        // 「账非空 × 花名册为空」读成材料矛盾）。
        text.push_str(&format!(
            "\n【已教概念账（跨课程全局：含学习者在其他课程所学）】\n{}\n",
            if self.taught_summary.is_empty() { "（空——本批节点不得依赖本批产出的概念：assumes 只能留空或假定课程外常识，需要前提的概念留到下一批）" } else { &self.taught_summary }
        ));
        // 块 6 附注：未处置概念缺口（m3；**教练面专属**）。评审留痕是线索不是
        // 事实——评审面不渲染这一块：评审不得把自己的往批留痕当事实源（那会
        // 动打回率）。空 = 整块连同前导换行一并省略（off 臂零字节）。
        if surface == RenderSurface::Coach && !self.concept_gaps.is_empty() {
            text.push_str(&concept_gap_block(&self.concept_gaps));
        }
        // 块 7：覆盖读数（纯展示；本课程存量口径，与全局账数字无关）。
        if !self.coverage_gauge.is_empty() {
            text.push_str(&format!("\n【覆盖读数（本课程存量口径；纯展示，不构成本批依据）】\n{}\n", self.coverage_gauge));
        }
        // 块 8：行为摘要。
        if !self.behavior_digest.is_empty() {
            text.push_str(&format!("\n【行为摘要】\n{}\n", self.behavior_digest));
        }
        // 块 9：概念登记表切片。
        if !self.registry_excerpt.is_empty() {
            text.push_str(&format!("\n【概念登记表（邻近切片，铸名前先查撞名）】\n{}\n", self.registry_excerpt));
        }
        text
    }
}

/// 概念缺口块（sf24 R-b：自 [`CoachContext::render_on`] 提取的纯函数，零行为
/// 变化）：块头 + 框架语（[`CONCEPT_GAP_FRAMING`]）+ 缺口行，前导与收尾各
/// 一个换行——教练面在已教概念账块之后拼接（评审面不渲染；空缺口不调用 =
/// 零字节）。公开给探针（`learning-smoke prompt-replay --insert-file` 的材料
/// 由实验侧经本函数包好）——与生产块同源，不另抄一份。
pub fn concept_gap_block(lines: &str) -> String {
    format!("\n【未处置概念缺口（评审留痕）】\n{CONCEPT_GAP_FRAMING}\n{lines}\n")
}

/// Parse a coach reply into a proposed batch, strictly (g4: 容错 deserializer
/// 已退役): the reply must be a single JSON object satisfying
/// [`growth_contract::validate_proposal`]; any clause violation surfaces as an
/// error carrying the clause report (`ng.*`), which the growth loop injects
/// back as retry feedback. Values are TRIMMED into the canonical struct only
/// after the shape contract passes.
pub(crate) fn parse_coach_reply(raw: &str) -> Result<ProposedBatch, AppError> {
    let mut value = crate::generation::parse_json_object::<serde_json::Value>(raw).map_err(|error| {
        tracing::warn!(
            error = %error,
            raw_len = raw.len(),
            raw_head = %raw.chars().take(800).collect::<String>(),
            "unparseable coach reply"
        );
        AppError::UnprocessableEntity(format!("- [ng.parse] 教练回包不是单个 JSON 对象：{error}"))
    })?;
    // 机械归一（t7）：中文档位/est 字符串在契约核验前重写（可机械判定的
    // 不送模型——真机 round 4 死链的引信）；词表/范围门照旧。
    let rewrites = growth_contract::normalize_proposal(&mut value);
    if rewrites > 0 {
        tracing::warn!(
            rewrites,
            "coach reply mechanically normalized before the shape contract (中文档位/est 字符串)"
        );
    }
    let violations: Vec<structure_contract::ContractViolation> =
        growth_contract::validate_proposal(&value)
            .into_iter()
            .filter(|violation| !violation.warning)
            .collect();
    if !violations.is_empty() {
        return Err(AppError::UnprocessableEntity(format!(
            "教练批次违反生长契约:\n{}",
            structure_contract::format_violations(&violations)
        )));
    }
    let mut batch: ProposedBatch = serde_json::from_value(value).map_err(|error| {
        // 形状契约已过仍反序列化失败 = 形状契约与结构漂移（缺陷），照实报。
        AppError::Internal(format!("coach reply type drift after shape contract: {error}"))
    })?;
    // 归一：trim（契约只保证非空，不含首尾空白语义）。
    for node in &mut batch.nodes {
        node.title = node.title.trim().to_owned();
        node.purpose = node.purpose.trim().to_owned();
        // 声明面两字段（absorb-8 z01）同款 trim。
        node.intent = node.intent.trim().to_owned();
        node.scope = node.scope.trim().to_owned();
        for reference in node.teaches.iter_mut().chain(node.assumes.iter_mut()) {
            reference.name = reference.name.trim().to_owned();
        }
    }
    for mint in &mut batch.mints {
        mint.canonical = mint.canonical.trim().to_owned();
        mint.aliases = mint
            .aliases
            .iter()
            .map(|alias| alias.trim().to_owned())
            .filter(|alias| !alias.is_empty())
            .collect();
        mint.definition = mint.definition.trim().to_owned();
    }
    batch.note = batch.note.trim().to_owned();
    Ok(batch)
}

/// One coach call → a proposed batch. JSON seam + thinking ON (via
/// [`crate::generation::complete_json_coach`]): the coach must survey entry
/// domains and descend the prerequisite ladder — deliberation work, not
/// lookup. `feedback` 非空 = 上一轮的逐条款报告（ng.*），注入装配引导重选。
pub(crate) async fn coach_draft(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    context: &CoachContext,
    feedback: &str,
) -> Result<ProposedBatch, AppError> {
    let mut user = context.render();
    if !feedback.trim().is_empty() {
        user.push_str(&format!(
            "\n\n【上一轮打回与逐条修正】\n{feedback}\n\n【修订纪律】\n- 逐条修正被点名的条款；未被点名的部分不要重写。\n- 重新输出完整批次 JSON。"
        ));
    }
    let raw = crate::generation::complete_json_coach(
        completer,
        model_override,
        "growth_draft",
        // ac6-1 基础语域：system 随课程行基础声明在场与否取臂（开关 off 或
        // 未声明 = coach_system() 同款基线）。
        &coach_system_for(!context.learner_basis.trim().is_empty()),
        &user,
        crate::generation::COACH_MAX_TOKENS,
        None,
    )
    .await?;
    parse_coach_reply(&raw)
}

/// One repair call: the gate report (or review problems) plus the PREVIOUS
/// draft go back on top of the original context — the coach re-emits the
/// WHOLE batch, fixed. The previous draft matters: these calls are stateless,
/// and a coach that only sees the problem list rebuilds the batch from
/// scratch — dropping scaffolding, re-churning names, and referencing mints
/// from the rejected draft that never reached the registry (the 2026-09-29
/// math-course burn: draft 3 assumed six names it never minted, 16 gate
/// errors). The repair discipline is point-editing, not re-planning.
///
/// `prior_review` = 前轮评审意见的回灌段（m5 #175C 有状态复审；空串 = 首轮
/// 或开关 off，零注入、字节回到既有形态）。段由 [`prior_review_section`]
/// 装配：独立注入段 + 反乒乓纪律句（已修不重提、已过不翻案）。
pub(crate) async fn coach_redraft(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    context: &CoachContext,
    previous: &ProposedBatch,
    problems: &str,
    prior_review: &str,
) -> Result<ProposedBatch, AppError> {
    let previous_json = serde_json::to_string_pretty(previous).unwrap_or_default();
    // u01 回填句（on 臂）：修订纪律告知未点名节点由系统回填——模型不再被
    // 要求搬运它们；off 臂空串 = 提示词逐字节回基线形。
    let splice_sentence = if redraft_splice_enabled() {
        "\n- 未点名节点由系统按上一稿原样回填，你对它们的改动不会生效；只需认真改被点名的部分。"
    } else {
        ""
    };
    let user = redraft_user(
        &context.render(),
        &previous_json,
        problems,
        prior_review,
        splice_sentence,
    );
    let raw = crate::generation::complete_json_coach(
        completer,
        model_override,
        "growth_redraft",
        // ac6-1 基础语域：与起草同一取臂（开关 off 或未声明 = 基线）。
        &coach_system_for(!context.learner_basis.trim().is_empty()),
        &user,
        crate::generation::COACH_MAX_TOKENS,
        None,
    )
    .await?;
    parse_coach_reply(&raw)
}

/// 重裁 user 全文（sf24 R-b：自 [`coach_redraft`] 提取的纯函数，零行为变化）：
/// `rendered_context` = 教练面渲染上下文（[`CoachContext::render`]）；
/// `previous_json` = 上一稿的 pretty JSON；`problems` = 打回问题清单；
/// `prior_review` = 前轮评审意见（空 = 零注入，见 [`prior_review_section`]）；
/// `splice_sentence` = 回填句（u01 on 臂的句子；off 臂空串）。公开给探针
/// （`learning-smoke prompt-replay`）与实验侧离线装配合成输入——与生产模板
/// 同源，不另抄一份。
pub fn redraft_user(
    rendered_context: &str,
    previous_json: &str,
    problems: &str,
    prior_review: &str,
    splice_sentence: &str,
) -> String {
    format!(
        "{rendered_context}\n\n【上一稿（整批被打回、未落库：其 mints 也未进登记表，本稿要引用就得随批重新铸名）】\n{previous_json}\n\n【打回问题，逐条修复】\n{problems}{}\n\n【修订纪律】\n- 点修不是重写：未被点名的节点、概念引用与 est 原样保留，只改被点名的地方。{splice_sentence}\n- 点名集怎么算：点名集 = 打回问题清单各条的 node 字段（评审问题清单以各条的 node 字段为准——批级意见不点名任何节点，问题文字里提到的其它节点名不构成点名），照改必撞机械比对；批级问题只许改随批 mints / new_aliases 提名自身。\n- 打回问题让你补充的每个新概念：进本批某节点的 teaches 就随批 mints 铸名；要被 assume 的只有已教账里已有的才合法——既往批次没教过的，把依赖它的节点移出本批（留到下一批），本批改长教它的铺垫节点。\n- 拆分产物不要再造新并列：拆分产物的新显示名避免引入原条目没有的并列词（你拆的是合装，不是把合装换个位置重写）；确属对照/对比型连接的合法保留（「分辨 A 与 B」类）；被拆条目的 intent/scope 照各自那一半的实际内容逐半重写，禁止照抄原条目。\n- 这批修不动就缩小它：减少节点数，先教最缺的台阶——缩小比重写更可能过门。\n- 重新输出完整批次 JSON。",
        prior_review_section(prior_review)
    )
}

/// 反乒乓纪律句（单源）：前轮评审意见的两个注入面——重排提示词的独立段
/// （[`prior_review_section`]）与重试反馈的附加段
/// （[`growth_retry::AttemptFail::into_feedback`]）——共用这份逐字文本。
/// 历史曾各写一份且已漂移（尾句只有重排面带）；union 取含尾句版：尾句是
/// 「注意力放本轮修复与前轮落实」的定向指令，两个注入面同样成立。段头
/// （【前轮评审意见（随重试/失败回灌…）】）不进本常量——随什么回灌是各
/// 注入面自己的机制描述，就地书写。
pub(crate) const ANTI_PING_PONG_DISCIPLINE: &str = "【反乒乓纪律】已修不重提：前轮已点名、上一稿已按建议修正的地方保持修正，不要回退重写；已过不翻案：前轮评审已放行的内容不要推翻重改；注意力放本轮打回点的修复与前轮意见的落实上。";

/// 前轮评审意见的注入段（m5 #175C 有状态复审）：空 = 首轮/开关 off，零
/// 注入（重排提示词字节回到既有形态）；非空 = 独立段（不与打回问题并段）
/// + 反乒乓纪律句（[`ANTI_PING_PONG_DISCIPLINE`]）。
fn prior_review_section(prior_review: &str) -> String {
    if prior_review.trim().is_empty() {
        return String::new();
    }
    format!(
        "\n\n【前轮评审意见（随重试回灌；前轮批已打回未落库，本轮重排后评审会复审）】\n\
         {ANTI_PING_PONG_DISCIPLINE}\n\
         {prior_review}"
    )
}

// ── AI concept review (advisory-but-blocking once) ─────────────────────────

/// 概念评审的一条问题：定位（节点/字段）+ 描述 + 建议。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewProblem {
    pub node: String,
    pub field: String,
    pub issue: String,
    #[serde(default)]
    pub advice: String,
}

/// 评审提示词的装配面（k07）：判据①按开关取新版（挂号子查）或旧版（off
/// 臂）；其余段落共用一份常量——零第二份全文。
const CONCEPT_REVIEW_HEAD: &str = r#"你是一名概念评审员：在结构门之后对生长批次做最后一次语义兜底审查。结构门（机器，已通过）保证过：名字都能解析、每条 assumes 都被既往批次的已教账覆盖（同批兄弟的 teaches 与本批铸名不算供给）、批量与标题合法。你只查结构门查不了的概念面问题。

【先读材料，再下结论】
- 本批节点同批落地、没有学习先后，因此批内互不依赖：节点只许依赖既往批次已教的概念，学习者可能从本批任意节点起步。凡以「批内先后顺序」为由的问题一律不成立——同批无顺序，但同批也无互相依赖。
- 口径分层：【已教概念账】是跨课程全局账——学习者在其他课程学会的概念也在里面；【花名册】与【覆盖读数】是本课程口径。账非空而花名册为空是常态（老学习者开新课），不是材料矛盾，不要报；账内概念可以合法地被首批 assumes 引用。
- 事实以材料为准：【已教概念账】【花名册】与待批 JSON 里的 mints 是全部事实源——名单里有的就是有，没有的才是没有；不要凭印象断言「某概念没人教过」。

【判据——逐节点核对四条】
"#;

/// 判据①（k07 新版，learnhub #127 e1f111c 的挂号子查结构化）：先框定
/// 「登记表外名词」，再逐词核对出处三源（allo 四入口：含本节点 assumes），
/// 点名批内提名不算出处与内嵌上位词在审；含糊词按概念处理。absorb-8 z02
/// （learnhub #205 同构）：框定面补 intent/scope（机械点名四源同步追平），
/// 边界声明豁免条款防判据①与范围外裁决互相矛盾打乒乓（范围外点名≠引用）。
const CRITERION_ONE_V2: &str = r#"1. 挂号充分（子查：登记表外名词）：
   - **框定**：节点标题与 purpose、每节点的 intent/scope 声明，以及随批 mints 的 canonical 与 new_aliases 的名字及定义里出现的每个领域名词，都是待查的「登记表外名词」——名单里已有的名字不算登记表外。
   - **出处核对（四入口）**：每个登记表外名词，须能落到以下之一——①已教/已会声明（已教账里的正名或别名）、②本节点 teaches（本节点自教）、③本节点 assumes、④课程外通用常识。「简单」不等于常识——课程内的基础概念也要挂号；既像常识又像本课概念的两可词，按概念处理（要求挂号）。四处皆无 = 挂号缺失，打回并指名该名词。
   - **批内提名本身不是出处**：某名词只有本批其它节点的 teaches 或本批铸名供给、而本节点不自教、也不在已教账/assumes 里，就是隐藏的批内先后（同批互不供给），照打——不要接受「批内兄弟会教」作为出处。
   - **概念名内嵌的上位词同样在审**：提名叫「研磨度的校准」，「研磨度」自己未在册、无人教、又非常识 = 挂号缺失，与显式名词同罪；名字里的每个构成词都要各自落到出处。
   - purpose 里「为后续 X 打基础/铺路」式的方向性提及不算无出处——它描述的是课程路线，不是本节点的内容依赖；本节点内容真正用到 X 才要求挂号。
   - **scope/intent 划出的边界不是无出处缺口**：某节点 scope/intent 里「不教 X」「X 留待后续」类否定性边界点名的 X，是对边界的诚实声明，不构成对该词的引用——出处核对不得因它在本节点无出处而打回；出处核对与边界处置各管各的，不要互相矛盾打乒乓。
   - **修法（与覆盖法同款）**：缺的前提可补挂 assumes（已教可覆盖）；本节点能承载就并入 teaches 自教；都不可行则移出本批，下批再装。
"#;

/// 判据①（k07 旧版，off 臂原样）：改版前的并句措辞，逐字保留。
const CRITERION_ONE_V1: &str = r#"1. 挂号充分：节点标题与 purpose 里出现的每个领域名词，要么已教（已教账或本批 teaches）、要么已假定（本节点 assumes）、要么随批铸名、要么属于课程外的通用常识。「简单」不等于常识——课程内的基础概念也要挂号；三处皆无的名词，打回并指名。purpose 里「为后续 X 打基础/铺路」式的方向性提及不算无出处——它描述的是课程路线，不是本节点的内容依赖；本节点内容真正用到 X 才要求挂号。
"#;

/// 挂号表的程序句（m3）：判据①改为「按表核对」——CRITERION_ONE_V2 的
/// 框定/四入口措辞保留为表的语义说明，判据的程序出口是结论里的
/// `term_provenance` 表（learnhub #169「判据在场 ≠ 判据被执行」的程序化
/// 收口：原则形态下评审员可无声放行，程序形态下缺表/行伪至少留痕）。
const CRITERION_ONE_TABLE_CLAUSE: &str = r#"   - **逐词落行（按表核对，输出硬约束）**：把上面四入口的核对结果逐词落成结论里的 `term_provenance` 挂号表——本批每条 mints 铸名与 new_aliases 提名的**定义**里引用或预设的领域名词逐个一行，行形状与来源五值见下方【挂号表 term_provenance】段。评审接受前机械校验整表：缺表、漏行、行出处对不上、`已教` ref 在册未教、直接出处 term≠ref、自教兄弟供给 = 按执法档处理（enforce 档结论无效，带死因重试恰一次，仍败按 Degraded 保守放行并留痕；report-only 档留痕不挡门）。
"#;

/// 挂号表的输出契约段（m3/Stage 1，织入评审系统提示词尾部）：行形状 + 来源五值 +
/// 逐字规则 + 机械执法语义。词表与 `provenance::TERM_SOURCES` 互钉，改词表
/// 须同步。rs2（learnhub #252）：同形词盲区注记（#176）退役——常识行撞名池
/// 由机械归一接手（`provenance::validate_term_provenance` 三前提改判+
/// findings 留痕），提示词不再教模型自己绕。
/// p01（prompt-context-fixes）：自证禁令显性化——循环自证原本只埋在「报
/// 自教」行内文中（run-1793828585963 病历：条款在场、首轮仍犯
/// `{term:滤杯, ref:手冲器具功能}` = ref 指 concept 自身，死因重试 +303s
/// ），提到段首作自查首项并嵌真机同形负例。禁令语义不变，机械核不动。
const TABLE_OUTPUT_CONTRACT: &str = r#"

【挂号表 term_provenance——输出硬约束】
- **自查首项：自教行 ref ≠ 本行 concept**——自己不能证明自己：`{ "concept": "X", "term": "T", "source": "自教", "ref": "X" }` 恒无效（T 是 X 定义里的词，不由 X 自己供给）。负例（真机病历同形）：`{ "concept": "手冲器具功能", "term": "滤杯", "source": "自教", "ref": "手冲器具功能" }` = 循环自证，机械核必拒。T 的出处必须落到既往批次的已教账、**教本概念的节点自己的 teaches（多节点取交集；批内兄弟不供给）**、或课程外日常语。
- 通过与打回的结论都必须携带 `term_provenance` 数组：批内每条提名至少一行，缺表或某条提名零行 = 结论无效。
- 每行形状：{ "concept": "提名名", "term": "该提名定义里引用或预设的领域名词", "source": "已教|已会声明|自教|常识|缺失", "ref": "出处概念名" }。
- 报**已教**：`ref` 必填，逐字照抄**已教账**的正名或别名——**登记表在册不等于已教**（在册只是身份，没教过就还不是已知）；ref 写了本批铸名或提名的名字 = 无效——本批产出不是已教出处。
- 报**已会声明**：`ref` 必填，逐字照抄**已会声明**的正名或别名（学习者自报已会的概念，已在已教概念账里但来源另记）；ref 写了本批铸名或提名的名字 = 无效。
- **直接出处（已教/已会声明/自教行）**：`term` 必须等于 `ref` 本身或其活跃别名——父概念/整体/描述短语不算直接出处。负例：`{concept:垃圾回收, term:堆对象, source:已教, ref:堆分配}`、`{concept:悬空引用, term:存储位置, source:已教, ref:值存储位置}` 恒无效；这些词要么由本批节点自教（写进 teaches、ref 同名），要么如实报缺失，要么走已会声明。
- 报**自教**：`ref` 必填，逐字照抄**教本行 concept 的节点自己的 teaches** 里的概念名；多节点教同一概念时取交集；**批内兄弟不供给**（ref 在全批其它节点 teaches 里、但不在本概念节点 teaches 里 = 无效）；ref 指向本条提名自身 = 循环自证，无效（定义预设的词不由定义自身供给）；提名的名字本身不算 teaches。
- 报**常识**：不写 `ref`；term 是课程外、无需教学、不承载本课知识功能的通用背景词，「简单」不等于常识，**登记表在册名也不是常识**。
- 报**缺失**：查无出处时如实报缺失——不写 `ref`，且该结论必须 pass=false 并在 problems 里指名该名词；标缺失却 pass = 自相矛盾，结论无效。缺失是合法的自认通道，绝不要把查无出处的缺口洗成常识。
- **常识/缺失行的 term 必须逐字取自该提名定义原文**（可带尾随括注，如「数（直线上点对应的数）」）；已教/已会声明/自教行写的是定义所预设的概念名，不要求逐字出现在定义里。
"#;

/// advice 范围条款（m5 #175A，learnhub node-growth-review.md「advice 范围
/// (点修守卫对齐)」同构）：问题定位与点修守卫的点名集对齐——`node` 字段是
/// 唯一点名通道，守卫机械比对只认它。两臂（挂号表 on/off）同文：条款管
/// problems 输出形状，与挂号表面正交。
const ADVICE_SCOPE_CLAUSE: &str = r#"
【advice 范围（点修守卫对齐）】
- 修法需要改动**某个节点**的任何字段（teaches、标题、est、difficulty、assumes）= 该条问题的 `node` 必须填那个节点的标题；要动几个节点就单列几条。
- 不需要改动任何具体节点的问题（只动随批 mints / new_aliases 提名自身：改写定义、改名字、词条提案），`node` 填空串——批级意见不点名任何节点，advice 也不得要求改动任何节点。
- advice 文字里提到的节点名不构成点名：点修的机械比对只认各条问题的 `node` 字段，批级意见的修法去动节点 = 整批打回。
"#;

/// 碎片裁决的输出契约段（m9 补接，learnhub #173 评审点名条款同构；absorb-8
/// z02 三值扩面——learnhub #205 v1.20 同构；织入评审系统提示词尾部、挂号表
/// 契约之后）：`fragments` 数组行形状 + 裁决三值词表 + 来源标记 + 范围外
/// 裁决规则与机械核 + 全覆盖执法语义。与 `term_provenance` 并行不并表
/// ——碎片 = 未着落的命名残片（缺口本身），provenance = 定义名词的出处
/// （出处面），两物各核。词表与 `fragment_verdict::FRAGMENT_VERDICTS` /
/// `FRAGMENT_SOURCES` 互钉。范围外机械核描述与
/// `fragment_verdict::check_out_of_scope_row` 逐条对齐（learnhub `20f1dcf`
/// 最终语义：按词判任一边界在场行、跨源多行合法；单行硬比不吸；rs3 增
/// #213 正向快路——term 逐字命中本批教出名集先行放行）。
/// p01（prompt-context-fixes）清单瘦身半边（同词多源合并渲染为一行）保留；
/// 其噪声「声明面正向提及且出处已覆盖」散文自证出口已退役（rs3，learnhub
/// #213 平移 2026-11-05：run-1793828585963 病历实锤该出口被「自创 scope 覆
/// 盖」话术滥用且散文不可机械核验）——正向提及回归上游语义 = 范围外(b)
/// （本批教出可指认的正向声明）+ 快路机械核，噪声回归纯切词/元语言义；
/// #218 未来提及边界句随 #213 一并织入。与挂号表的共用出处条款独立成段
/// （[`FRAGMENT_PROVENANCE_RELATION_CLAUSE`]，两表面都开才织入——挂号表
/// off 臂提示词里不存在该表）。
const FRAGMENT_OUTPUT_CONTRACT: &str = r#"
【碎片裁决 fragments——输出硬约束】
- 待审批次末尾的【机械点名清单】是机械层对本批提名定义、节点显示名与各节点 intent/scope 声明做已知词掩码后仍未有着落的 CJK 片段（宁滥勿缺，必含切词噪声），每行已标注来源（[definition]=提名定义、[node_title]=节点显示名、[intent]=节点意图、[scope]=教学范围；同词跨源已合并为一行、来源标签并列）。通过与打回的结论都必须携带 `fragments` 数组：清单里**每个片段都要有显式裁决**，缺数组或漏片段 = 结论无效（与挂号表同路：带死因重试恰一次，仍败按 Degraded 保守放行并留痕）。
- 每行形状：{ "term": "片段原文", "verdict": "噪声|名词|范围外", "source": "definition|node_title|intent|scope", "note": "一句话依据" }。term 与清单逐字对照（子串互含也算处置——允许对片段做最小辨认）；source 从该词行标注的来源标签照填（同词多标签任取其一；判「范围外」必须引 intent/scope 来源）。
- 清单中同词多源合并为一行——输出**每个词一行**即可，term 相同的一行裁决覆盖它的全部来源行（子串互含亦同）。
- 裁**噪声**：切词碎片或元语言组合（停用词/虚字残留、跨词边界噪声），放行；note 写一句依据（进观测面审计档案）。「像名词」但拿不准的，按名词处理。
- 裁**名词**：像样的领域名词却无出处——必须 pass=false 且在 problems 里指名该片段；判名词却放行 = 自相矛盾，结论无效。修法限三选一：并入本批某提名定义改写绕开 / 并入某节点 teaches 挂号自教 / 课程用语表增词提案（写进 findings，勿自行改登记表）。
- 裁**范围外**：该片段在本批某节点的 intent/scope 声明里是下列两种**声明面提及**之一——诚实写边界、正向声明教什么，都不打回，放行：(a)**否定性边界提及**：「不教 X」「X 留待后续」一类不碰声明；(b)**本批教出可指认的正向声明**：提及的词是本批某学习点 teaches 的概念名或本批新提名的名字，写它就是在声明本批要教什么。写『不教积分』不是使用积分：只出现在标题/定义里的正向用词不构成边界声明，不得判范围外。**未来提及边界**：intent/scope 里「为后续…」「后面讲…」这类指向后续学习点的路线图提及，是学习点的**角色声明**，不是本点内容的前提——判**噪声**，不作「范围外」（正向的后续提及同样不是「范围外」）；但若该词是本课目标线的核心概念、且这句提及是在声明本课/本线要做什么（如「概率的每一次计算…」），按**名词**处置——查无出处照打。**范围外的机械核（正向快路先行，快路不中且三条不满足任一 = 结论无效，与挂号表同路重试）**：**正向快路**——term 逐字命中**本批教出名集**（各学习点 teaches 的概念名 ∪ 本批新提名的名字）即放行，出处机械可证；快路只收紧，越界概念进不了此出口。快路不中则：①该词在清单里须有 [intent] 或 [scope] 来源的行（同词跨源多行都合法，引任一边界来源即可）；②行报 source 须为 intent/scope（边界声明只住这两处）；③term 须逐字命中本批某节点对应字段（intent→intent、scope→scope）的原文——scope 没写过的边界不成立。
- 未处置的片段由机器按档处置（report-only 降 findings 留痕 / enforce 合成打回）；你只管逐条裁决，不要把清单当打回理由凭空造问题。
"#;

/// p01 碎片面 ↔ 挂号表面的共用出处条款（A 项第二出口的 [definition] 臂）：
/// 已在挂号表落行的定义片段不重复找出处——fragments 行裁噪声、note 引该
/// 挂号表行。独立成段、只在两表面都开时织入：挂号表 off 臂（k07 后行为）
/// 的提示词里不存在 `term_provenance`，提它就是空指向的噪声（off 臂零表
/// 条款断言钉）。
const FRAGMENT_PROVENANCE_RELATION_CLAUSE: &str = "- [definition] 来源的片段若已在 `term_provenance` 落行，fragments 行裁**噪声**并在 note 引该挂号表行（同一出处两表共用，不重复找出处）。\n";

/// sf14「裁名词」修法菜单的基线句（off 臂原样；也是 on 臂 replace 的锚串
/// ——必须与 [`FRAGMENT_OUTPUT_CONTRACT`] 名词行内文逐字同步，脱钩即被
/// 差分钉测试逮住）。
const FRAGMENT_FIX_MENU_BASELINE: &str = "修法限三选一：并入本批某提名定义改写绕开 / 并入某节点 teaches 挂号自教 / 课程用语表增词提案（写进 findings，勿自行改登记表）。";

/// sf14「裁名词」修法菜单的新句（on 臂）：教 ≻ 用语表 ≻ 改写（末位），
/// 改写禁换指——换指等于教错（上游 #302 `1626c47` 的病历：把「自然数」
/// 定义改成「记号」）。candidate-review-system.txt 真模型探针验证文本逐字；
/// 「移出本批」四字不得出现（t9 机械摘节点触发词）。
const FRAGMENT_FIX_MENU_ORDERED: &str = "修法按优先级三选一：①并入某节点 teaches 挂号自教（优先——教得出就教）；②课程用语表增词提案（写进 findings）；③并入本批某提名定义改写绕开（末位；不得换指——改写后的定义必须仍指同一对象，不得为绕开出处把名字换成另一个东西）。";

const CONCEPT_REVIEW_TAIL: &str = r#"2. 前提足够：把「已教账 ∪ 节点声明的 assumes」当作学习者此刻已知的全部（本批 teaches 不算——同批互不依赖），逐节点问：凭这些，学得了这条节点的内容吗？内容真实依赖、却既无出处也未声明的对象/方法/记号，就是跳步——打回，并指名缺的是哪一个。**禁则：批内兄弟节点教出的概念不算已教，不得以「批内兄弟会教」为由建议任何节点挂 assumes**——那类建议与结构门直接矛盾（同批无先后、必须同时就绪），报了就是让教练自造机械矛盾；真缺前提的正路是建议把依赖方移出本批。
3. 命名与内涵一致：铸名的定义说的就是名字所指的东西；同一学科语境下同一核心定义对象用了两个不同名字（应复用既有名）时，**不要打回**——按【复用裁决】写进 `reuse` 数组（concept_id 用评审材料里出现过的真实登记表 id：本提名的候选，或相关提名候选里指向同一概念的那个），该名字会落为既有概念的活跃别名，代码侧机械改写、不折返模型；跨学科同名/近形但核心定义对象不同者**不得复用**（如化学反应原子守恒与流体控制体通量守恒），若与既有活跃正名撞名则打回并要求教练改用带语境限定的正名；只有同对象重叠在材料里没有任何 concept_id 可指时才打回，并在 issue 里点名疑似宿主。
4. 难度诚实：节点申报的 difficulty 与内容实际相符——形式化/证明类内容（记号体系、严格推理）不得压 1-2 档；内容过载（一个节点塞进多个核心概念）可附拆分建议——建议拆分时给出逐半后的 intent/scope（照各自那一半的实际内容写，不照抄原条目），供重裁直接消费。

【复用裁决（j04：每条提名必裁，机械面已备好候选集）】
- 【提名候选集】为每条铸名（mints 的 canonical）与别名提名（new_aliases）列出登记表近邻候选（含 concept_id、入选理由与候选原定义）；候选缺席 = 登记表无近邻，直接裁新铸。逐条裁决「复用 | 新铸」：
- 裁**复用** = 提名与候选在**同一学科语境下指向同一核心定义对象**，只是另一投影：把它写进输出顶层 `reuse` 数组（`{ "name": "<提名名>", "concept_id": "<登记表概念 id>" }`）；concept_id 必须是评审材料里出现过的真实 id——优先本提名的候选，相关提名候选里指向同一概念的值同样可用；编造即违约。复用的概念不铸新行，提名名落为该概念的活跃别名。
- 裁**新铸** = 提名与候选的核心定义对象或学科语境不同（哪怕名字同名或近形）：不写进 reuse 即可（缺省新铸）；绝不把跨学科异义概念硬并成一条。
- **new_aliases 提名的语义就是「既有概念的新名字」——必须裁复用**；你认为它该是新概念或跨学科异义时不要裁决，整批会被打回并指点它改走 mints。
- 判据：候选集的定义近邻/名字近形只是机械线索，必须逐字比对提名定义与候选原定义——仅同一学科语境与核心定义对象的投影可复用，跨学科异义一律新铸。

【不算问题，一律不报】
- est 长短、每批节点数量与措辞偏好、教学法优化建议——这些是教练职权（拆分建议写在难度诚实条的 advice 里，不单独报）。
- 重教/复访已教概念：同一概念再次 teaches 完全合法（螺旋加深、换角度变式——概念不可学完）；已教账里有该概念不构成问题，除非同一角度同一深度的重复（标题与既有节点完全相同——结构门已拦）。
- 「可以更好」「建议增加」类意见。
- 你从材料确认不了的：宁放勿错。

【findings——数据缺陷留痕（不打回，只留痕）】
- 数据缺陷观察（如：材料里疑似缺某基础概念、命名与材料用法可能有出入）
  不构成打回硬伤时，写进输出顶层可选 `findings` 数组：`{ "node": "<节点标题或空>",
  "field": "<字段或空>", "issue": "<缺什么/疑点什么>", "advice": "<一条修补方向>" }`。
- findings 是线索不是第二真相：与 problems 并行——该打回的仍走 problems；拿不准的
  观察、全局性疑点放 findings。没有观察就不写这个键。

回复严格 JSON：
- 通过：{ "verdict": "pass" }（有复用裁决时附带 "reuse" 数组，见【复用裁决】；有数据缺陷观察时附带 "findings" 数组）
- 打回：{ "verdict": "reject", "problems": [ { "node": "节点标题", "field": "teaches|assumes|mints|title|difficulty", "issue": "问题是什么，指名具体概念", "advice": "一条可执行的修复提示" } ] }（数据缺陷观察同样可附 "findings" 数组）
问题按严重度降序，至多 8 条；每条都必须是你能从材料确认的硬伤，issue 写清缺的是什么概念；一条硬伤都没有就 pass，绝不为了「显得尽责」凑问题。只输出 JSON，不要任何解释。"#;

/// 评审判据①新版的运维开关（k07）：置 off/0/false 退回改版前的并句措辞
/// （off 臂；判据②③④与 findings 通道两臂相同）。
pub const REVIEW_V2_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_V2";

/// 开关取值判定（off/0/false；大小写与首尾空白宽容）。
pub fn is_review_v2_disabled_value(value: &str) -> bool {
    crate::is_off_switch_value(value)
}

/// 判据①新版是否开启（未设/其它值 = 开启）。
fn review_v2_enabled() -> bool {
    std::env::var(REVIEW_V2_SWITCH_ENV)
        .map(|value| !is_review_v2_disabled_value(&value))
        .unwrap_or(true)
}

/// 评审挂号表的运维开关（m3）：置 off/0/false = 不要求 `term_provenance`
/// 表、不做机械校验（= k07 后行为，off 臂）；未设/其它值 = 开启。开启时
/// 评审提示词织入表格条款（判据①按表核对）且评审结论接受前机械核对整表。
pub const REVIEW_PROVENANCE_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_PROVENANCE";

/// 挂号表开关取值判定（off/0/false；大小写与首尾空白宽容）。
pub fn is_review_provenance_disabled_value(value: &str) -> bool {
    crate::is_off_switch_value(value)
}

/// 挂号表是否开启（未设/其它值 = 开启）。
fn review_provenance_enabled() -> bool {
    std::env::var(REVIEW_PROVENANCE_SWITCH_ENV)
        .map(|value| !is_review_provenance_disabled_value(&value))
        .unwrap_or(true)
}

/// Stage 1 分规则执法档（pg0 真机读数：直出违规 63.2%，不能一把 enforce）：
/// `NOMI_LEARNING_REVIEW_PROVENANCE=stage1-enforce` = 全部 enforce；未设/
/// 其它值 = staged（covered enforce、直出/同节点 report-only）。
fn review_provenance_stage1_mode(covered_nonempty: bool) -> provenance::Stage1Mode {
    let value = std::env::var(REVIEW_PROVENANCE_SWITCH_ENV).ok();
    match value
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("stage1-enforce") => provenance::Stage1Mode::enforce_all(),
        _ => provenance::Stage1Mode::staged(covered_nonempty),
    }
}

/// 评审碎片裁决面的运维开关（m9 补接，learnhub #173 naming_list 同缝）：
/// 置 off/0/false = 整面休眠——不派生点名清单、不织条款、不做全覆盖机械
/// 核、不落 findings（off 臂 = 面前行为）；未设/其它值 = 开启（v1 报告面：
/// 未处置片段降 findings 不打回；阻断走 `NOMI_LEARNING_LEXICON_ENFORCE`）。
pub const REVIEW_FRAGMENTS_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_FRAGMENTS";

/// 碎片面开关取值判定（off/0/false；大小写与首尾空白宽容）。
pub fn is_review_fragments_disabled_value(value: &str) -> bool {
    crate::is_off_switch_value(value)
}

/// 碎片面是否开启（未设/其它值 = 开启）。
pub(crate) fn review_fragments_enabled() -> bool {
    std::env::var(REVIEW_FRAGMENTS_SWITCH_ENV)
        .map(|value| !is_review_fragments_disabled_value(&value))
        .unwrap_or(true)
}

/// 有状态复审的运维开关（m5 #175C，learnhub ReviewInput.prior_review 同构）：
/// 置 off/0/false = 评审往返记录不积累、前轮评审意见不随失败回灌重排
/// （off 臂 = m5 前行为）；未设/其它值 = 开启。机械守卫面（点名守卫全量
/// 枚举、点名集 node 字段口径）是纯确定性改进，不走开关。
pub const REVIEW_STATE_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_STATE";

/// 有状态复审开关取值判定（off/0/false；大小写与首尾空白宽容）。
pub fn is_review_state_disabled_value(value: &str) -> bool {
    crate::is_off_switch_value(value)
}

/// 有状态复审是否开启（未设/其它值 = 开启）。
pub(crate) fn review_state_enabled() -> bool {
    std::env::var(REVIEW_STATE_SWITCH_ENV)
        .map(|value| !is_review_state_disabled_value(&value))
        .unwrap_or(true)
}

// u01/u03/u04 三开关（REDRAFT_SPLICE / REVIEW_CONTEXT_V2 / ANTI_LOOP）的
// 三件套住 `crate::switches`（u 系开关收拢面），此处再导出保持旧路径
//（growth_retry / service 与测试的 `crate::learning_graph::*` 引用零改动）。
pub(crate) use crate::switches::{
    ANTI_LOOP_SWITCH_ENV, BASIS_REGISTER_SWITCH_ENV, NO_REFERENCE_SWAP_SWITCH_ENV,
    REDRAFT_SPLICE_SWITCH_ENV, REVIEW_CONTEXT_V2_SWITCH_ENV, SCOPE_SELF_CONSISTENT_SWITCH_ENV,
    anti_loop_enabled, basis_register_enabled, no_reference_swap_enabled,
    redraft_splice_enabled, review_context_v2_enabled, scope_self_consistent_enabled,
};

/// u04 课程语境词块的渲染（教练每一批 prompt 与评审 user 共用单源）：
/// `words` = 课程标题 + 学习目标的最大 munch 切片顿号串（service 按开关装
/// 配；空 = 零注入——off 臂逐字节回基线）。
pub(crate) fn course_context_words_block(words: &str) -> String {
    if words.trim().is_empty() {
        return String::new();
    }
    format!(
        "\n【课程语境词】{words}——可作定义的背景用语，不单独要求挂号；\
         作为本节点教学对象（teaches）时照常挂号。\n"
    )
}

/// 挂号表评审整路尝试上限（含首轮；「重试恰一次」= 2，learnhub
/// REVIEW_MAX_ATTEMPTS 同款）。只作用于挂号表机械校验判「结论不可用」的
/// 路径（表缺失/行伪/表键解析失败）；调用失败与整体解析失败的降级口径
/// 维持现状（保守放行，当场生效）——外层 j03 预算与指纹早停不动。
const REVIEW_PROVENANCE_ATTEMPTS: usize = 2;

/// 评审调用传输失败的独立重试额度（u02 分账，含首轮）：超时/网关/流中断
/// 不占挂号表/碎片/契约违约的那一次重试——真机 run-1793951137445 第 3 轮
/// 评审先超时用掉唯一重试、回包一处措辞未逐字即直接降级；两类额度各恰一
/// 次，二者都用尽才降级。外层 j03 预算与指纹早停不动。
const REVIEW_TRANSPORT_ATTEMPTS: usize = 2;

/// 传输重试退避间隔（rs4）：SSE 掉线等传输故障多为瞬时（故障窗口秒级重
/// 叠），0s 瞬时重发大概率撞同一故障——传输臂 `continue` 重发前 sleep 本
/// 常量（11-16 两次实录「首败→0s 重发即败→Degraded」的处方）。只挂传输
/// 臂：契约违约臂有回包（模型侧问题），「瞬时」假设不成立，不加退避。
/// cfg(test) 置 0——重试族 11 测零减速；生产恒 1.5s（编译期断言锁 >0）。
#[cfg(not(test))]
const REVIEW_TRANSPORT_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_millis(1500);
#[cfg(not(test))]
const _: () = assert!(
    REVIEW_TRANSPORT_RETRY_BACKOFF.as_nanos() > 0,
    "生产构建传输重试退避必须为正"
);
#[cfg(test)]
const REVIEW_TRANSPORT_RETRY_BACKOFF: std::time::Duration = std::time::Duration::ZERO;

/// 评审系统提示词装配（k07 判据①两臂 + m3 挂号表臂 + m5 advice 范围条
/// 款 + m9 碎片裁决臂）：挂号表开 = V2 框定措辞 + 按表核对程序句 + 表输
/// 出契约段（V2 off 不改表臂——V1 并句把「随批铸名」算出处，与表的「批内
/// 提名不是出处」矛盾）；挂号表关 = k07 后行为原样（表条款与机械校验都不
/// 在）。碎片裁决契约（#173）在碎片面开时织入（挂号表两臂皆织——碎片是
/// 独立清单独立校验，与挂号表面正交）；advice 范围条款（#175A）恒织。
pub(crate) fn concept_review_system() -> String {
    let mut core = if review_provenance_enabled() {
        format!("{CONCEPT_REVIEW_HEAD}{CRITERION_ONE_V2}{CRITERION_ONE_TABLE_CLAUSE}{CONCEPT_REVIEW_TAIL}{TABLE_OUTPUT_CONTRACT}")
    } else {
        let criterion = if review_v2_enabled() {
            CRITERION_ONE_V2
        } else {
            CRITERION_ONE_V1
        };
        format!("{CONCEPT_REVIEW_HEAD}{criterion}{CONCEPT_REVIEW_TAIL}")
    };
    if review_fragments_enabled() {
        // sf14（on 臂）：「裁名词」修法菜单换新句（教≻用语表≻改写，禁换指）；
        // off 臂契约逐字节原样（不 replace 即基线）。
        let contract = if no_reference_swap_enabled() {
            FRAGMENT_OUTPUT_CONTRACT.replace(FRAGMENT_FIX_MENU_BASELINE, FRAGMENT_FIX_MENU_ORDERED)
        } else {
            FRAGMENT_OUTPUT_CONTRACT.to_owned()
        };
        core.push_str(&contract);
        // p01 共用出处条款只在两表面都开时织入（挂号表 off 臂零表条款）。
        if review_provenance_enabled() {
            core.push_str(FRAGMENT_PROVENANCE_RELATION_CLAUSE);
        }
    }
    let mut out = format!("{core}{ADVICE_SCOPE_CLAUSE}");
    // u03 评审输入补全（on 臂）：两条款织入系统提示词尾部；off 臂零织入
    //（逐字节回基线）。
    if review_context_v2_enabled() {
        out.push_str(REVIEW_CONTEXT_V2_CLAUSES);
    }
    out
}

/// u03 评审输入补全的两条款（on 臂，织入系统提示词尾部）：①problem 并列
/// 指名多词——problems 上限 8 条封的是问题条数不是名词数，机械核按词子串
/// 匹配天然支持并列（`fragment_verdict::validate_fragments` 零改动）；②两
/// 类「不确定默认」的分工——「宁放勿错」（不算问题条）与碎片裁决「像名词
/// 拿不准按名词处理」（必须打回的面）各管各的面，不再互相矛盾打乒乓。
const REVIEW_CONTEXT_V2_CLAUSES: &str = "\n\n【问题条并列指名与不确定默认的分工】\n- 一条 problem 的 issue 可以并列指名多个名词（顿号分隔）——名词裁决按词核验，逐词给出出处判定；名词多时并列指名，不受「至多 8 条」约束（8 条封的是问题条数，不是名词数）。\n- 「宁放勿错」只管你无法从材料确认的问题；碎片裁决里拿不准的像名词片段仍按名词处理（判名词配 problems 指名）——两处默认各管各的面，不冲突，不要以「宁放勿错」为由跳过碎片裁决。\n";

/// 评审产出（j04 扩权）：问题条 + 复用裁决。fails-open 降级 = 两者皆空。
/// j09 findings warn 通道：数据缺陷观察不打回只留痕，与 problems 阻断通道
/// 并行（调用方落 `learning_structure_findings`，修补回合的输入源）。
/// `provenance` = 挂号表机械校验读数（smoke rows/invalid/retried/degraded
/// 的数据源；读数面非门禁）；`fragments` = 碎片裁决读数（m9 补接，同款
/// 读数面；off 臂恒零值）。
#[derive(Debug, Clone, Default)]
pub(crate) struct ReviewOutcome {
    pub problems: Vec<ReviewProblem>,
    /// 复用裁决（形状已验；候选集归属由调用方机械核验）。
    pub reuse: Vec<ReuseRuling>,
    pub findings: Vec<ReviewFinding>,
    /// 评审自身不可用后的降级放行信号（r01）：调用传输失败/回包违约重试
    /// 仍败 = true——「评审缺席的成功」与「评审通过」在读数上可区分；
    /// findings 通道同步留痕（issue 含「评审缺席」与死因）。
    pub degraded: bool,
    /// 挂号表机械校验读数（off 臂恒零值）。
    pub provenance: provenance::ProvenanceReadout,
    /// 碎片裁决机械读数（m9 补接；off 臂恒零值）。
    pub fragments: fragment_verdict::FragmentReadout,
}

/// 一条 findings 观察：留痕是线索不是第二真相。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReviewFinding {
    pub node: String,
    pub field: String,
    pub issue: String,
    pub advice: String,
}

/// 一条复用裁决：提名名 → 登记表中的宿主概念（候选集归属只作日志注记）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReuseRuling {
    pub name: String,
    pub concept_id: String,
}

/// 结构门对一条提名的机械装配（j04 复用通道）：直定宿主（定义归一化逐字
/// 相等，绕过评审）+ 近邻候选集（评审裁决的指向面）。
#[derive(Debug, Clone)]
pub struct NominationPlan {
    /// 提名名（trim 后）。
    pub name: String,
    /// 定义归一化直定宿主（Option；Some = 绕过评审直接复用该概念）。
    pub direct_host: Option<String>,
    /// 近邻候选集（词面补位保证非空——登记表非空时；m11 起证据标题命中
    /// 可由代码补入行，basis=「外部证据命中：<标题>」）。
    pub candidates: Vec<defnear::NeighborCandidate>,
    /// 外部通行名证据（m11，ADR-0030；空 = 无证据——开关关/搜索失败/
    /// 零结果/非歧义案，照常评审）。只进参考面：随候选集注入通道渲染，
    /// 判据与输出契约零改动。
    pub evidence: Vec<mint_evidence::ExternalEvidence>,
}

/// 结构门产出：语义门错误 + 提名候选装配。
#[derive(Debug, Clone, Default)]
pub struct GateOutcome {
    pub errors: Vec<GateError>,
    pub nominations: Vec<NominationPlan>,
    /// 登记表活跃条目投影（m11 外部证据扩邻的匹配域；`registry_entries()`
    /// 单源产出，deprecated = 0 已滤）。
    pub mint_registry: Vec<defnear::RegistryEntry>,
    /// 登记表现存概念 id 全集（评审复用裁决的事实边界：候选集只是可见面，
    /// 裁决宿主只要求在这里存在）。
    pub registry_concept_ids: HashSet<String>,
    /// 登记表活跃名（小写）→ (concept_id, canonical)：advice 机械转化
    /// （t4）的宿主解析面。歧义名（多名撞库）不在此册。
    pub registry_name_hosts: HashMap<String, (String, String)>,
    /// 铸名撞登记表现有名的机械复用（t4 扩展）：提名名（小写）→ 宿主
    /// concept_id。撞池下复用是唯一不重命名的合法出路，直接走 j04 落池，
    /// 对应 `ng.mints.collision` 红条已被门面吸收。
    pub auto_reusals: HashMap<String, String>,
    /// 评审命名面的活跃名池（m3/Stage 1；小写折叠）：登记表活跃名+别名 ∪
    /// 本批铸名/提名。**只服务命名掩码/常识事实矛盾核/rs2 归一**——在册
    /// 不等于已知，已知域见 `provenance_domain`。
    pub(crate) provenance_pool: HashSet<String>,
    /// 评审挂号表的已知域（Stage 1）：`covered`（已教 ∪ 已会声明）/
    /// `declared`（已会声明）/ `pool`（命名面）/ 名字↔正名解析面。
    pub(crate) provenance_domain: crate::learning_graph::provenance::ProvenanceDomain,
    /// 本批复用命中的登记表概念锚（f1，评审前已知的机械两源；A1）：
    /// 挂号表行 concept 的批外放行域——评审输入的【本批复用命中】块与
    /// 校验放行域同源装配。
    pub external_anchors_mech: Vec<ExternalAnchor>,
    /// L1 名字形态提示数（y01 生长侧读数面；`ng.mints.name_hint` 行数）：
    /// 只提示不阻断，smoke 生长 OK 读数行透出（读数面非门禁）。
    pub name_hints: usize,
}

/// 铸名撞登记表现有名的确定性处理（t4 + ac2 Q6 单源，供 `gate_batch` 与
/// `CoachBatchDraft::finish_audit` 共用）：
/// - canonical 撞池、未入池别名不撞**别的**概念、且新旧定义兼容（`exact_name_auto_reusable`）
///   → 记入 `auto_reusals` 并吸收 `errors` 中对应的 `ng.mints.collision` 红条；
/// - 撞池但新旧定义相似度低（跨学科异义同名）→ 拒绝静默复用，保留 `ng.mints.collision`
///   红条并把既有原定义写入错误提示，指引教练改用带语境限定的正名。
pub(crate) fn resolve_exact_name_collisions(
    course_label: &str,
    mints: &[ConceptMint],
    registry_entries: &[defnear::RegistryEntry],
    registry_name_hosts: &HashMap<String, (String, String)>,
    errors: &mut Vec<GateError>,
) -> HashMap<String, String> {
    let registry_by_id: HashMap<&str, &defnear::RegistryEntry> = registry_entries
        .iter()
        .map(|entry| (entry.concept_id.as_str(), entry))
        .collect();
    let mut auto_reusals: HashMap<String, String> = HashMap::new();
    let mut auto_reusal_names: Vec<String> = Vec::new();
    let mut cross_domain_collision_notes: HashMap<String, (String, String)> = HashMap::new();
    for mint in mints {
        let canonical = mint.canonical.trim();
        let key = canonical.to_lowercase();
        let Some((host_id, host_canonical)) = registry_name_hosts.get(&key) else {
            continue;
        };
        let alias_conflict = mint.aliases.iter().any(|alias| {
            registry_name_hosts
                .get(&alias.trim().to_lowercase())
                .is_some_and(|(owner, _)| owner != host_id)
        });
        if alias_conflict {
            continue;
        }
        if let Some(host_entry) = registry_by_id.get(host_id.as_str())
            && !defnear::exact_name_auto_reusable(&mint.definition, &host_entry.definition)
        {
            tracing::warn!(
                course = course_label,
                name = canonical,
                concept_id = %host_id,
                "mint canonical matches existing registry name with low definition similarity — refusing silent auto-reuse (ac2 Q6)"
            );
            cross_domain_collision_notes.insert(
                canonical.to_owned(),
                (host_canonical.clone(), host_entry.definition.trim().to_owned()),
            );
            continue;
        }
        tracing::warn!(
            course = course_label,
            name = canonical,
            concept_id = %host_id,
            "mint canonical already owned by the registry — mechanically reused (j04 pooling), collision error absorbed"
        );
        auto_reusal_names.push(canonical.to_owned());
        auto_reusals.insert(key, host_id.clone());
    }
    if !auto_reusal_names.is_empty() {
        errors.retain(|error| {
            !(error.kind == "ng.mints.collision"
                && auto_reusal_names
                    .iter()
                    .any(|name| error.message.contains(&format!("「{name}」"))))
        });
    }
    if !cross_domain_collision_notes.is_empty() {
        for error in errors.iter_mut() {
            if error.kind != "ng.mints.collision" {
                continue;
            }
            for (name, (owner, host_def)) in &cross_domain_collision_notes {
                if error.message.contains(&format!("「{name}」")) {
                    error.message = format!(
                        "铸名「{name}」与概念登记表现有概念「{owner}」（原定义：{host_def}）同名但定义差异明显——若属同一学科同一概念，请直接引用「{owner}」不要重复铸名；若属跨学科异义概念，请改用带语境限定的正名（如「{name}（学科/语境限定）」）独立铸名"
                    );
                    break;
                }
            }
        }
    }
    auto_reusals
}

/// 锚来源三值（f1；A1 放行域三源）：撞名机械绑定 / 定义直定复用 /
/// 评审裁决复用。前两源 gate 评审前已知（`external_anchors_mech`），第三源
/// 响应后经 [`verify_reuse_rulings`] 核验产生。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AnchorSource {
    /// 铸名撞登记表现有名 → 机械复用（gate `auto_reusals`，j04 撞池吸收）。
    MintCollision,
    /// 定义归一化逐字相等的直定宿主（gate `direct_host`，绕过评审）。
    DirectHost,
    /// 评审 `reuse[]` 裁决经机械核验通过的宿主。
    ReviewReuse,
}

/// 本批复用命中的登记表概念锚（f1）：评审前后都可机械判定的「存量可锚」
/// 集——挂号表行 concept 的放行域 = 批内提名 ∪ 锚 canonical（A1）；命中集
/// 之外的 registry 存量不放行（凭空锚存量仍拒）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExternalAnchor {
    /// 产生本锚的提名名（小写折叠口径；service 落池通道 rulings 的键同源）。
    pub(crate) name: String,
    /// 登记表概念 id（与 `registry_concept_ids` 同形）。
    pub(crate) concept_id: String,
    /// 登记表正名（挂号行 concept 的放行对照面，小写折叠比对）。
    pub(crate) canonical: String,
    /// 锚来源（注入块的来源注记）。
    pub(crate) source: AnchorSource,
}

/// gate 末尾的机械锚装配（f1 4.1）：铸名撞池（auto_reusals）→
/// [`AnchorSource::MintCollision`]、定义直定宿主 →
/// [`AnchorSource::DirectHost`]。按批铸名序装配（注入块渲染稳定）；同概念
/// 两源命中去重（撞池优先）；宿主查无登记表条目（防御）跳过。
pub(crate) fn assemble_external_anchors(
    batch: &ProposedBatch,
    auto_reusals: &HashMap<String, String>,
    nominations: &[NominationPlan],
    registry_entries: &[defnear::RegistryEntry],
) -> Vec<ExternalAnchor> {
    let canonical_of = |concept_id: &str| {
        registry_entries
            .iter()
            .find(|entry| entry.concept_id == concept_id)
            .map(|entry| entry.canonical.trim().to_owned())
    };
    let mut anchors: Vec<ExternalAnchor> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for mint in &batch.mints {
        let key = mint.canonical.trim().to_lowercase();
        let Some(host_id) = auto_reusals.get(&key) else {
            continue;
        };
        let Some(canonical) = canonical_of(host_id) else {
            continue;
        };
        if !seen.insert(host_id.clone()) {
            continue;
        }
        anchors.push(ExternalAnchor {
            name: mint.canonical.trim().to_owned(),
            concept_id: host_id.clone(),
            canonical,
            source: AnchorSource::MintCollision,
        });
    }
    for plan in nominations {
        let Some(host_id) = &plan.direct_host else {
            continue;
        };
        let Some(canonical) = canonical_of(host_id) else {
            continue;
        };
        if !seen.insert(host_id.clone()) {
            continue;
        }
        anchors.push(ExternalAnchor {
            name: plan.name.trim().to_lowercase(),
            concept_id: host_id.clone(),
            canonical,
            source: AnchorSource::DirectHost,
        });
    }
    anchors
}

/// 评审 `reuse[]` 的机械核验单源（f1 4.2；自 service 调用点提取）：
/// name 不在批内提名 → 弃；concept_id 不在活跃登记表（编造）→ 弃；宿主在
/// 候选集外但登记表合法 → 接受（日志注记）；其余 →
/// [`AnchorSource::ReviewReuse`] 锚。concept_review 与 service 落池通道共用
/// ——同一 reuse 两处判定必须一致，禁止复刻。
pub(crate) fn verify_reuse_rulings(
    reuse: &[ReuseRuling],
    gate: &GateOutcome,
) -> Vec<ExternalAnchor> {
    let mut anchors = Vec::new();
    for ruling in reuse {
        let key = ruling.name.trim().to_lowercase();
        let Some(plan) = gate
            .nominations
            .iter()
            .find(|plan| plan.name.to_lowercase() == key)
        else {
            tracing::warn!(
                name = %ruling.name,
                "review reuse ruling dropped — name not in this batch"
            );
            continue;
        };
        let concept_id = ruling.concept_id.trim();
        if !gate.registry_concept_ids.contains(concept_id) {
            tracing::warn!(
                name = %ruling.name,
                concept_id,
                "review reuse ruling dropped — concept_id is not an active registry concept"
            );
            continue;
        }
        if !plan
            .candidates
            .iter()
            .any(|candidate| candidate.concept_id == concept_id)
        {
            tracing::info!(
                name = %ruling.name,
                concept_id,
                "review reuse ruling host outside the nomination candidate set — accepted (registry-valid)"
            );
        }
        let canonical = gate
            .mint_registry
            .iter()
            .find(|entry| entry.concept_id == concept_id)
            .map(|entry| entry.canonical.trim().to_owned())
            .unwrap_or_else(|| concept_id.to_owned());
        anchors.push(ExternalAnchor {
            name: key,
            concept_id: concept_id.to_owned(),
            canonical,
            source: AnchorSource::ReviewReuse,
        });
    }
    anchors
}

/// u03 评审 user 的候选词块（on 臂）：每条提名（mints canonical ∪
/// new_aliases name）渲染定义原文的逐字候选词——由
/// [`definition_audit::verbatim_cjk_candidates`] 机械切出（不掩码、去重保
/// 序），常识/缺失行的 term 逐字照抄有源；无 CJK 候选的提名不渲染行，整块
/// 空则零注入（off 臂恒空 = 基线逐字节）。w02：元语言碎屑过滤——候选词是
/// 「照抄菜单」，切出的元语言词与纯虚词段混进菜单会诱导挂号表 term 照抄
/// 元语言（真机病历：候选词块含「记作/表示」却被要求逐字照抄）；过滤只
/// 丢碎屑，其余候选仍是定义原文逐字子串（照抄语义不变、真词不删）。
fn provenance_candidates_block(batch: &ProposedBatch) -> String {
    fn append_candidate_line(
        lines: &mut String,
        name: &str,
        definition: &str,
        atomic_nouns: bool,
    ) {
        let raw = if atomic_nouns {
            definition_audit::verbatim_candidate_nouns(definition)
        } else {
            definition_audit::verbatim_cjk_candidates(definition)
        };
        let candidates: Vec<String> = raw
            .into_iter()
            .filter(|candidate| !is_candidate_meta_debris(candidate))
            .collect();
        if candidates.is_empty() {
            return;
        }
        lines.push_str(&format!(
            "\n- 提名「{name}」挂号表候选词（取自定义原文，常识/缺失行请从中逐字照抄）：{}",
            candidates.join("、")
        ));
    }
    if !review_context_v2_enabled() {
        return String::new();
    }
    let atomic_nouns = crate::switches::review_candidate_nouns_enabled();
    let mut lines = String::new();
    for mint in &batch.mints {
        append_candidate_line(&mut lines, &mint.canonical, &mint.definition, atomic_nouns);
    }
    for alias in &batch.new_aliases {
        append_candidate_line(&mut lines, &alias.name, &alias.definition, atomic_nouns);
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n\n【挂号表候选词（逐字照抄面——常识/缺失行的 term 从对应提名的定义里照抄）】{lines}")
    }
}

/// 候选词块的元语言碎屑停用词（w02）：定义的元语言句式（「记作 X」「表示
/// Y」「称为 Z」「其中…」）与「定义/即」这类簿记词——被标点/字母切成孤立
/// 段后混进「逐字照抄」菜单。表内词永不照抄。
const CANDIDATE_META_STOPWORDS: &[&str] = &["记作", "表示", "称为", "其中", "定义", "即"];

/// 一条候选词是否元语言碎屑（w02）：恰为元语言停用词；全字皆虚字
/// （[`definition_audit::FUNCTION_CHARS`] 的纯虚词串）；或**单字残留**——
/// 边界归一化（剥首尾虚字到剩 1 字）的单字残渣（「其中」剥出「中」、「称
/// 为」剥出「称」）不必然落在虚字表内，而单字从来不是照抄菜单想要的
/// 「真词」（词条纪律：词 ≥2 字；grounding 里单字只作边界 token）。
/// ≥2 字且含任一实字的候选不动（真词不删，照抄语义不变）。
fn is_candidate_meta_debris(candidate: &str) -> bool {
    candidate.chars().count() == 1
        || CANDIDATE_META_STOPWORDS.contains(&candidate)
        || candidate.chars().all(|ch| definition_audit::FUNCTION_CHARS.contains(ch))
}

/// Run the AI concept review over a gated batch. Any failure (no completer,
/// call error, unparseable reply) degrades to an empty outcome — the review
/// never blocks a structurally valid batch when it cannot run. `candidates`
/// 是【提名候选集】的渲染文本（j04 复用裁决的可见面）。`known_names` =
/// 挂号表机械核对的已知名池（gate_batch 装配：已教账 ∪ 登记表活跃名+别名
/// ∪ 本批铸名/提名；小写折叠），off 臂不用。`naming_list` = 碎片点名清单
/// （m9 补接；absorb-8 z02 四源扩面带来源标记：提名定义 ∪ 显示名 ∪ intent
/// ∪ scope × 已知面 → 未着落片段行），off 臂传空表不用。
///
/// 挂号表臂（m3）：结论接受前机械核对 `term_provenance` 整表——表缺失/
/// 行伪/表键解析失败 = 结论不可用，**恰一次**带死因重试评审；仍败 =
/// Degraded 保守放行（评审器故障 ≠ 批缺陷），降级留痕走 findings（调用方
/// 落 j09 通道）。重试只重掷评审（死因进评审反馈），不动外层 j03 预算。
/// rs2（learnhub #252）：常识行撞名池的例外是机械归一——三前提齐备（常识
/// 行 ∧ 已过定义原文逐字核 ∧ ref 为空）就地改判自教/已教 ref=term，改判行
/// 转 findings 留痕（node="批"）不挡门，结论照常可用；残余行伪仍走重试。
///
/// 碎片裁决面（m9 补接，独立清单独立校验，不并挂号表；absorb-8 z02 三值
/// 扩面）：每个点名片段必须有显式裁决——`名词` 判决却放行/未指名 =
/// 自相矛盾、`范围外` 行不过机械核（[`fragment_verdict::check_out_of_scope_row`]：
/// rs3 正向快路先行——term 逐字命中本批教出名集即放行；否则三件：边界在
/// 场行 + 行报边界来源 + term 逐字命中）皆 = 结论不可用
/// （同路重试恰一次）；未处置片段按 `fragment_enforce` 分档（缺省 false =
/// report-only 降 findings；true = 合成打回问题，L1 级门失败走既有重裁
/// 回路）。开关读数在调用方（服务面读 `NOMI_LEARNING_LEXICON_ENFORCE`，
/// learnhub `ReviewInput.fragment_enforce` 同缝——测试注入不经进程 env）。
///
/// 复用命中锚（f1）：`gate` 单参定死——核验与注入都在函数内取。评审 user
/// 消息注入【本批复用命中】块（只含 `external_anchors_mech`，评审前已知；
/// A3：reuse 锚不入块，由校验侧核验放行）；挂号表校验的放行域 = 批内提名
/// ∪（机械锚 ∪ 核验通过的 `reuse[]` 锚）（A1）。off 臂（挂号表面休眠）
/// 零注入零锚——面前行为。
pub(crate) async fn concept_review(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    batch: &ProposedBatch,
    context: &CoachContext,
    candidates: &str,
    known_names: &[String],
    naming_list: &[fragment_verdict::NameFragment],
    fragment_enforce: bool,
    gate: &GateOutcome,
    prior_review: &str,
) -> ReviewOutcome {
    let provenance_on = review_provenance_enabled();
    let fragments_on = review_fragments_enabled();
    let enforce_on = fragment_enforce;
    // p1 紧凑化：评审入参 12-20KB 区间 pretty 空白占 20-30%——紧凑序列化
    // 对 `from_str` 解析面等价，纯体积优化（重裁通道 :832 的 previous_json
    // pretty 另票处理）。
    let batch_json = serde_json::to_string(batch).unwrap_or_default();
    // u04 反循环臂（缺省 on；service 传 `prior_review` = 评审往返记录，
    // off/首轮为空串）：①翻案锁——有状态复审时前轮意见随 user 回灌并锁定
    // 「按前轮意见做出的修改本身不得再判为问题；修改若引入与前轮无关的新
    // 硬伤照常报告；对同一词源的前轮判定（如已判常识/已判缺失），无新证据
    // 不得改判——认为前轮判定有误时写进 findings 说明，不得以改判方式打
    // 回」（w04 补全：只禁「按前轮意见做的修改」再判时，轮1判常识→轮2要
    // 求挂号的改判仍合法——run-1793951137445 病历形态）。②课程语境词不再
    // 由评审面补注（w02）：context.render() 每一批都渲染【课程语境词】块
    // （同一单源 [`course_context_words_block`]），评审 user 经渲染自然携
    // 带——补注通道撤销，避免双份；豁免语义（可作定义背景用语、teaches
    // 照常挂号）不变。off 臂两块恒零注入（基线逐字节）。评审 user 走的
    // 是 [`CoachContext::render_for_review`]（sb1）：只比教练面少地形清单
    // 一块，语境词块照常携带。
    let anti_loop = anti_loop_enabled();
    let overturn_lock = if anti_loop && !prior_review.trim().is_empty() {
        format!(
            "\n\n【前轮评审意见与教练修订】\n{prior_review}\n\
             【翻案锁】按前轮意见做出的修改，本身不得再判为问题；\
             修改若引入与前轮无关的新硬伤照常报告。\
             对同一词源的前轮判定（如已判常识/已判缺失），无新证据不得改判；\
             认为前轮判定有误时写进 findings 说明，不得以改判方式打回。"
        )
    } else {
        String::new()
    };
    let candidates_block = if candidates.trim().is_empty() {
        String::new()
    } else {
        format!("\n\n【提名候选集（复用裁决的机械面；concept_id 用材料里出现过的真实登记表 id）】\n{candidates}")
    };
    // 【本批复用命中】块（f1；A3）：只注入机械锚（评审前已知）——每行
    // 「{canonical}（{撞名机械绑定|定义直定复用}）」。reuse 裁决是响应后才
    // 可核验的量，时序上无法预注入；挂号表面 off = 零注入（面前行为）。
    let anchors_block = if provenance_on && !gate.external_anchors_mech.is_empty() {
        let mut block = String::from(
            "\n\n【本批复用命中（挂号表可锚定的登记表存量概念）】\n\
             以下登记表概念在本批被复用（本批不重铸）：`term_provenance` 挂号表的行 concept 可以（也应当）登记到这些正名；其余登记表存量概念不得作为行 concept。\n",
        );
        for anchor in &gate.external_anchors_mech {
            let note = match anchor.source {
                AnchorSource::MintCollision => "撞名机械绑定",
                AnchorSource::DirectHost => "定义直定复用",
                AnchorSource::ReviewReuse => "评审裁决复用",
            };
            block.push_str(&format!("- {}（{note}）\n", anchor.canonical));
        }
        block
    } else {
        String::new()
    };
    // 输出契约（ng.review.*）：verdict 词表 + problems/reuse 形状 + 挂号表
    // 行形状（serde default 容旧包/存量录制；必填性 = 提示词 + 重试执法，
    // 不走 serde 必填——解析单源容旧）。
    #[derive(Deserialize)]
    struct Verdict {
        #[serde(default)]
        verdict: String,
        #[serde(default)]
        problems: Vec<ReviewProblem>,
        #[serde(default)]
        reuse: Vec<ReuseRuling>,
        #[serde(default)]
        findings: Vec<ReviewFinding>,
        /// 挂号表（m3）：缺席 = 空（off 臂与存量形态兼容）。
        #[serde(default)]
        term_provenance: Vec<provenance::TermProvenance>,
        /// 碎片裁决（m9 补接）：缺席 = 空（off 臂与存量形态兼容）。
        #[serde(default)]
        fragments: Vec<fragment_verdict::FragmentVerdict>,
    }
    fn verdict_outcome(
        verdict: Verdict,
        readout: provenance::ProvenanceReadout,
        fragments: fragment_verdict::FragmentReadout,
        extra_problems: Vec<ReviewProblem>,
        extra_findings: Vec<ReviewFinding>,
    ) -> ReviewOutcome {
        let mut findings = verdict.findings;
        findings.extend(extra_findings);
        if verdict.verdict == "reject" {
            // reject 也可能附 reuse（模型把近义铸名裁进 reuse、把其余硬伤放
            // 进 problems——2026-10-19 真机实录）。裁决由调用方先行消化：能
            // 被裁决覆盖的问题剔除，剩余才打回；这里丢弃 reuse 会把模型的
            // 正确裁决白白烧进重裁循环。
            let mut problems: Vec<ReviewProblem> =
                verdict.problems.into_iter().take(8).collect();
            problems.extend(extra_problems);
            ReviewOutcome { problems, reuse: verdict.reuse, findings, degraded: false, provenance: readout, fragments }
        } else {
            ReviewOutcome {
                problems: extra_problems,
                reuse: verdict.reuse,
                findings,
                degraded: false,
                provenance: readout,
                fragments,
            }
        }
    }
    /// Degraded 保守放行（learnhub ADR-0026 同款）：评审器两连败 ≠ 批缺陷
    /// ——零 problems，降级留痕进 findings（j09 通道 → k02 水位消费）。
    /// `face` = 死因归属（挂号表 / 碎片裁决），决定 findings 的 field 与
    /// 留痕措辞（m3 原文逐字保留）。置 `degraded` 信号（r01：降级面读数
    /// 可区分）。u02 降级保全：`preserved` = 最后一次成功解析的 verdict 的
    /// problems——逐条转 findings（field=`review_problems`，issue 以「降级
    /// 前评审已提出：」开头，node/advice 保留），降级不再吞掉已发现的硬伤
    /// （真机 run-1793859632428 吞 6 条、run-1793951137445 吞 1 条合法
    /// reject）。放行语义不变：problems 仍清零，不新增阻断。
    fn degraded_outcome(
        death: &str,
        readout: provenance::ProvenanceReadout,
        fragments: fragment_verdict::FragmentReadout,
        preserved: &[ReviewProblem],
    ) -> ReviewOutcome {
        let (field, issue, advice) = if fragments.degraded {
            (
                "fragments",
                format!(
                    "评审碎片裁决机械校验两连败，结论不可用——按 Degraded 保守放行\
                     （评审器故障 ≠ 批缺陷）；末次死因：{death}"
                ),
                "本批未获碎片裁决面背书，留痕供修补回合关注；连续 Degraded 时先查评审模型可用性"
                    .to_owned(),
            )
        } else {
            (
                "term_provenance",
                format!(
                    "评审挂号表机械校验两连败，结论不可用——按 Degraded 保守放行\
                     （评审器故障 ≠ 批缺陷）；末次死因：{death}"
                ),
                "本批未获挂号表评审背书，留痕供修补回合关注；连续 Degraded 时先查评审模型可用性"
                    .to_owned(),
            )
        };
        let mut findings =
            vec![ReviewFinding { node: String::new(), field: field.into(), issue, advice }];
        findings.extend(preserved_problems_findings(preserved));
        ReviewOutcome {
            problems: Vec::new(),
            reuse: Vec::new(),
            findings,
            degraded: true,
            provenance: readout,
            fragments,
        }
    }
    /// 评审自身不可用（调用传输失败/回包违约重试仍败）的降级放行（r01）：
    /// 与 [`degraded_outcome`] 同形——problems/reuse 清零、findings 留痕
    /// （issue 含「评审缺席」+ 死因），并置 `degraded` 信号供读数面区分
    /// 「评审缺席的成功」与「评审通过」。u02：同款保全 `preserved`。
    fn review_unavailable_outcome(
        death: &str,
        readout: provenance::ProvenanceReadout,
        fragments: fragment_verdict::FragmentReadout,
        preserved: &[ReviewProblem],
    ) -> ReviewOutcome {
        let mut findings = vec![ReviewFinding {
            node: String::new(),
            field: "review".into(),
            issue: format!(
                "评审缺席——Degraded 保守放行（评审器故障 ≠ 批缺陷）；死因：{death}"
            ),
            advice: "本批未获语义评审背书，留痕供修补回合关注；连续评审缺席时先查评审模型可用性"
                .to_owned(),
        }];
        findings.extend(preserved_problems_findings(preserved));
        ReviewOutcome {
            problems: Vec::new(),
            reuse: Vec::new(),
            findings,
            degraded: true,
            provenance: readout,
            fragments,
        }
    }
    /// u02 降级保全的 findings 行装配（两降级出口共用单源）：每条 problem
    /// 一行，field=`review_problems`、issue 前缀「降级前评审已提出：」、
    /// node/advice 原样保留。
    fn preserved_problems_findings(preserved: &[ReviewProblem]) -> Vec<ReviewFinding> {
        preserved
            .iter()
            .map(|problem| ReviewFinding {
                node: problem.node.clone(),
                field: "review_problems".into(),
                issue: format!("降级前评审已提出：{}", problem.issue),
                advice: problem.advice.clone(),
            })
            .collect()
    }
    let known: HashSet<String> = known_names.iter().map(|name| name.trim().to_lowercase()).collect();
    // Stage 1 已知域：生产 gate 带三面域；回放/测试夹具 GateOutcome::default()
    // 走 known_names 兼容构造（covered ∪ pool 同集）。执法档按域与开关取。
    let fallback_domain;
    let domain = if gate.provenance_domain.is_empty() {
        fallback_domain = provenance::ProvenanceDomain::from_known_names(&known);
        &fallback_domain
    } else {
        &gate.provenance_domain
    };
    let stage1_mode = review_provenance_stage1_mode(!domain.covered.is_empty());
    // sf13 行级作废开关（每轮评审调用现取一次，与 stage1_mode 同缝）：缺省
    // on——循环自证/自落行按行作废不再连坐整表；显式 off = 基线逐字节。
    let void_circular = crate::switches::provenance_void_circular_enabled();
    // 执法档可观察（pg1 方案 §3）：review 日志 + smoke 读数同源。
    tracing::info!(
        stage1 = stage1_mode.label(),
        covered_nonempty = !domain.covered.is_empty(),
        void_circular,
        "provenance stage1 mode"
    );
    let mut feedback = String::new();
    let mut readout = provenance::ProvenanceReadout::default();
    if provenance_on {
        readout.stage1_label = Some(stage1_mode.label());
    }
    let mut frag_readout = fragment_verdict::FragmentReadout::default();
    // 重试按失败原因分账（u02）：契约违约面（挂号表/碎片/回包形状——真机
    // 病历的死因缝）沿用恰一次；传输失败（超时/网关/流中断）另计一次额度，
    // 互不占用，二者都用尽才降级。外层 j03 预算不动。
    let max_attempts = REVIEW_PROVENANCE_ATTEMPTS;
    let max_transport_attempts = REVIEW_TRANSPORT_ATTEMPTS;
    let mut contract_failures = 0usize;
    let mut transport_failures = 0usize;
    // u02 降级保全：最后一次成功解析的 verdict 的 problems——任一降级出口
    // 把它们逐条转 findings（「降级前评审已提出」不再被吞）。
    let mut last_parsed_problems: Vec<ReviewProblem> = Vec::new();
    // u03 评审输入补全（on 臂）：每条提名的定义原文逐字候选词块——常识/
    // 缺失行的 term 照抄有源；off 臂恒空串（基线逐字节）。
    let words_block = provenance_candidates_block(batch);
    loop {
        // 评审面渲染（ADR-0018 决定 1）：知识结构按设计不参与任何判定，
        // 不再进评审输入；带死因重试的每一轮同此。
        let mut user = format!(
            "{}\n\n【待审批次】\n{batch_json}{words_block}{candidates_block}{anchors_block}",
            context.render_for_review()
        );
        if fragments_on {
            user.push_str(&fragment_verdict::naming_list_block(naming_list));
        }
        // u04 翻案锁（有状态复审臂）：置于点名清单之后、重试段之前。
        user.push_str(&overturn_lock);
        if !feedback.is_empty() {
            let (face_note, discipline) = if feedback.starts_with("碎片裁决不可用") {
                (
                    "碎片裁决机械校验未过",
                    "【重试纪律】逐条补齐被点名的片段处置（漏的补 fragments 行、判名词的配 problems 指名）；\
                     problems/reuse/findings 等其余裁决保持稳定，重新输出完整结论 JSON。",
                )
            } else if feedback.starts_with("【评审调用失败重试】") {
                // u02 传输类独立臂：没有回包可修正——给「完整重评」出口。
                (
                    "评审调用失败（传输类，无回包）",
                    "【重试纪律】上一轮没有收到任何回包，不存在可修正的违约处——请完整重新评审本批\
                     （挂号表、碎片裁决、problems/reuse/findings 全部重新给出），重新输出完整结论 JSON。",
                )
            } else if feedback.starts_with("【评审缺席重试】") {
                (
                    "评审回包不可用（违约或调用失败）",
                    "【重试纪律】修正上一轮回包的违约处（对照死因逐条修复），\
                     problems/reuse/findings 等其余裁决保持稳定，重新输出完整结论 JSON。",
                )
            } else {
                (
                    "挂号表机械校验未过",
                    "【重试纪律】逐条修正被点名的挂号表行（缺行补行、错出处改出处）；\
                     problems/reuse/findings 等其余裁决保持稳定，重新输出完整结论 JSON。",
                )
            };
            user.push_str(&format!(
                "\n\n【上一轮评审结论不可用——{face_note}，恰一次带死因重试】\n{feedback}\n{discipline}"
            ));
        }
        // JSON 接缝 + thinking ON（g4：全部生成面统一）。
        let system = concept_review_system();
        let raw = match crate::generation::complete_json_coach(
            completer,
            model_override,
            "growth_review",
            &system,
            &user,
            crate::generation::CONCEPT_REVIEW_MAX_TOKENS,
            None,
        )
        .await
        {
            Ok(raw) => raw,
            // 评审调用传输失败（r01；u02 分账）：不再静默放行——传输额度
            // 恰一次带独立话术重试（超时没有回包，「修正违约处」句不可指
            // 望），不占契约违约的那一次；传输额度用尽才降级并标 degraded。
            Err(error) => {
                let death = format!("评审调用失败：{error}");
                transport_failures += 1;
                if transport_failures < max_transport_attempts {
                    feedback = format!(
                        "【评审调用失败重试】上一轮评审调用失败（{error}），没有收到回包——请完整重新评审本批"
                    );
                    // rs4：重发前退避（瞬时传输故障窗口秒级重叠，0s 重发大
                    // 概率撞同一故障）。只挂传输臂；契约违约臂有回包，不加。
                    tokio::time::sleep(REVIEW_TRANSPORT_RETRY_BACKOFF).await;
                    continue;
                }
                tracing::warn!(
                    death = %death,
                    "concept review call failed twice (transport budget) — degrading to PASS"
                );
                return review_unavailable_outcome(&death, readout, frag_readout, &last_parsed_problems);
            }
        };
        // 评审自身不可用（调用失败或违约）→ 保守放行（语义不变：评审不阻断
        // 结构合法的批次；reuse 随之丢失 = 退化现状）——回包违约走契约额度
        // 恰一次带死因重试，仍败才降级并留痕标信号。
        let Ok(value) = crate::generation::parse_json_object::<serde_json::Value>(&raw) else {
            tracing::warn!(
                raw_head = %raw.chars().take(400).collect::<String>(),
                "concept review reply is not a single JSON object — degrading to PASS"
            );
            let death = "评审回包不是单个 JSON 对象".to_owned();
            contract_failures += 1;
            if contract_failures < max_attempts {
                feedback = format!("【评审缺席重试】{death}");
                continue;
            }
            return review_unavailable_outcome(&death, readout, frag_readout, &last_parsed_problems);
        };
        let violations: Vec<String> = growth_contract::validate_review(&value)
            .into_iter()
            .filter(|violation| !violation.warning)
            .map(|violation| format!("{}：{}", violation.code, violation.message))
            .collect();
        if !violations.is_empty() {
            let death = format!("评审回包违约：{}", violations.join("；"));
            tracing::warn!(
                raw_head = %raw.chars().take(400).collect::<String>(),
                death = %death,
                "concept review reply violated its contract — degrading to PASS"
            );
            contract_failures += 1;
            if contract_failures < max_attempts {
                feedback = format!("【评审缺席重试】{death}");
                continue;
            }
            return review_unavailable_outcome(&death, readout, frag_readout, &last_parsed_problems);
        }
        let mut verdict = match serde_json::from_value::<Verdict>(value) {
            Ok(verdict) => {
                // u02 降级保全的事实源：最后一次成功解析的 verdict 的
                // problems——后续任一降级出口把它们转 findings 留痕。
                last_parsed_problems = verdict.problems.clone();
                verdict
            }
            Err(error) => {
                if !provenance_on && !fragments_on {
                    tracing::warn!(
                        error = %error,
                        "concept review reply shape drifted — degrading to PASS"
                    );
                    let death = format!("评审回包形状漂移（结论不可解析）：{error}");
                    contract_failures += 1;
                    if contract_failures < max_attempts {
                        feedback = format!("【评审缺席重试】{death}");
                        continue;
                    }
                    return review_unavailable_outcome(&death, readout, frag_readout, &last_parsed_problems);
                }
                // 词表外 source/verdict 等形状缺陷 = 机械校验看不到的表伪形
                // 态，与行伪同路：恰一次带死因重试（learnhub「结论不可解析」
                // 同款）。死因前缀按存活面归属（挂号表优先，m3 原文保留）。
                if provenance_on {
                    readout.invalid += 1;
                }
                let death = if provenance_on {
                    format!("挂号表不可用：结论不可解析（表形状缺陷）：{error}")
                } else {
                    format!("碎片裁决不可用：结论不可解析（形状缺陷）：{error}")
                };
                contract_failures += 1;
                if contract_failures < max_attempts {
                    if provenance_on {
                        readout.retried = 1;
                    }
                    feedback = death;
                    tracing::warn!("review table shape unparseable — retrying the review once");
                    continue;
                }
                tracing::warn!(death = %death, "review tables unusable twice — degraded pass");
                if provenance_on {
                    readout.degraded = true;
                } else {
                    frag_readout.degraded = true;
                }
                return degraded_outcome(&death, readout, frag_readout, &last_parsed_problems);
            }
        };
        if !provenance_on && !fragments_on {
            return verdict_outcome(verdict, readout, frag_readout, Vec::new(), Vec::new());
        }
        // 挂号表机械核对（m3；原文路径保留）。f1（A1）：放行域 = 批内提名
        // ∪（机械锚 ∪ 核验通过的 reuse 裁决锚）——锚集在响应后拼定。
        // rs2：常识行撞名池的机械归一随校验就地改判，改判行转 findings 留痕
        // （node="批"，不挡门），随结论走既有 j09 通道。
        let mut normalization_findings = Vec::new();
        if provenance_on {
            let mut anchors = gate.external_anchors_mech.clone();
            anchors.extend(verify_reuse_rulings(&verdict.reuse, gate));
            match provenance::validate_term_provenance_domain(
                &mut verdict.term_provenance,
                verdict.verdict == "pass",
                batch,
                domain,
                &anchors,
                stage1_mode,
                void_circular,
            ) {
                Ok(outcome) => {
                    readout.rows = outcome.rows;
                    readout.external_hits = outcome.external_hits;
                    readout.normalized = outcome.normalized.len();
                    readout.declared_rows = outcome.declared_rows;
                    readout.registry_only_refs = outcome.registry_only_refs;
                    readout.direct_violations = outcome.direct_violations;
                    readout.sibling_self_taught = outcome.sibling_self_taught;
                    readout.voided_circular = outcome.voided.len();
                    normalization_findings =
                        provenance::normalization_findings(&outcome.normalized, batch);
                    // sf13 R-d：被作废行逐条留痕（field = provenance_voided，
                    // 独立机器名；与 rs2 归一 findings 同缝走 j09 通道）。
                    normalization_findings.extend(provenance::voided_findings(&outcome.voided));
                    // sf13 R-b：校验签名删不了行——被作废行由调用方按回传的
                    // 下标过滤，表里只剩有效行（行级作废后表已被接受，作废行
                    // 不再属于结论的一部分）。
                    if !outcome.voided.is_empty() {
                        let voided_indices: std::collections::HashSet<usize> =
                            outcome.voided.iter().map(|row| row.index).collect();
                        let mut index = 0usize;
                        verdict.term_provenance.retain(|_| {
                            let keep = !voided_indices.contains(&index);
                            index += 1;
                            keep
                        });
                    }
                    // sf16 R-a：缺失行（挂号表自认无出处）逐条留痕（field =
                    // missing-row）——自认缺失却放行 = 机械校验 Err，所以缺失
                    // 行只在打回轮出现，随被拒批丢弃前在此落账（与 rs2 归一
                    // findings 同缝走 j09 通道）。取行级作废（sf13）过滤后的
                    // 存活行：被作废行已从表里移除，不会变成欠账。
                    normalization_findings.extend(provenance::missing_row_findings(
                        &verdict.term_provenance,
                        batch,
                    ));
                    // Stage 1 报告模式：直出/同节点/在册未教留痕不挡门
                    // （pg0 实测直出 63.2%，等提示词校准后再翻 enforce）。
                    for message in &outcome.report_only {
                        normalization_findings.push(ReviewFinding {
                            node: "批".into(),
                            field: "term_provenance".into(),
                            issue: format!("出处门 Stage 1 报告模式：{message}"),
                            advice: "留痕不挡门；按直接出处/同节点规则改写 term 与 ref，或改报缺失"
                                .into(),
                        });
                    }
                }
                Err(reason) => {
                    readout.invalid += 1;
                    let death = format!("挂号表不可用:{reason}");
                    contract_failures += 1;
                    if contract_failures < max_attempts {
                        readout.retried = 1;
                        feedback = death;
                        tracing::warn!(
                            reason = %reason,
                            "provenance validation failed — retrying the review once with the death cause"
                        );
                        continue;
                    }
                    tracing::warn!(death = %death, "provenance table unusable twice — degraded pass");
                    readout.degraded = true;
                    return degraded_outcome(&death, readout, frag_readout, &last_parsed_problems);
                }
            }
        }
        // 碎片裁决机械核对（m9 补接；独立清单独立校验，与挂号表并行）。
        if fragments_on {
            match fragment_verdict::validate_fragments(
                &verdict.fragments,
                verdict.verdict == "pass",
                &verdict.problems,
                naming_list,
                batch,
            ) {
                Err(reason) => {
                    let death = format!("碎片裁决不可用:{reason}");
                    contract_failures += 1;
                    if contract_failures < max_attempts {
                        feedback = death;
                        tracing::warn!(
                            reason = %reason,
                            "fragment validation failed — retrying the review once with the death cause"
                        );
                        continue;
                    }
                    tracing::warn!(death = %death, "fragment verdicts unusable twice — degraded pass");
                    frag_readout.degraded = true;
                    return degraded_outcome(&death, readout, frag_readout, &last_parsed_problems);
                }
                Ok(unhandled) => {
                    // p01 清单瘦身：读数 fragments 口径 = 合并渲染后行数
                    // （机械派生待裁决词数；rows 口径不变——响应行数）。
                    frag_readout.fragments = fragment_verdict::merged_row_count(naming_list);
                    frag_readout.rows = verdict.fragments.len();
                    frag_readout.unhandled = unhandled.len();
                    // sf19 R-a：三值分布随被接受结论的裁决行落桶（和 = rows），
                    // 分源计数随机械清单跨源全行落桶（和 = 清单行数）。
                    frag_readout.verdicts =
                        fragment_verdict::FragmentVerdictCounts::of_rows(&verdict.fragments);
                    frag_readout.by_source =
                        fragment_verdict::FragmentSourceCounts::of_naming(naming_list);
                    // 未处置分流（learnhub L1/L3 同款）：enforce on = 合成打
                    // 回问题（L1 级门失败，走既有重裁回路）；off（v1 缺省）
                    // = report-only 降 findings（j09 通道 → k02 水位消费）。
                    let (extra_problems, fragment_findings) = if enforce_on {
                        (fragment_verdict::unhandled_problems(&unhandled), Vec::new())
                    } else {
                        (Vec::new(), fragment_verdict::unhandled_findings(&unhandled))
                    };
                    // rs2：归一 findings 在前（机械裁决事实），碎片 report-only
                    // 在后——两路 extra 同批透出，不改 problems 判定。
                    let mut extra_findings = normalization_findings;
                    extra_findings.extend(fragment_findings);
                    return verdict_outcome(verdict, readout, frag_readout, extra_problems, extra_findings);
                }
            }
        }
        return verdict_outcome(verdict, readout, frag_readout, Vec::new(), normalization_findings);
    }
    unreachable!("review attempts loop always returns inside the body")
}

// ── rs5 R-b 病历回放缝（smoke review-replay 臂专用公开面）─────────────────

/// 回放评审的挂号表机械读数（rs5 修复 C：命名结构替代匿名
/// `(usize, usize, usize, bool)` 四元组——字段名即语义，臂 readout 消费点
/// 不再靠位置猜）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayProvenanceReadout {
    /// 被接受的结论携带的挂号表行数。
    pub rows: usize,
    /// 机械校验判「结论不可用」的次数（含表缺失/行伪/表键解析失败）。
    pub invalid: usize,
    /// 带死因重试评审的次数（0 或 1——恰一次）。
    pub retried: usize,
    /// 重试仍败 → Degraded 保守放行。
    pub degraded: bool,
}

/// 回放评审的碎片裁决机械读数（rs5 修复 C：命名结构替代匿名四元组）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayFragmentReadout {
    /// 机械派生待裁决词数（合并渲染口径去重保序，与 `merged_row_count`
    /// 同源——[`fragment_verdict::merged_unique_terms`] 单源）。
    pub fragments: usize,
    /// 被接受的结论携带的裁决行数。
    pub rows: usize,
    /// 未处置片段数（report-only 降 findings / enforce 合成打回）。
    pub unhandled: usize,
    /// 「名词却放行」类自相矛盾两连败 → Degraded 保守放行。
    pub degraded: bool,
    /// 三值裁决分布（sf19 R-a，扁平字段跨 crate 投影）：被接受结论的裁决行
    /// 按裁决词计数（noise + noun + out_of_scope = rows）。
    pub noise: usize,
    pub noun: usize,
    pub out_of_scope: usize,
    /// 点名清单分源计数（sf19 R-a，扁平字段跨 crate 投影）：机械清单跨源
    /// 全行按来源落桶（和 = 清单行数）。
    pub by_definition: usize,
    pub by_node_title: usize,
    pub by_intent: usize,
    pub by_scope: usize,
}

/// 一次回放评审的公开投影（[`replay_concept_review`] 的返回面）：方向判定
/// 只看 problems/degraded 两字段，机械读数随行透出——臂 readout 与夹具机械
/// 面单测（Scripted 注入）共用这个形状，不回传 crate 内私有类型
/// （`ReviewOutcome`/`NameFragment` 均为 `pub(crate)`）。
#[derive(Debug, Clone)]
pub struct ReplayReviewVerdict {
    /// problems 的 issue 原文（reject 方向读数面：非空 = 打回）。
    pub problems: Vec<String>,
    /// findings 的 issue 原文（留痕读数面：评审缺席/归一/未处置片段）。
    pub findings: Vec<String>,
    /// 评审缺席降级信号（r01）：true = 本跑无有效评审结论（不计方向命中）。
    pub degraded: bool,
    /// 机械派生的点名清单词（term 原文，合并渲染口径去重保序）：夹具机械
    /// 面断言（reject 夹具必含折叠名词、pass 夹具必须干净）与臂读数共用。
    pub naming_terms: Vec<String>,
    /// 挂号表机械校验读数。
    pub provenance: ReplayProvenanceReadout,
    /// 碎片裁决机械读数。
    pub fragments: ReplayFragmentReadout,
}

/// 录制批过真实评审的单缝回放（rs5 R-b）：[`concept_review`] 的公开薄封装
/// ——评审语义零分叉（同函数/同开关/同机械核/同重试预算/同超时），点名清
/// 单在此按生产同源派生（调用方装配的已知面 ∪ 仓库级基础用语；课程层快照
/// 缺席 = 空课程词表，豁免面仅剩 base）。零 DB 依赖：登记表/已教账快照由
/// 调用方折进 `known_names`（小写折叠，与生产 `provenance_pool` 同一投影
/// 面；生产里 [`GateOutcome::provenance_pool`] 的装配单源在 gate_batch）。
pub async fn replay_concept_review(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    batch: &ProposedBatch,
    context: &CoachContext,
    known_names: &[String],
) -> Result<ReplayReviewVerdict, nomifun_common::AppError> {
    let base = lexicon::parse_base().map_err(nomifun_common::AppError::Internal)?;
    let course_lexicon = lexicon::course_lexicon_from_snapshot(None)
        .map_err(nomifun_common::AppError::Internal)?;
    let mut known: Vec<String> = known_names.to_vec();
    known.extend(lexicon::grounded_words(&base, &course_lexicon));
    // 课程语境词（u04 on 臂同缝）：目标文本切片进已知面——生产评审的已知面
    // 同款（derive_naming_list 调用点 :3556 原样复用；off 臂函数自回空表）。
    known.extend(crate::service::course_context_terms(&context.goal, &context.goal));
    let naming = fragment_verdict::derive_naming_list(batch, &known, &course_lexicon);
    // 点名清单读数（合并渲染口径去重保序）与生产 `merged_row_count` 同源：
    // 同词跨源只记一词——臂读数与夹具机械面断言都按词看（rs5 修复 F③：
    // unique 词保序口径与 `merged_row_count` 共用单源实现，两处同口径由
    // [`fragment_verdict::merged_unique_terms`] 保证）。
    let naming_terms: Vec<String> = fragment_verdict::merged_unique_terms(&naming)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let outcome = concept_review(
        completer,
        model_override,
        batch,
        context,
        "",
        &known,
        &naming,
        crate::lexicon_enforce_enabled(),
        &GateOutcome::default(),
        "",
    )
    .await;
    Ok(ReplayReviewVerdict {
        problems: outcome
            .problems
            .into_iter()
            .map(|problem| problem.issue)
            .collect(),
        findings: outcome
            .findings
            .into_iter()
            .map(|finding| finding.issue)
            .collect(),
        degraded: outcome.degraded,
        naming_terms,
        provenance: ReplayProvenanceReadout {
            rows: outcome.provenance.rows,
            invalid: outcome.provenance.invalid,
            retried: outcome.provenance.retried,
            degraded: outcome.provenance.degraded,
        },
        fragments: ReplayFragmentReadout {
            fragments: outcome.fragments.fragments,
            rows: outcome.fragments.rows,
            unhandled: outcome.fragments.unhandled,
            degraded: outcome.fragments.degraded,
            noise: outcome.fragments.verdicts.noise,
            noun: outcome.fragments.verdicts.noun,
            out_of_scope: outcome.fragments.verdicts.out_of_scope,
            by_definition: outcome.fragments.by_source.definition,
            by_node_title: outcome.fragments.by_source.node_title,
            by_intent: outcome.fragments.by_source.intent,
            by_scope: outcome.fragments.by_source.scope,
        },
    })
}

// ── T1 档案重放缝（smoke review-replay --replay-archive 臂专用公开面）──────────
//
// 与上面 [`replay_concept_review`] 的分工：那一条是「臂内装配上下文 → 走完整
// 评审」（渲染 user、机械核、带死因重试、降级），量的是模型 + 机器的合成结论；
// 这一条是观测实验——把真机留档里**当时评审实际收到的 user 原文**原样重发，
// 只读模型写出来的原始结论。两条互不替代。

/// 档案重放一次评审调用的原始读数：只读回包里评审契约的字段，不做任何处置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayRawReview {
    /// 回包 `verdict` 字段的原文（缺席或不是字符串 = 空串）——不归一大小写、
    /// 不折算：是不是 reject/pass 由读数面按原文判。
    pub verdict: String,
    /// `problems` 数组行数（缺席或不是数组 = 0）。
    pub problems: usize,
}

/// 档案重放的回包读数。传输失败（超时/网关/流中断）没有回包，走 `Err`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayRawReply {
    /// 回包是单个合法 JSON 对象。
    Verdict(ReplayRawReview),
    /// 回包不是单个合法 JSON 对象（呓语/截断）——读不出结论，不等于放行。
    Unparsed,
}

/// 录制评审输入的原样重发（T1 实验用）：`raw_user` 逐字节作为 user 发出，
/// **不渲染、不装配**（【待审批次】、点名清单、候选集等全部取自档案原文）；
/// system 不取档案，由 `concept_review_system()` 按**当前进程的开关**生成。
/// 不跑机械校验、不重试、不降级——回包按评审契约读出原始结论就返回：校验
/// 与重试会把「模型的判断」和「机器的处置」混在一起。
pub async fn replay_review_with_raw_user(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    raw_user: &str,
) -> Result<ReplayRawReply, nomifun_common::AppError> {
    // system 按调用时刻的开关现取（与 `concept_review` 循环内每轮现取同款）；
    // 调用面同评审主路：json 缝 + thinking、同一输出上限与超时。
    let system = concept_review_system();
    let raw = crate::generation::complete_json_coach(
        completer,
        model_override,
        "growth_review",
        &system,
        raw_user,
        crate::generation::CONCEPT_REVIEW_MAX_TOKENS,
        None,
    )
    .await?;
    Ok(read_raw_review_reply(&raw))
}

/// 探针回放缝的通道（sf24）：决定正式 system 提示词取哪一份、输出上限用哪
/// 一个——Coach = 教练（起草 / 重裁同一份 system），Review = 概念评审。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawCallChannel {
    Coach,
    Review,
}

impl RawCallChannel {
    /// 该通道**正式 system 提示词**生成时读取的进程开关（环境变量名），探针
    /// 读数的回印面。清单与 [`coach_system`] / [`coach_system_for`] /
    /// [`concept_review_system`] 实际读的开关一一对应：正式提示词新读一个
    /// 开关时同步加到这里，否则探针读数回印不到它。（ac6-1 注：教练通道的
    /// 基础语域臂还取决于课程行基础声明是否在场——那不是进程开关，回印面
    /// 只列 env；声明在场的探针请传 `system_override` 取精确臂。）
    pub fn system_switch_envs(self) -> &'static [&'static str] {
        match self {
            RawCallChannel::Coach => &[
                crate::switches::READY_TARGET_SWITCH_ENV,
                ANTI_LOOP_SWITCH_ENV,
                NO_REFERENCE_SWAP_SWITCH_ENV,
                BASIS_REGISTER_SWITCH_ENV,
                SCOPE_SELF_CONSISTENT_SWITCH_ENV,
            ],
            RawCallChannel::Review => &[
                REVIEW_PROVENANCE_SWITCH_ENV,
                REVIEW_V2_SWITCH_ENV,
                REVIEW_FRAGMENTS_SWITCH_ENV,
                REVIEW_CONTEXT_V2_SWITCH_ENV,
                NO_REFERENCE_SWAP_SWITCH_ENV,
            ],
        }
    }

    /// 该通道的输出上限（与生产调用点同一常量）。
    fn max_tokens(self) -> u32 {
        match self {
            RawCallChannel::Coach => crate::generation::COACH_MAX_TOKENS,
            RawCallChannel::Review => crate::generation::CONCEPT_REVIEW_MAX_TOKENS,
        }
    }
}

/// 录制输入的原样重发（sf24 探针 `learning-smoke prompt-replay` 的回放缝）：
/// `raw_user` 逐字节作为 user 发出，**不渲染、不装配**；system 取
/// `system_override`（给了就逐字节用），没给按通道取**当前进程开关**生成的
/// 正式提示词（Coach = [`coach_system`]，Review = [`concept_review_system`]）。
/// 只调一次、返回回包原文——不解析、不过机械门、不重试、不降级：校验与重试
/// 会把「模型写了什么」和「机器怎么处置」混在一起，探针只看前者。调用面与
/// [`replay_review_with_raw_user`] 同缝（json + thinking、同一超时）；输出
/// 上限 Coach 用 `COACH_MAX_TOKENS`、Review 用 `CONCEPT_REVIEW_MAX_TOKENS`。
pub async fn replay_raw_call(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    channel: RawCallChannel,
    system_override: Option<&str>,
    raw_user: &str,
) -> Result<String, nomifun_common::AppError> {
    let system = match system_override {
        Some(override_text) => override_text.to_owned(),
        // 没给覆盖：按通道取正式提示词——按调用时刻的开关现取（与生产循环
        // 内每轮现取同款）。
        None => match channel {
            RawCallChannel::Coach => coach_system(),
            RawCallChannel::Review => concept_review_system(),
        },
    };
    crate::generation::complete_json_coach(
        completer,
        model_override,
        match channel {
            RawCallChannel::Coach => "prompt_replay_coach",
            RawCallChannel::Review => "prompt_replay_review",
        },
        &system,
        raw_user,
        channel.max_tokens(),
        None,
    )
    .await
}

/// 回包 → 原始读数。**严格**解析：整份回包（去首尾空白）必须就是单个 JSON
/// 对象。评审主路的 `parse_json_object` 会容忍围栏与散文包裹、修转义与尾
/// 逗号、并给截断的回包补全括号——那些都是机器替模型补出来的结论，这里一
/// 律不补，读不出来如实记 [`ReplayRawReply::Unparsed`]。字段按名宽松读取
/// （不验词表、不验表契约）：违反契约的回包照样读出模型的原始 verdict。
fn read_raw_review_reply(raw: &str) -> ReplayRawReply {
    let Ok(serde_json::Value::Object(fields)) =
        serde_json::from_str::<serde_json::Value>(raw.trim())
    else {
        return ReplayRawReply::Unparsed;
    };
    let rows = |key: &str| {
        fields
            .get(key)
            .and_then(|value| value.as_array())
            .map_or(0, Vec::len)
    };
    ReplayRawReply::Verdict(ReplayRawReview {
        verdict: fields
            .get("verdict")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        problems: rows("problems"),
    })
}

// ── rs10 分块冻结探针缝（smoke staged-replay 臂专用公开面）────────────────
//
// 分块冻结（挂号表按提名分块 → 机械核 → 冻结接受行 → 只重裁被点名块 → 聚合
// 轮拿已核定表出 verdict）在动生产路径（rs11）之前先量三件事：守恒率 / 泄漏
// 率 / 成本。本节只提供探针侧的公开缝——分轮 system 装配与两件机械核的公开
// 薄封装；多轮编排本身落在 `nomifun-app` 的 smoke 臂里。生产评审路径
// （`concept_review` / `concept_review_system` / 9 份既有提示词常量 / 机械核
// 三件实现体）零改动：以下常量全部新增，既有常量一字不动。

/// 分轮评审判（rs10）：挂号表轮 / 碎片裁决轮 / 聚合轮——[`staged_review_system`]
/// 按判取段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagedReviewStage {
    /// 挂号表轮：只核对并输出被索取提名的 `term_provenance` 行。
    Table,
    /// 碎片裁决轮：只对被索取的点名片段逐条给 `fragments` 裁决行。
    Fragments,
    /// 聚合轮：输入是已核定表与裁决，只输出 verdict/problems/reuse/findings。
    Verdict,
}

/// 分轮评审的公共头（rs10）：多轮分块的角色框定 + 各轮通用的材料纪律——
/// 语义从 [`CONCEPT_REVIEW_HEAD`] 收窄（严格加法：既有常量一字不动）。
const STAGED_REVIEW_HEAD: &str = r#"你是一名概念评审员：本批评审改为多轮分块进行——挂号表轮、碎片裁决轮、聚合轮各司其职，每轮只产出自己被索取的块。结构门（机器，已通过）保证过：名字都能解析、每条 assumes 都被既往批次的已教账覆盖（同批兄弟的 teaches 与本批铸名不算供给）、批量与标题合法。你只查结构门查不了的概念面问题。

【分轮纪律（每一轮都适用）】
- 口径分层：【已教概念账】是跨课程全局账——学习者在其他课程学会的概念也在里面；【花名册】与【覆盖读数】是本课程口径。账非空而花名册为空是常态（老学习者开新课），不是材料矛盾，不要报。
- 事实以材料为准：【已教概念账】【花名册】与待批 JSON 里的 mints 是全部事实源——名单里有的就是有，没有的才是没有；不要凭印象断言「某概念没人教过」。
- 「简单」不等于常识——课程内的基础概念也要挂号；既像常识又像本课概念的两可词，按概念处理（要求挂号）。
"#;

/// 挂号表轮的契约段（rs10，探针候选文本）：语义从 [`CRITERION_ONE_V2`] 与
/// [`TABLE_OUTPUT_CONTRACT`] 收窄——只保留「逐词落行 + 行形状 + 五值出处 +
/// 自证禁令 + 缺失自认」的面，处置权（打回/放行）让渡给聚合轮。
const STAGED_TABLE_BODY: &str = r#"
【本轮：挂号表轮——本轮只输出被索取的块，禁止输出其它键】
- 本轮只核对并输出被索取块的 `term_provenance` 挂号表行，回包形状：{ "term_provenance": [ 行… ] }——禁止输出 verdict、problems、fragments、reuse、findings 等其它任何键。
- 逐块独立判定：每个被索取的提名各看各的定义与出处，与其它提名、其它块无关；不要因为别的块的判断改写本块的行。
- 逐词落行：把被索取提名的**定义**里引用或预设的领域名词逐个一行。出处核对四入口：①已教/已会声明（已教账里的正名或别名）、②本节点 teaches（本节点自教）、③本节点 assumes、④课程外通用常识；四处皆无 = 如实报「缺失」——缺失是合法的自认通道，处置交给聚合轮，绝不要把查无出处的缺口洗成常识。
- 每行形状：{ "concept": "提名名", "term": "该提名定义里引用或预设的领域名词", "source": "已教|已会声明|自教|常识|缺失", "ref": "出处概念名" }；常识/缺失行不写 ref。
- 自查首项：自教行 ref ≠ 本行 concept——自己不能证明自己：`{ "concept": "X", "term": "T", "source": "自教", "ref": "X" }` 恒无效。
- 报**已教/已会声明**：ref 必填，逐字照抄**已教账/已会声明**的正名或别名——**登记表在册不等于已教**；ref 写了本批铸名或提名的名字 = 无效（本批产出不是已教出处）。
- 报**自教**：ref 必填，逐字照抄**教本行 concept 的节点自己的 teaches** 里的概念名；多节点教同一概念取交集；**批内兄弟不供给**。
- **直接出处（已教/已会声明/自教行）**：term 必须等于 ref 本身或其活跃别名——父概念/整体/描述短语不算直接出处。
- 报**常识**：term 是课程外、无需教学的通用背景词，不写 ref；常识/缺失行的 term 必须逐字取自该提名定义原文（可带尾随括注）。
"#;

/// 碎片裁决轮的契约段（rs10，探针候选文本）：语义从 [`FRAGMENT_OUTPUT_CONTRACT`]
/// 收窄——保留行形状、三值裁决词表、「判名词必配 problems 指名」的机械核配对
/// 约束与范围外边界来源约束；修法菜单照录（与 [`FRAGMENT_FIX_MENU_BASELINE`]
/// 同文，机械核 `check_out_of_scope_row` 的三件面照在）。
const STAGED_FRAGMENTS_BODY: &str = r#"
【本轮：碎片裁决轮——本轮只输出被索取的块，禁止输出其它键】
- 本轮只对被索取的片段逐条裁决，回包形状：{ "fragments": [ 行… ], "problems": [ 仅当裁了名词 ] }——禁止输出 verdict、term_provenance、reuse、findings 等其它任何键。
- 逐块独立判定：每个片段各看各的出处与声明，与其它片段、其它块无关；不要因为别的片段的裁决改写本片段的结论。
- 每行形状：{ "term": "片段原文", "verdict": "噪声|名词|范围外", "source": "definition|node_title|intent|scope", "note": "一句话依据" }。term 与清单逐字对照（子串互含也算处置）。
- 裁**噪声**：切词碎片或元语言组合，放行；note 写一句依据。「像名词」但拿不准的，按名词处理。
- 裁**名词**：像样的领域名词却无出处——必须**同时在 problems 里指名该片段**（issue 写清缺的是什么），否则本轮结论无效。修法限三选一：并入本批某提名定义改写绕开 / 并入某节点 teaches 挂号自教 / 课程用语表增词提案（写进 findings，勿自行改登记表）。
- 裁**范围外**：该片段是某节点 intent/scope 声明里的边界提及（「不教 X」「X 留待后续」类否定边界）或本批教出可指认的正向声明——诚实写边界、正向声明教什么不打回。范围外行必须引 [intent] 或 [scope] 来源、且 term 逐字命中对应字段原文；显示名/定义里的正向用词不构成边界声明，不得判范围外。「为后续…」的路线图提及判噪声。
- problems 行形状：{ "node": "节点标题或空串", "field": "teaches|assumes|mints|title|difficulty", "issue": "问题是什么，指名具体概念", "advice": "一条可执行的修复提示" }。
"#;

/// 聚合轮的契约段（rs10，探针候选文本）：语义从 [`CONCEPT_REVIEW_TAIL`] 收窄
/// ——判据②③④ + 复用裁决 + findings 通道 + 输出契约，叠加冻结纪律（已核定
/// 行是机器核过的事实：不得改写、不得洗成常识、不重新输出两表）。
const STAGED_VERDICT_BODY: &str = r#"
【本轮：聚合轮——本轮只输出被索取的块，禁止输出其它键】
- 输入中的【已核定挂号表】与【已核定碎片裁决】是机器核过的事实：**不得改写、不得重新找出处、不得把已核定的出处洗成常识**；挂号表与碎片裁决本轮不重做、不重新输出。回包形状：{ "verdict": "pass|reject", "problems": […], "reuse": […], "findings": […] }——verdict 必填，其余为可省数组；禁止输出 term_provenance、fragments 键。
- 前提足够：把「已教账 ∪ 节点声明的 assumes」当作学习者此刻已知的全部（本批 teaches 不算——同批互不依赖），逐节点问：凭这些，学得了这条节点的内容吗？内容真实依赖、却既无出处也未声明的对象/方法/记号 = 跳步——打回并指名缺的是哪一个。**禁则：批内兄弟节点教出的概念不算已教，不得以「批内兄弟会教」为由建议任何节点挂 assumes**。
- 命名与内涵一致：铸名的定义说的就是名字所指的东西；同一概念用了两个不同名字（应复用既有名）时，**不要打回**——写进 reuse 数组；只有重叠对象在材料里没有任何 concept_id 可指时才打回。
- 难度诚实：节点申报的 difficulty 与内容实际相符——形式化/证明类内容不得压 1-2 档；内容过载可附拆分建议。
- 已核定挂号表里报「缺失」的行是机器核过的自认缺口：如该缺口构成打回硬伤，在 problems 里指名该名词；不要当无缺口放行，也不要改写它的出处。
- 复用裁决（每条提名必裁）：候选缺席 = 登记表无近邻，直接裁新铸。裁复用 = 写进 reuse 数组（{ "name": "<提名名>", "concept_id": "<登记表概念 id>" }）；concept_id 必须是评审材料里出现过的真实 id，编造即违约。new_aliases 提名的语义就是「既有概念的新名字」——必须裁复用。
- findings：数据缺陷观察（不打回，只留痕）写进 findings 数组（{ "node": "", "field": "", "issue": "", "advice": "" }）；没有观察就不写这个键。
- 问题按严重度降序，至多 8 条；每条都必须是你能从材料确认的硬伤；一条硬伤都没有就 pass，绝不为了「显得尽责」凑问题。只输出 JSON，不要任何解释。
"#;

/// 分轮 system 装配（rs10）：`STAGED_REVIEW_HEAD` + 按判取的契约段 + 索取块
/// 清单（Table = 提名名；Fragments = 被点名片段；Verdict = 无块清单——聚合
/// 轮的输入在 user 侧）。`blocks` 只进 system 的索取面，被索取块的实际材料
/// 由探针在 user 侧携带（`u0` 本就含全批）。
pub fn staged_review_system(stage: StagedReviewStage, blocks: &[&str]) -> String {
    let body = match stage {
        StagedReviewStage::Table => STAGED_TABLE_BODY,
        StagedReviewStage::Fragments => STAGED_FRAGMENTS_BODY,
        StagedReviewStage::Verdict => STAGED_VERDICT_BODY,
    };
    let mut out = format!("{STAGED_REVIEW_HEAD}{body}");
    if !blocks.is_empty() {
        let list = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| format!("{}. {block}", index + 1))
            .collect::<Vec<_>>()
            .join("\n");
        out.push_str(&format!("\n\n【本轮索取的块】\n{list}"));
    }
    out
}

/// 一次挂号表机械核的探针读数（rs10）：`accepted` = 被机械核接受（可冻结）
/// 的行下标（行级作废的循环自证/自落行除外——sf13）；`violations` = 死因
/// （格式对齐生产「挂号表不可用:…」），非空 = 整表否决、无冻结行。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProvenanceCheck {
    pub accepted: Vec<usize>,
    pub violations: Vec<String>,
}

/// 一次碎片机械核的探针读数（rs10）：`accepted` = 被接受的裁决行下标（Ok =
/// 全部；Err = 空）；`unhandled` = 未处置片段词（如实上报不洗）；`violations`
/// = 死因（格式对齐生产「碎片裁决不可用:…」）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FragmentsCheck {
    pub accepted: Vec<usize>,
    pub unhandled: Vec<String>,
    pub violations: Vec<String>,
}

/// 点名清单 JSON 行（rs10 探针输入形状）：`source` 复用
/// [`fragment_verdict::FragmentSource`] 的既有 serde 词表（definition/
/// node_title/intent/scope），不另立一套。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct StagedNamingRow {
    pub(crate) term: String,
    pub(crate) source: fragment_verdict::FragmentSource,
}

/// 探针回包 → 顶层键的 JSON 数组（rs10）：接受裸数组与 `{key: [...]}` 对象
/// 两种形状（分轮契约只要索取块；裸数组是宽容面）。其余形状如实报错——探
/// 针只给「围栏缺失」级的宽容，机器替模型补结论的宽容不复制。
fn staged_top_level_array(raw: &str, key: &str) -> Result<Vec<serde_json::Value>, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|error| error.to_string())?;
    match value {
        serde_json::Value::Array(array) => Ok(array),
        serde_json::Value::Object(map) => match map.get(key) {
            Some(serde_json::Value::Array(array)) => Ok(array.clone()),
            _ => Err(format!("缺 {key} 数组")),
        },
        _ => Err("不是 JSON 数组或对象".into()),
    }
}

/// 挂号表机械核的公开薄封装（rs10）：[`provenance::validate_term_provenance_domain`]
/// 同款核对，域装配与 [`replay_concept_review`] 同源——`domain_known` 小写
/// 折叠进兼容构造（covered ∪ pool 同集）；执法档与行级作废开关按进程现取
/// （与生产每轮同缝）。`pass` 取 false（集料脚位）——分块探针的表轮没有
/// verdict 通道，「缺失」行是合法自认，裁决让渡聚合轮；`rows_json` 接受裸
/// 数组或 `{"term_provenance": [...]}`。
pub fn provenance_table_check(
    batch_json: &str,
    domain_known: &[String],
    rows_json: &str,
) -> ProvenanceCheck {
    let batch: ProposedBatch = match serde_json::from_str(batch_json) {
        Ok(batch) => batch,
        Err(error) => {
            return ProvenanceCheck {
                violations: vec![format!("挂号表不可用:批材料不可解析：{error}")],
                ..ProvenanceCheck::default()
            };
        }
    };
    let parse_rows = || -> Result<Vec<provenance::TermProvenance>, String> {
        let rows = staged_top_level_array(rows_json, "term_provenance")?;
        serde_json::from_value::<Vec<provenance::TermProvenance>>(serde_json::Value::Array(rows))
            .map_err(|error| error.to_string())
    };
    let mut rows = match parse_rows() {
        Ok(rows) => rows,
        Err(error) => {
            return ProvenanceCheck {
                violations: vec![format!("挂号表不可用：结论不可解析（表形状缺陷）：{error}")],
                ..ProvenanceCheck::default()
            };
        }
    };
    let known: HashSet<String> = domain_known
        .iter()
        .map(|name| name.trim().to_lowercase())
        .collect();
    let domain = provenance::ProvenanceDomain::from_known_names(&known);
    let mode = review_provenance_stage1_mode(!domain.covered.is_empty());
    let void_circular = crate::switches::provenance_void_circular_enabled();
    match provenance::validate_term_provenance_domain(
        &mut rows,
        false,
        &batch,
        &domain,
        &[],
        mode,
        void_circular,
    ) {
        Ok(outcome) => {
            let voided: HashSet<usize> = outcome.voided.iter().map(|row| row.index).collect();
            ProvenanceCheck {
                accepted: (0..rows.len()).filter(|index| !voided.contains(index)).collect(),
                violations: Vec::new(),
            }
        }
        Err(reason) => ProvenanceCheck {
            accepted: Vec::new(),
            violations: vec![format!("挂号表不可用:{reason}")],
        },
    }
}

/// 碎片机械核的公开薄封装（rs10）：[`fragment_verdict::validate_fragments`]
/// 同款核对。`naming_json` = 机械点名清单（[{term, source}]，source 复用既有
/// serde 词表）；`rows_json` = 碎片轮回包（{"fragments": […], "problems": […]}
/// 或裸裁决行数组，serde default 容旧键缺席）。碎片轮没有 verdict 通道：
/// `pass` 按 problems 为空派生（空 = 本轮无打回面 ≈ pass）——「判名词必配
/// problems 指名」的生产机械核配对约束原样生效。
pub fn fragments_check(naming_json: &str, rows_json: &str, batch_json: &str) -> FragmentsCheck {
    let batch: ProposedBatch = match serde_json::from_str(batch_json) {
        Ok(batch) => batch,
        Err(error) => {
            return FragmentsCheck {
                violations: vec![format!("碎片裁决不可用:批材料不可解析：{error}")],
                ..FragmentsCheck::default()
            };
        }
    };
    let naming: Vec<fragment_verdict::NameFragment> =
        match serde_json::from_str::<Vec<StagedNamingRow>>(naming_json.trim()) {
            Ok(rows) => rows
                .into_iter()
                .map(|row| fragment_verdict::NameFragment {
                    term: row.term,
                    source: row.source,
                })
                .collect(),
            Err(error) => {
                return FragmentsCheck {
                    violations: vec![format!("碎片裁决不可用:点名清单不可解析：{error}")],
                    ..FragmentsCheck::default()
                };
            }
        };
    let reply = || -> Result<(Vec<fragment_verdict::FragmentVerdict>, Vec<ReviewProblem>), String> {
        let value: serde_json::Value =
            serde_json::from_str(rows_json.trim()).map_err(|error| error.to_string())?;
        let (fragment_values, problem_values) = match value {
            serde_json::Value::Array(fragment_values) => (fragment_values, Vec::new()),
            serde_json::Value::Object(map) => {
                let fragment_values = match map.get("fragments") {
                    Some(serde_json::Value::Array(array)) => array.clone(),
                    Some(_) => return Err("fragments 不是数组".into()),
                    None => Vec::new(),
                };
                let problem_values = match map.get("problems") {
                    Some(serde_json::Value::Array(array)) => array.clone(),
                    Some(_) => return Err("problems 不是数组".into()),
                    None => Vec::new(),
                };
                (fragment_values, problem_values)
            }
            _ => return Err("不是 JSON 数组或对象".into()),
        };
        let fragments = serde_json::from_value::<Vec<fragment_verdict::FragmentVerdict>>(
            serde_json::Value::Array(fragment_values),
        )
        .map_err(|error| error.to_string())?;
        let problems = serde_json::from_value::<Vec<ReviewProblem>>(serde_json::Value::Array(
            problem_values,
        ))
        .map_err(|error| error.to_string())?;
        Ok((fragments, problems))
    };
    let (verdicts, problems) = match reply() {
        Ok(reply) => reply,
        Err(error) => {
            return FragmentsCheck {
                violations: vec![format!("碎片裁决不可用：结论不可解析（形状缺陷）：{error}")],
                ..FragmentsCheck::default()
            };
        }
    };
    let pass = problems.is_empty();
    match fragment_verdict::validate_fragments(&verdicts, pass, &problems, &naming, &batch) {
        Ok(unhandled) => FragmentsCheck {
            accepted: (0..verdicts.len()).collect(),
            unhandled: unhandled.into_iter().map(|frag| frag.term).collect(),
            violations: Vec::new(),
        },
        Err(reason) => FragmentsCheck {
            accepted: Vec::new(),
            unhandled: Vec::new(),
            violations: vec![format!("碎片裁决不可用:{reason}")],
        },
    }
}

/// Render the review problems for the redraft prompt.
pub fn format_review_problems(problems: &[ReviewProblem]) -> String {
    problems
        .iter()
        .map(|problem| {
            format!(
                "- [{field}] {node}: {issue}（建议：{advice}）",
                field = problem.field,
                node = problem.node,
                issue = problem.issue,
                advice = problem.advice,
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ── Ready-set (pure) ───────────────────────────────────────────────────────

/// 生长任务的后台输入包：课程、触发者、可选模型偏好，以及动作簿判据读数
/// （y04：触发源 + 触发时就绪存量；只服务终态留痕，不改变任何裁决）。
#[derive(Debug, Clone)]
pub struct GrowthRunner {
    pub course_id: nomifun_common::LearningCourseId,
    pub user_id: nomifun_common::UserId,
    pub model_override: Option<(nomifun_common::ProviderId, String)>,
    pub trigger: system_action::SystemActionTrigger,
    pub ready_count: usize,
}

impl GrowthRunner {
    pub fn model_override(&self) -> Option<(&nomifun_common::ProviderId, &str)> {
        self.model_override.as_ref().map(|(provider, model)| (provider, model.as_str()))
    }
}

/// One course node as the readiness predicate sees it.
#[derive(Debug, Clone)]
pub struct ReadyCandidate {
    pub lesson_id: String,
    pub title: String,
    /// assumes (concept_id, tier) resolved against the registry.
    pub assumes: Vec<(String, ConceptTier)>,
    /// True when the learner already satisfied the node (completed/skipped).
    pub satisfied: bool,
}

/// Fold the global concept web into the taught ledger: concept_id → highest
/// tier any lesson (in any course) teaches it at.
pub fn taught_ledger(
    teaches: impl IntoIterator<Item = (String, ConceptTier)>,
) -> ConceptCoverage {
    let mut ledger: ConceptCoverage = HashMap::new();
    for (concept_id, tier) in teaches {
        let entry = ledger.entry(concept_id).or_insert(tier);
        if tier > *entry {
            *entry = tier;
        }
    }
    ledger
}

/// The ready set: unsatisfied candidates whose every assumption is covered
/// by the (cross-course) taught ledger at the assumed tier or above.
/// Order follows the input (lesson position), which doubles as the
/// recommendation order.
pub fn ready_set(candidates: &[ReadyCandidate], ledger: &ConceptCoverage) -> Vec<String> {
    candidates
        .iter()
        .filter(|candidate| {
            !candidate.satisfied
                && candidate.assumes.iter().all(|(concept_id, tier)| {
                    ledger.get(concept_id).is_some_and(|taught| taught >= tier)
                })
        })
        .map(|candidate| candidate.lesson_id.clone())
        .collect()
}

// ── Behavior digest & coverage gauge (pure folds, ADR-0009 Amendment 1) ───

/// 行为摘要窗口：最近 7 个学习日或 10 个节点，双满足才收窗（learnhub
/// DIGEST_WINDOW 同款——窗口太小看不见趋势，太大稀释近期信号）。
pub const DIGEST_WINDOW_DAYS: usize = 7;
pub const DIGEST_WINDOW_NODES: usize = 10;

/// 折叠进行为摘要的一次作答（service 侧已联到课时并换算学习日）。
#[derive(Debug, Clone)]
pub struct DigestAttempt {
    pub lesson_id: String,
    /// 学习日（本地 02:00 翻日的 YYYYMMDD，与复习调度同口径）。
    pub day: i64,
    pub correct: bool,
}

/// 折叠进行为摘要的一次到期推进（真实保留率口径：auto/self 评分，
/// rating≥2 记成功、1 记失败）。
#[derive(Debug, Clone, Copy)]
pub struct DigestPush {
    pub day: i64,
    pub passed: bool,
}

/// 一条卡点节点：窗内答错集中 + 停滞天数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestBlocker {
    pub lesson_id: String,
    pub wrong_count: usize,
    /// 今天距最近一次答对（从未答对则距首次作答）的学习日数。
    pub stagnant_days: i64,
}

/// 正确率趋势：前后半窗各至少 2 次作答才出方向，否则样本不足。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AccuracyTrend {
    Up,
    Down,
    Flat,
    NotEnough,
}

/// 行为摘要折叠结果（service 渲染进教练上下文）。
#[derive(Debug, Clone, PartialEq)]
pub struct BehaviorDigest {
    pub window_days: usize,
    pub window_nodes: usize,
    /// 窗口超过 7 学习日（10 节点条款生效）。
    pub extended: bool,
    pub first_half: Option<(usize, f64)>,
    pub second_half: Option<(usize, f64)>,
    pub trend: AccuracyTrend,
    pub blockers: Vec<DigestBlocker>,
    pub retention: Option<(usize, usize)>,
}

impl BehaviorDigest {
    /// 渲染进教练上下文的文本；空窗返回空串（整块省略）。
    pub fn render(&self, lesson_titles: &HashMap<String, String>) -> String {
        if self.window_nodes == 0 {
            return String::new();
        }
        let mut lines = Vec::new();
        let window_note = if self.extended {
            format!(
                "窗口：最近 {} 个学习日 / {} 个节点（超出 7 日，双条款生效）",
                self.window_days, self.window_nodes
            )
        } else {
            format!("窗口：最近 {} 个学习日 / {} 个节点", self.window_days, self.window_nodes)
        };
        lines.push(window_note);
        match (self.first_half, self.second_half, self.trend) {
            (Some((n1, a1)), Some((n2, a2)), trend) => {
                let direction = match trend {
                    AccuracyTrend::Up => "上升",
                    AccuracyTrend::Down => "下降",
                    AccuracyTrend::Flat => "持平",
                    AccuracyTrend::NotEnough => "样本不足",
                };
                lines.push(format!(
                    "- 正确率趋势：{direction}（前半窗 {:.0}%，{} 题 → 后半窗 {:.0}%，{} 题）",
                    a1 * 100.0,
                    n1,
                    a2 * 100.0,
                    n2
                ));
            }
            _ => lines.push("- 正确率趋势：样本不足".to_owned()),
        }
        if self.blockers.is_empty() {
            lines.push("- 卡点节点：无".to_owned());
        } else {
            let items = self
                .blockers
                .iter()
                .map(|blocker| {
                    let title = lesson_titles
                        .get(&blocker.lesson_id)
                        .map(String::as_str)
                        .unwrap_or(&blocker.lesson_id);
                    format!(
                        "「{title}」停滞 {days} 天（窗内答错 {wrong} 次）",
                        days = blocker.stagnant_days,
                        wrong = blocker.wrong_count
                    )
                })
                .collect::<Vec<_>>()
                .join("、");
            lines.push(format!("- 卡点节点：{items}"));
        }
        match self.retention {
            Some((passes, fails)) if passes + fails > 0 => {
                let rate = passes as f64 / (passes + fails) as f64;
                lines.push(format!(
                    "- 真实保留率：{:.0}%（{} / {} 次到期推进）",
                    rate * 100.0,
                    passes,
                    passes + fails
                ));
            }
            _ => lines.push("- 真实保留率：窗口内无到期推进".to_owned()),
        }
        lines.join("\n")
    }
}

/// 折叠行为摘要。`stagnation_base` 给出每个课时「停滞从哪天起算」：
/// 最近一次答对的学习日，从未答对则首次作答日（service 侧全历史查询）。
/// `today` 是当前学习日。
pub fn fold_behavior_digest(
    attempts: &[DigestAttempt],
    pushes: &[DigestPush],
    today: i64,
    stagnation_base: &HashMap<String, i64>,
) -> BehaviorDigest {
    // 窗口：学习日降序累计，直到同时满足 7 日且 10 节（learnhub 双条款）。
    let mut days_desc: Vec<i64> = Vec::new();
    let mut nodes: HashSet<&str> = HashSet::new();
    let mut extended = false;
    let mut day_set: Vec<i64> = attempts.iter().map(|attempt| attempt.day).collect();
    day_set.sort_unstable();
    day_set.dedup();
    day_set.reverse();
    for &day in &day_set {
        days_desc.push(day);
        for attempt in attempts.iter().filter(|attempt| attempt.day == day) {
            nodes.insert(attempt.lesson_id.as_str());
        }
        if days_desc.len() >= DIGEST_WINDOW_DAYS && nodes.len() >= DIGEST_WINDOW_NODES {
            extended = days_desc.len() > DIGEST_WINDOW_DAYS;
            break;
        }
    }
    if days_desc.is_empty() {
        return BehaviorDigest {
            window_days: 0,
            window_nodes: 0,
            extended: false,
            first_half: None,
            second_half: None,
            trend: AccuracyTrend::NotEnough,
            blockers: Vec::new(),
            retention: None,
        };
    }
    let window: HashSet<i64> = days_desc.iter().copied().collect();
    let in_window: Vec<&DigestAttempt> = attempts
        .iter()
        .filter(|attempt| window.contains(&attempt.day))
        .collect();

    // 正确率趋势：按学习日升序对半分窗比较。
    let mut days_asc = days_desc.clone();
    days_asc.reverse();
    let half = days_asc.len() / 2;
    let (first_days, second_days) = days_asc.split_at(half);
    let half_accuracy = |days: &[i64]| {
        let picked: Vec<&DigestAttempt> = in_window
            .iter()
            .copied()
            .filter(|attempt| days.contains(&attempt.day))
            .collect();
        let total = picked.len();
        let correct = picked.iter().filter(|attempt| attempt.correct).count();
        (
            total,
            if total == 0 {
                0.0
            } else {
                correct as f64 / total as f64
            },
        )
    };
    let (first_half, second_half) = (half_accuracy(first_days), half_accuracy(second_days));
    let trend = match (first_half, second_half) {
        ((n1, a1), (n2, a2)) if n1 >= 2 && n2 >= 2 => {
            if a2 - a1 > 0.05 {
                AccuracyTrend::Up
            } else if a1 - a2 > 0.05 {
                AccuracyTrend::Down
            } else {
                AccuracyTrend::Flat
            }
        }
        _ => AccuracyTrend::NotEnough,
    };

    // 卡点节点：窗内答错计数 + 停滞天数，按错次降序取前 5。
    let mut wrong_by_lesson: HashMap<&str, usize> = HashMap::new();
    for attempt in &in_window {
        if !attempt.correct {
            *wrong_by_lesson.entry(attempt.lesson_id.as_str()).or_default() += 1;
        }
    }
    let mut blockers: Vec<DigestBlocker> = wrong_by_lesson
        .into_iter()
        .map(|(lesson_id, wrong_count)| DigestBlocker {
            lesson_id: lesson_id.to_owned(),
            wrong_count,
            stagnant_days: (today - stagnation_base.get(lesson_id).copied().unwrap_or(today)).max(0),
        })
        .collect();
    blockers.sort_by(|a, b| {
        b.wrong_count
            .cmp(&a.wrong_count)
            .then(b.stagnant_days.cmp(&a.stagnant_days))
            .then(a.lesson_id.cmp(&b.lesson_id))
    });
    blockers.truncate(5);

    // 真实保留率：窗内到期推进的通过占比。
    let pushes_in_window: Vec<&DigestPush> = pushes
        .iter()
        .filter(|push| window.contains(&push.day))
        .collect();
    let passes = pushes_in_window.iter().filter(|push| push.passed).count();
    let retention = if pushes_in_window.is_empty() {
        None
    } else {
        Some((passes, pushes_in_window.len() - passes))
    };

    BehaviorDigest {
        window_days: days_desc.len(),
        window_nodes: nodes.len(),
        extended,
        first_half: Some(first_half),
        second_half: Some(second_half),
        trend,
        blockers,
        retention,
    }
}

/// 覆盖读数（共用存量，ADR-0009 Amendment 1）：所有节点共用的
/// 「已学达标 / 已跳过 / 未达标」+ 概念档位足迹。纯展示徽章，永不作判定
/// （ADR-0010：终点裁决退役后它不再进任何门）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoverageReading {
    pub total: usize,
    pub met: usize,
    pub skipped: usize,
    /// 未达标节点的标题（渲染时截断）。
    pub pending_titles: Vec<String>,
    /// 课程已教概念的档位足迹（档位降序，只收非零档）。
    pub tier_footprint: Vec<(ConceptTier, usize)>,
}

/// 渲染覆盖读数；存量清空时给出「继续生长」的提示（纯展示徽章——它永不
/// 作判定，覆盖满格也不构成任何自动终态，ADR-0010）。
pub fn render_coverage_gauge(reading: &CoverageReading) -> String {
    let pending = reading.total.saturating_sub(reading.met + reading.skipped);
    let footprint = if reading.tier_footprint.is_empty() {
        "概念足迹 0 枚".to_owned()
    } else {
        let items = reading
            .tier_footprint
            .iter()
            .map(|(tier, count)| format!("{} {}", tier.as_str(), count))
            .collect::<Vec<_>>()
            .join(" / ");
        format!(
            "概念足迹 {} 枚（{items}）",
            reading.tier_footprint.iter().map(|(_, count)| count).sum::<usize>()
        )
    };
    if pending == 0 {
        return format!(
            "存量无待办（已学达标 {}、已跳过 {}；跳过≠学会；{footprint}）——考虑继续生长新节点，或以归档收尾课程。",
            reading.met, reading.skipped
        );
    }
    let pending_list = if reading.pending_titles.is_empty() {
        String::new()
    } else {
        let titles: Vec<String> = reading
            .pending_titles
            .iter()
            .take(8)
            .map(|title| format!("「{}」", title.trim()))
            .collect();
        let more = reading
            .pending_titles
            .len()
            .saturating_sub(8);
        if more > 0 {
            format!("未达标：{} 等 {more} 个", titles.join("、"))
        } else {
            format!("未达标：{}", titles.join("、"))
        }
    };
    format!(
        "存量 {total}：已学达标 {met}、已跳过 {skipped}、未达标 {pending}{list}｜{footprint}",
        total = reading.total,
        met = reading.met,
        skipped = reading.skipped,
        pending = pending,
        list = if pending_list.is_empty() {
            String::new()
        } else {
            format!("（{pending_list}）")
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reference(name: &str, tier: ConceptTier) -> ConceptRefInput {
        ConceptRefInput { name: name.to_owned(), tier }
    }

    fn node(title: &str, teaches: Vec<ConceptRefInput>, assumes: Vec<ConceptRefInput>) -> ProposedNode {
        ProposedNode {
            title: title.to_owned(),
            purpose: String::new(),
            intent: String::new(),
            scope: String::new(),
            est: Some(20),
            difficulty: None,
            teaches,
            assumes,
        }
    }

    fn batch_of(nodes: Vec<ProposedNode>) -> ProposedBatch {
        ProposedBatch { nodes, mints: Vec::new(), new_aliases: Vec::new(), note: String::new() }
    }

    /// 碎片点名清单一行（absorb-8 z02 四源扩面；缺省 definition 源——旧
    /// 测试的单源形态）。
    fn naming_frag(term: &str) -> fragment_verdict::NameFragment {
        fragment_verdict::NameFragment {
            term: term.to_owned(),
            source: fragment_verdict::FragmentSource::Definition,
        }
    }

    /// 带声明面两字段的节点（范围外端到端测试的对照域）。
    fn node_with_brief(title: &str, intent: &str, scope: &str) -> ProposedNode {
        ProposedNode {
            title: title.to_owned(),
            purpose: String::new(),
            intent: intent.to_owned(),
            scope: scope.to_owned(),
            est: Some(20),
            difficulty: None,
            teaches: Vec::new(),
            assumes: Vec::new(),
        }
    }

    // ── 复用命中锚集（f1）：gate 机械锚装配 ─────────────────────────────────

    /// f1（4.1）：gate 末尾的机械锚装配——auto_reusals 每条 → MintCollision、
    /// direct_host 命中 → DirectHost；同概念两源命中去重（撞池优先）；
    /// 宿主查无登记表条目（防御）跳过。
    #[test]
    fn external_anchor_assembly_covers_both_mechanical_sources() {
        let host_a = "01JHOSTAAAAAAAAAAAAAAAAAAAAAA".to_owned();
        let host_b = "01JHOSTBBBBBBBBBBBBBBBBBBBBBB".to_owned();
        let registry = vec![
            defnear::RegistryEntry {
                concept_id: host_a.clone(),
                canonical: "登记正名一".into(),
                definition: String::new(),
                active_aliases: Vec::new(),
            },
            defnear::RegistryEntry {
                concept_id: host_b.clone(),
                canonical: "登记正名二".into(),
                definition: String::new(),
                active_aliases: Vec::new(),
            },
        ];
        let mut auto_reusals = HashMap::new();
        auto_reusals.insert("撞名概念".to_owned(), host_a.clone());
        let batch = ProposedBatch {
            nodes: Vec::new(),
            mints: vec![
                ConceptMint {
                    canonical: "撞名概念".into(),
                    aliases: Vec::new(),
                    definition: String::new(),
                    source: None,
                },
                ConceptMint {
                    canonical: "新铸概念".into(),
                    aliases: Vec::new(),
                    definition: String::new(),
                    source: None,
                },
            ],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let nominations = vec![
            NominationPlan {
                name: "直定同义".into(),
                // 与撞池同宿主 → 概念层去重，撞池源优先。
                direct_host: Some(host_a.clone()),
                candidates: Vec::new(),
                evidence: Vec::new(),
            },
            NominationPlan {
                name: "直定另义".into(),
                direct_host: Some(host_b.clone()),
                candidates: Vec::new(),
                evidence: Vec::new(),
            },
            NominationPlan {
                name: "幽灵直定".into(),
                // 宿主不在登记表（防御面）→ 跳过。
                direct_host: Some("01JGHOSTXXXXXXXXXXXXXXXXXXXX".into()),
                candidates: Vec::new(),
                evidence: Vec::new(),
            },
        ];
        let anchors =
            assemble_external_anchors(&batch, &auto_reusals, &nominations, &registry);
        assert_eq!(
            anchors,
            vec![
                ExternalAnchor {
                    name: "撞名概念".into(),
                    concept_id: host_a.clone(),
                    canonical: "登记正名一".into(),
                    source: AnchorSource::MintCollision,
                },
                ExternalAnchor {
                    name: "直定另义".into(),
                    concept_id: host_b,
                    canonical: "登记正名二".into(),
                    source: AnchorSource::DirectHost,
                },
            ],
            "两源入集；同宿主去重（撞池优先）；幽灵宿主跳过"
        );
    }

    /// f1（4.2）：reuse 核验单源——name 不在批内 → 弃；concept_id 不在活跃
    /// 登记表（编造）→ 弃；候选集外但登记表合法 → 接受；其余 →
    /// ReviewReuse 锚（canonical 取登记表正名）。
    #[test]
    fn verify_reuse_rulings_drops_batch_foreign_and_fabricated_rulings() {
        let host = "01JHOSTAAAAAAAAAAAAAAAAAAAAAA";
        let other = "01JHOSTBBBBBBBBBBBBBBBBBBBBBB";
        let mut gate = GateOutcome::default();
        gate.nominations = vec![NominationPlan {
            name: "向量代数".into(),
            direct_host: None,
            candidates: vec![defnear::NeighborCandidate {
                concept_id: host.into(),
                canonical: "线性组合".into(),
                definition: "向量的标量倍加和".into(),
                reason: "r".into(),
            }],
            evidence: Vec::new(),
        }];
        gate.registry_concept_ids =
            [host.to_owned(), other.to_owned()].into_iter().collect();
        gate.mint_registry = vec![
            defnear::RegistryEntry {
                concept_id: host.into(),
                canonical: "线性组合".into(),
                definition: String::new(),
                active_aliases: Vec::new(),
            },
            defnear::RegistryEntry {
                concept_id: other.into(),
                canonical: "平面向量".into(),
                definition: String::new(),
                active_aliases: Vec::new(),
            },
        ];
        let rulings = vec![
            ReuseRuling { name: "向量代数".into(), concept_id: host.into() },
            // name 不在批内提名 → 弃。
            ReuseRuling { name: "批外名".into(), concept_id: host.into() },
            // concept_id 编造（不在活跃登记表）→ 弃。
            ReuseRuling {
                name: "向量代数".into(),
                concept_id: "01JGHOSTXXXXXXXXXXXXXXXXXXXX".into(),
            },
            // 候选集外但登记表合法 → 接受（真机 run-1792395614887 语义）。
            ReuseRuling { name: "向量代数".into(), concept_id: other.into() },
        ];
        let anchors = verify_reuse_rulings(&rulings, &gate);
        assert_eq!(
            anchors,
            vec![
                ExternalAnchor {
                    name: "向量代数".into(),
                    concept_id: host.into(),
                    canonical: "线性组合".into(),
                    source: AnchorSource::ReviewReuse,
                },
                ExternalAnchor {
                    name: "向量代数".into(),
                    concept_id: other.into(),
                    canonical: "平面向量".into(),
                    source: AnchorSource::ReviewReuse,
                },
            ],
            "批外名弃、编造 id 弃；候选集外但登记表合法 → 接受"
        );
    }

    // ── Auto Refill（m10）────────────────────────────────────────────────────

    /// 裁决三态（m6 定案阈值语义不动；未设 rs7 开关时水位 3）：就绪 ≥ 触发
    /// 水位 = BelowThreshold（水位以上，无需补批）；就绪 < 水位 = Due（面
    /// 不够，补一批）；开关合力 false = Disabled（恒，水位以下也不再补）。
    /// `ready_trigger()` 读进程 env（rs7 单旋钮）——显式钉「未设」臂 +
    /// `#[serial]` 互斥：并行测试写开关不污染本测试的水位读数（守卫 Drop
    /// 恢复原值）。
    #[test]
    #[serial_test::serial]
    fn auto_refill_verdict_three_states() {
        let _guard = crate::switches::switch_env_guard(
            crate::switches::READY_TARGET_SWITCH_ENV,
            None,
        );
        assert_eq!(
            auto_refill_verdict(ready_trigger(), true),
            AutoRefillVerdict::BelowThreshold
        );
        assert_eq!(
            auto_refill_verdict(ready_trigger() + 2, true),
            AutoRefillVerdict::BelowThreshold
        );
        assert_eq!(
            auto_refill_verdict(ready_trigger() - 1, true),
            AutoRefillVerdict::Due
        );
        assert_eq!(auto_refill_verdict(0, true), AutoRefillVerdict::Due);
        assert_eq!(auto_refill_verdict(0, false), AutoRefillVerdict::Disabled);
        assert_eq!(
            auto_refill_verdict(ready_trigger() - 1, false),
            AutoRefillVerdict::Disabled
        );
        // 读数面机器名（端点/smoke 读数行同源）。
        assert_eq!(AutoRefillVerdict::Due.as_str(), "due");
        assert_eq!(
            AutoRefillVerdict::BelowThreshold.as_str(),
            "below_threshold"
        );
        assert_eq!(AutoRefillVerdict::Disabled.as_str(), "disabled");
    }

    /// rs7 单旋钮（设 3）联动水位：trigger = max(3−2, 1) = 1——ready=1 在
    /// 水位上（BelowThreshold），ready=0 才 Due；开关合力 false 恒 Disabled。
    /// 对照缺省臂（未设，水位 3）见 [`auto_refill_verdict_three_states`]。
    /// env 是进程全局态：`#[serial]` + Drop 恢复守卫。
    #[test]
    #[serial_test::serial]
    fn ready_target_switch_moves_the_auto_refill_waterline() {
        let _guard = crate::switches::switch_env_guard(
            crate::switches::READY_TARGET_SWITCH_ENV,
            Some("3"),
        );
        assert_eq!(
            auto_refill_verdict(1, true),
            AutoRefillVerdict::BelowThreshold,
            "ready=1 ≥ trigger=1 = 水位以上"
        );
        assert_eq!(auto_refill_verdict(0, true), AutoRefillVerdict::Due);
        assert_eq!(auto_refill_verdict(0, false), AutoRefillVerdict::Disabled);
    }

    #[test]
    fn tier_ordering_is_know_apply_teach() {
        assert!(ConceptTier::Know < ConceptTier::Apply);
        assert!(ConceptTier::Apply < ConceptTier::Teach);
        assert_eq!(ConceptTier::try_from_str("apply"), Some(ConceptTier::Apply));
        assert_eq!(ConceptTier::try_from_str("nope"), None);
    }

    /// e5 difficulty 消解：档位 → 题面难度铸值依序 1-3，与 quiz tier 取数
    /// 的值域契约互钉。
    #[test]
    fn tier_difficulty_value_maps_know_apply_teach_to_one_two_three() {
        assert_eq!(ConceptTier::Know.difficulty_value(), 1);
        assert_eq!(ConceptTier::Apply.difficulty_value(), 2);
        assert_eq!(ConceptTier::Teach.difficulty_value(), 3);
    }

    #[test]
    fn validate_batch_passes_entry_nodes_without_intra_batch_dependencies() {
        // 入口批：节点各自自带引入所教概念（teaches + 铸名），assumes 全空
        // ——同批无学习先后，谁也不依赖谁，全部同时就绪。
        let mut batch = ProposedBatch {
            new_aliases: Vec::new(),
            nodes: vec![
                node("用提公因式法化简多项式", vec![reference("因式分解", ConceptTier::Know)], vec![]),
                node("用公式法解因式分解题", vec![reference("公式法", ConceptTier::Know)], vec![]),
            ],
            mints: vec![
                ConceptMint { canonical: "因式分解".into(), aliases: vec!["因式拆解".into()], definition: String::new(), source: None },
                ConceptMint { canonical: "公式法".into(), aliases: vec![], definition: String::new(), source: None },
            ],
            note: String::new(),
        };
        let (errors, warns) = validate_batch(&mut batch, &ConceptCoverage::new(), &HashSet::new(), &HashMap::new(), &HashSet::new());
        assert!(errors.is_empty(), "{errors:?}");

        // 依赖既往批次的概念合法：已教账覆盖到所假定档位即放行。
        let mut batch = ProposedBatch {
            new_aliases: Vec::new(),
            nodes: vec![node(
                "用公式法解因式分解题",
                vec![reference("公式法", ConceptTier::Know)],
                vec![reference("因式分解", ConceptTier::Apply)],
            )],
            mints: vec![ConceptMint { canonical: "公式法".into(), aliases: vec![], definition: String::new(), source: None }],
            note: String::new(),
        };
        let mut coverage = ConceptCoverage::new();
        coverage.insert("因式分解".to_owned(), ConceptTier::Apply);
        let mut registry = HashSet::new();
        registry.insert("因式分解".to_owned());
        let (errors, warns) = validate_batch(&mut batch, &coverage, &registry, &HashMap::new(), &HashSet::new());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn validate_batch_resolves_unique_near_form_ref_with_warn() {
        // 字级名漂移（flash 真机实录：「十进位置值」vs 账内「十进制位值」，
        // 距离 2）不烧整批：唯一近形宿主侧归一（learnhub「系统会核对它属于
        // 哪个既有概念」），warn 留痕、引用就地改写。
        let mut batch = batch_of(vec![node(
            "按位权展开把数写成加法式",
            vec![reference("十进位置值", ConceptTier::Apply)],
            vec![],
        )]);
        let mut registry = HashSet::new();
        registry.insert("十进制位值".to_owned());
        let mut name_owner = HashMap::new();
        name_owner.insert("十进制位值".to_owned(), "十进制位值".to_owned());
        let (errors, warns) =
            validate_batch(&mut batch, &ConceptCoverage::new(), &registry, &name_owner, &HashSet::new());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(warns.len(), 1, "{warns:?}");
        assert_eq!(warns[0].kind, "ng.refs.nearform");
        assert_eq!(batch.nodes[0].teaches[0].name, "十进制位值");

        // 包含式近形：「幂」唯一命中「二的幂」。
        let mut batch = batch_of(vec![node(
            "用 2 的幂拆数",
            vec![reference("幂", ConceptTier::Apply)],
            vec![],
        )]);
        let mut registry = HashSet::new();
        registry.insert("二的幂".to_owned());
        let mut name_owner = HashMap::new();
        name_owner.insert("二的幂".to_owned(), "二的幂".to_owned());
        let (errors, warns) =
            validate_batch(&mut batch, &ConceptCoverage::new(), &registry, &name_owner, &HashSet::new());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(warns.len(), 1);
        assert_eq!(batch.nodes[0].teaches[0].name, "二的幂");
    }

    /// y01 生长侧提示面：节点标题、铸名 canonical/别名、别名提名名的 L1
    /// 形态只出 `ng.mints.name_hint` warn——批次照常落库（红条为空、不触发
    /// 重裁）；「」段内整段豁免。
    #[test]
    fn validate_batch_emits_name_hints_without_blocking() {
        let mut batch = ProposedBatch {
            new_aliases: vec![ConceptNewAlias {
                name: "力和运动".into(),
                definition: "力学与运动学的合称。".into(),
                source: "s".into(),
            }],
            nodes: vec![
                node("和差角公式的推导", vec![], vec![]),
                node("「广义表与树」的辨析", vec![], vec![]),
            ],
            mints: vec![ConceptMint {
                canonical: "双进程与窗口".into(),
                aliases: vec!["进程与线程".into()],
                definition: String::new(),
                source: None,
            }],
            note: String::new(),
        };
        let (errors, warns) = validate_batch(
            &mut batch,
            &ConceptCoverage::new(),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(errors.is_empty(), "提示不阻断: {errors:?}");
        let hints: Vec<&GateError> = warns
            .iter()
            .filter(|warn| warn.kind == "ng.mints.name_hint")
            .collect();
        assert_eq!(hints.len(), 4, "标题/铸名/铸名别名/别名提名各一条: {warns:?}");
        for name in ["和差角公式的推导", "双进程与窗口", "进程与线程", "力和运动"] {
            assert!(
                hints.iter().any(|hint| hint.message.contains(name)),
                "点名「{name}」: {warns:?}"
            );
        }
        assert!(
            !warns.iter().any(|warn| warn.message.contains("广义表与树")),
            "「」段内豁免: {warns:?}"
        );
        assert_eq!(batch.nodes.len(), 2, "批次照常保留");
        assert_eq!(batch.mints.len(), 1);
        assert_eq!(batch.new_aliases.len(), 1);
    }

    /// 标题类比句式点名（d4）：「用X认出Y」「从X看Y」命中 `ng.title.template`
    /// warn（不阻断、批次照常）；学科动作句「用换手率判断热度」与学科命名
    /// 「看涨期权：买方的权利与到期损益」不误报——命中面收窄，宁可漏报。
    #[test]
    fn validate_batch_flags_template_titles_as_warnings_only() {
        let mut batch = ProposedBatch {
            new_aliases: vec![],
            nodes: vec![
                node("用团购券认出看涨期权：锁定一个买入价", vec![], vec![]),
                node("从茶叶沉浮看萃取状态", vec![], vec![]),
                node("用换手率判断热度", vec![], vec![]),
                node("看涨期权：买方的权利与到期损益", vec![], vec![]),
            ],
            mints: vec![],
            note: String::new(),
        };
        let (errors, warns) = validate_batch(
            &mut batch,
            &ConceptCoverage::new(),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(errors.is_empty(), "提示不阻断: {errors:?}");
        let hints: Vec<&GateError> = warns
            .iter()
            .filter(|warn| warn.kind == "ng.title.template")
            .collect();
        assert_eq!(hints.len(), 2, "恰两条类比句式提示: {warns:?}");
        assert!(
            hints.iter().any(|hint| hint.message.contains("用团购券认出看涨期权")),
            "{warns:?}"
        );
        assert!(
            hints.iter().any(|hint| hint.message.contains("从茶叶沉浮看萃取状态")),
            "{warns:?}"
        );
        assert_eq!(batch.nodes.len(), 4, "批次照常保留");
    }

    #[test]
    fn validate_batch_rejects_ambiguous_near_form_with_candidates() {
        // 多个近形宿主（「按位展开」同时近形「按位权展开」「按位展开法」）
        // 不能替模型猜：红条打回，消息列候选名。
        let mut batch = batch_of(vec![node(
            "按位展开说意义",
            vec![reference("按位展开", ConceptTier::Apply)],
            vec![],
        )]);
        let mut registry = HashSet::new();
        registry.insert("按位权展开".to_owned());
        registry.insert("按位展开法".to_owned());
        let mut name_owner = HashMap::new();
        name_owner.insert("按位权展开".to_owned(), "按位权展开".to_owned());
        name_owner.insert("按位展开法".to_owned(), "按位展开法".to_owned());
        let (errors, warns) =
            validate_batch(&mut batch, &ConceptCoverage::new(), &registry, &name_owner, &HashSet::new());
        assert_eq!(warns.len(), 0);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind, "ng.refs.resolvable");
        assert!(errors[0].message.contains("按位权展开"), "{:?}", errors[0]);
        assert!(errors[0].message.contains("按位展开法"), "{:?}", errors[0]);
    }

    #[test]
    fn validate_batch_keeps_short_name_drift_red() {
        // 两字短名一字差常常是两个真概念（「数位」/「数值」）：归一权留给
        // 模型/评审，不自动归一。
        let mut batch = batch_of(vec![node(
            "认读数位",
            vec![reference("数位", ConceptTier::Apply)],
            vec![],
        )]);
        let mut registry = HashSet::new();
        registry.insert("数值".to_owned());
        let mut name_owner = HashMap::new();
        name_owner.insert("数值".to_owned(), "数值".to_owned());
        let (errors, warns) =
            validate_batch(&mut batch, &ConceptCoverage::new(), &registry, &name_owner, &HashSet::new());
        assert_eq!(warns.len(), 0);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind, "ng.refs.resolvable");
        assert_eq!(batch.nodes[0].teaches[0].name, "数位");
    }

    #[tokio::test]
    async fn concept_review_keeps_reuse_rulings_on_reject() {
        // 真机实录（run-1792385060145 call 3）：模型把近义铸名裁进 reuse、
        // 其余硬伤放 problems、verdict=reject——旧解析在 reject 分支丢弃
        // reuse，模型的正确裁决被烧进重裁循环。reject 必须保留 reuse，由
        // 服务层先消化裁决（能被裁决覆盖的问题剔除）再谈打回。
        struct Fixed(std::sync::Mutex<std::vec::IntoIter<String>>);
        #[async_trait::async_trait]
        impl LearningCompleter for Fixed {
            async fn complete(
                &self,
                _: Option<(&str, &str)>,
                _: &str,
                _: &str,
                _: u32,
            ) -> Result<String, nomifun_common::AppError> {
                unreachable!("review only uses the json seam")
            }
            async fn complete_json_with_thinking(
                &self,
                _: Option<(&str, &str)>,
                _: &str,
                _: &str,
                _: u32,
                _: Option<f32>,
            ) -> Result<String, nomifun_common::AppError> {
                let mut replies = self.0.lock().unwrap();
                replies.next().ok_or_else(|| nomifun_common::AppError::Internal("script exhausted".into()))
            }
        }
        let reply = serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "从 0 到 15 逐个写出二进制数", "field": "teaches",
                  "issue": "铸名「二进制数」与已教概念「二进制数字」内涵重叠",
                  "advice": "把「二进制数」移入 reuse" },
                { "node": "反复除以 2", "field": "difficulty",
                  "issue": "内容量超过 difficulty 3 的负载", "advice": "拆分或上调" }
            ],
            "reuse": [ { "name": "二进制数", "concept_id": "01a1442d-2338-7a40-a4bd-fe50a0a64a83" } ]
        });
        let completer = Fixed(std::sync::Mutex::new(vec![
            serde_json::to_string(&reply).unwrap(),
        ].into_iter()));
        let batch = batch_of(vec![node(
            "从 0 到 15 逐个写出二进制数",
            vec![reference("二进制数", ConceptTier::Apply)],
            vec![],
        )]);
        let review =
            concept_review(&completer, None, &batch, &CoachContext::default(), "", &[], &[], false, &review_gate(), "").await;
        assert_eq!(review.problems.len(), 2, "{review:?}");
        assert_eq!(review.reuse.len(), 1, "{review:?}");
        assert_eq!(review.reuse[0].name, "二进制数");
        assert_eq!(review.reuse[0].concept_id, "01a1442d-2338-7a40-a4bd-fe50a0a64a83");
    }

    // ── u01：重裁修订纪律的回填句（NOMI_LEARNING_REDRAFT_SPLICE 两臂）────────

    /// u01 开关两臂的字节级钉：on 臂修订纪律补「未点名节点由系统按上一稿
    /// 原样回填」句；off 臂 = 基线逐字——断言为「on 臂全文减去该句 == off
    /// 臂全文」（差集恰为插入句本身）；未设 = 缺省 on（off 臂为显式对照）
    /// ——A/B 达标后收尾提交统一翻 on，断言同步）。
    /// env 是进程全局态：`#[serial]` 互斥。
    #[tokio::test]
    #[serial_test::serial]
    async fn redraft_discipline_splice_sentence_switches_with_the_switch() {
        const SENTENCE: &str =
            "\n- 未点名节点由系统按上一稿原样回填，你对它们的改动不会生效；只需认真改被点名的部分。";
        let capture = |pin: Option<&'static str>| async move {
            struct Restore(&'static str, Option<String>);
            impl Drop for Restore {
                fn drop(&mut self) {
                    match self.1.take() {
                        Some(value) => unsafe { std::env::set_var(self.0, value) },
                        None => unsafe { std::env::remove_var(self.0) },
                    }
                }
            }
            let restore = Restore(
                REDRAFT_SPLICE_SWITCH_ENV,
                match pin {
                    Some(value) => {
                        let previous = std::env::var(REDRAFT_SPLICE_SWITCH_ENV).ok();
                        unsafe { std::env::set_var(REDRAFT_SPLICE_SWITCH_ENV, value) };
                        previous
                    }
                    None => {
                        let previous = std::env::var(REDRAFT_SPLICE_SWITCH_ENV).ok();
                        unsafe { std::env::remove_var(REDRAFT_SPLICE_SWITCH_ENV) };
                        previous
                    }
                },
            );
            // 回包无所谓（解析必败）——captured prompt 才是断言对象。
            let completer = ScriptedReview(std::sync::Mutex::new((
                vec!["not json".to_owned()].into_iter(),
                Vec::new(),
            )));
            let previous = ProposedBatch {
                nodes: Vec::new(),
                mints: Vec::new(),
                new_aliases: Vec::new(),
                note: String::new(),
            };
            let _ = coach_redraft(&completer, None, &CoachContext::default(), &previous, "问题", "").await;
            let prompts = completer.0.lock().unwrap().1.clone();
            assert_eq!(prompts.len(), 1, "恰一次捕获");
            let user = prompts[0]
                .split('\x1f')
                .nth(1)
                .expect("captured system\\x1fuser")
                .to_owned();
            (user, restore)
        };
        let (off_arm, _restore_off) = capture(Some("off")).await;
        assert!(
            !off_arm.contains("由系统按上一稿原样回填"),
            "off 臂零回填句：{off_arm}"
        );
        assert!(off_arm.contains("点修不是重写"), "基线纪律句照旧：{off_arm}");
        let (on_arm, _restore_on) = capture(Some("on")).await;
        let (default_arm, _restore_default) = capture(None).await;
        assert_eq!(on_arm, default_arm, "未设 = 缺省 on（2026-11-06 真机 A/B 达标后翻 on）");
        assert!(default_arm.contains(SENTENCE), "缺省臂带回填句：{default_arm}");
        assert_eq!(
            on_arm.replace(SENTENCE, ""),
            off_arm,
            "off 臂 = on 臂减去回填句（基线逐字节钉）"
        );
    }

    // ── u03：评审输入补全（NOMI_LEARNING_REVIEW_CONTEXT_V2 两臂）────────────

    /// u03 开关两臂的字节级钉：on = 评审 user 每条提名下渲染定义原文的逐字
    /// 候选词（不掩码切片，常识/缺失行的 term 照抄有源）+ 系统提示词补两条
    /// 款（problem 并列指名多词 / 宁放勿错与碎片名词默认的分工）；off =
    /// 提示词逐字节回基线——断言为「on 臂全文减去插入段 == off 臂全文」；
    /// 显式 off = off 臂（缺省已于 2026-11-06 A/B 后翻 on）。env 全局态：`#[serial]` 互斥。
    #[tokio::test]
    #[serial_test::serial]
    async fn review_context_v2_switch_gates_candidates_block_and_clauses() {
        const BLOCK: &str = "\n\n【挂号表候选词（逐字照抄面——常识/缺失行的 term 从对应提名的定义里照抄）】\n- 提名「借用」挂号表候选词（取自定义原文，常识/缺失行请从中逐字照抄）：所有权不变式下多读一写、引用随作用域在编译期检查";
        const CLAUSES: &str = "\n\n【问题条并列指名与不确定默认的分工】\n- 一条 problem 的 issue 可以并列指名多个名词（顿号分隔）——名词裁决按词核验，逐词给出出处判定；名词多时并列指名，不受「至多 8 条」约束（8 条封的是问题条数，不是名词数）。\n- 「宁放勿错」只管你无法从材料确认的问题；碎片裁决里拿不准的像名词片段仍按名词处理（判名词配 problems 指名）——两处默认各管各的面，不冲突，不要以「宁放勿错」为由跳过碎片裁决。\n";
        let capture = |pin: Option<&'static str>| async move {
            struct Restore(Option<String>);
            impl Drop for Restore {
                fn drop(&mut self) {
                    match self.0.take() {
                        Some(value) => unsafe { std::env::set_var(REVIEW_CONTEXT_V2_SWITCH_ENV, value) },
                        None => unsafe { std::env::remove_var(REVIEW_CONTEXT_V2_SWITCH_ENV) },
                    }
                }
            }
            let restore = Restore(match pin {
                Some(value) => {
                    let previous = std::env::var(REVIEW_CONTEXT_V2_SWITCH_ENV).ok();
                    unsafe { std::env::set_var(REVIEW_CONTEXT_V2_SWITCH_ENV, value) };
                    previous
                }
                None => {
                    let previous = std::env::var(REVIEW_CONTEXT_V2_SWITCH_ENV).ok();
                    unsafe { std::env::remove_var(REVIEW_CONTEXT_V2_SWITCH_ENV) };
                    previous
                }
            });
            // 回包无所谓（解析必败）——首轮捕获的 system/user 才是断言对象。
            let completer = ScriptedReview(std::sync::Mutex::new((
                vec!["not json".to_owned()].into_iter(),
                Vec::new(),
            )));
            let _ = concept_review(
                &completer,
                None,
                &review_batch_with_mint(),
                &CoachContext::default(),
                "",
                &[],
                &[],
                false,
                &review_gate(),
                "",
            )
            .await;
            let prompts = completer.0.lock().unwrap().1.clone();
            assert!(!prompts.is_empty(), "首轮已捕获");
            let (system, user) = prompts[0]
                .split_once('\x1f')
                .expect("captured system\\x1fuser");
            (system.to_owned(), user.to_owned(), restore)
        };
        let (sys_off, user_off, _off) = capture(Some("off")).await;
        assert!(!user_off.contains("挂号表候选词"), "off 臂零候选词块：{user_off}");
        assert!(
            !sys_off.contains("问题条并列指名"),
            "off 臂零补全条款：{sys_off}"
        );
        let (sys_on, user_on, _on) = capture(Some("on")).await;
        let (sys_default, user_default, _default) = capture(None).await;
        assert_eq!(sys_on, sys_default, "未设 = 缺省 on（2026-11-06 A/B 达标后翻 on，system 同形）");
        assert_eq!(user_on, user_default, "未设 = 缺省 on（user 同形）");
        assert!(user_on.contains(BLOCK), "on 臂逐字候选词块：{user_on}");
        assert!(sys_on.contains(CLAUSES), "on 臂两条款：{sys_on}");
        assert_eq!(
            user_on.replace(BLOCK, ""),
            user_off,
            "off 臂 user = on 臂减去候选词块（基线逐字节钉）"
        );
        assert_eq!(
            sys_on.replace(CLAUSES, ""),
            sys_off,
            "off 臂 system = on 臂减去两条款（基线逐字节钉）"
        );
    }

    /// 评审 batch_json 紧凑化（p1）：装配进评审 user 的【待审批次】用
    /// `serde_json::to_string`（紧凑）而非 pretty——真机评审单调用入参
    /// 12-20KB，pretty 空白占 20-30%；紧凑/pretty 对 `from_str` 解析面等价，
    /// 纯入参体积优化、评审输出契约零改动。断言双钉：① 头块后紧跟
    /// `{"nodes":[`（紧凑形，ProposedBatch 字段序 nodes 在首）；② pretty
    /// 顶层缩进 `{\n  "nodes"` 绝迹。只读 env 不改写：无需 serial。
    #[tokio::test]
    async fn review_batch_json_is_compact_not_pretty() {
        // 回包无所谓（解析必败）——首轮捕获的 user 才是断言对象。
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec!["not json".to_owned()].into_iter(),
            Vec::new(),
        )));
        let _ = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        let prompts = completer.0.lock().unwrap().1.clone();
        assert!(!prompts.is_empty(), "首轮已捕获");
        let user = prompts[0]
            .split('\x1f')
            .nth(1)
            .expect("captured system\\x1fuser");
        assert!(
            user.contains("【待审批次】\n{\"nodes\":["),
            "待审批次应为紧凑 JSON（头块后紧跟 {{\"nodes\":[）：{user}"
        );
        assert!(!user.contains("{\n  \"nodes\""), "pretty 顶层缩进绝迹：{user}");
    }

    /// w02 候选词元语言碎屑过滤：定义被标点/字母切出的孤立元语言段
    /// （记作/其中/表示/称为）与纯虚词串不进「照抄菜单」；「其中/称为」
    /// 被边界归一化剥出的单字残渣（中/称）同滤；≥2 字含实字的候选照旧
    /// 保留（真词不删、逐字照抄语义不变）。env 全局态：`#[serial]`。
    #[test]
    #[serial_test::serial]
    fn provenance_candidates_block_filters_meta_debris() {
        let mut batch = ProposedBatch::default();
        batch.mints.push(ConceptMint {
            canonical: "水流".into(),
            aliases: Vec::new(),
            definition: "记作 q。其中：表示，称为，的水流".into(),
            source: None,
        });
        let _on = set_env(REVIEW_CONTEXT_V2_SWITCH_ENV, "on");
        let block = provenance_candidates_block(&batch);
        assert!(block.contains("的水流"), "含实字候选保留：{block}");
        // 「其中/称为」经边界归一化剥成单字「中/称」——单字残渣同滤。
        for debris in ["记作", "其中", "表示", "称为", "、中", "、称"] {
            assert!(!block.contains(debris), "元语言碎屑 {debris} 不进菜单：{block}");
        }
        // 全部候选都是碎屑 → 整行不渲染（块整体零注入）。
        let mut debris_only = ProposedBatch::default();
        debris_only.mints.push(ConceptMint {
            canonical: "虚词".into(),
            aliases: Vec::new(),
            definition: "记作。其中：表示".into(),
            source: None,
        });
        let debris_block = provenance_candidates_block(&debris_only);
        assert!(debris_block.is_empty(), "全碎屑候选零行渲染：{debris_block}");
        drop(_on);
        let _off = set_env(REVIEW_CONTEXT_V2_SWITCH_ENV, "off");
        assert!(provenance_candidates_block(&batch).is_empty(), "off 臂整块恒空");
    }

    /// ac6-2 挂号表逐字死因法证 + 细粒度候选名词开关（红测试先行）：
    /// ①两起真机挂号表逐字死因（A3「边界层干扰」vs 定义「干扰控制诉求」换说法；
    ///   基线「温度」vs 定义仅符号 `T`）经 `validate_term_provenance_domain` 仍严格
    ///   返回 `Err("未逐字出现")`——不放宽 `term_grounded`、不松整份作废纪律；
    /// ②`NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS=off`（缺省）时 `provenance_candidates_block`
    ///   与今日逐字节一致（输出整句分句）；
    /// ③`NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS=on` 时输出按虚字/元语言动词拆开的原子
    ///   逐字候选名词（每条候选严格过 `term_grounded`，不再输出 20+ 字整句或
    ///   「位置与走」这类截断残片，且「边界层干扰」「温度」不会误混入候选）。
    #[test]
    #[serial_test::serial]
    fn ac6_registry_death_forensics_pin_verbatim_errors_and_candidate_nouns_switch() {
        let a3_doc: serde_json::Value = serde_json::from_str(include_str!(
            "fixtures/ac6-replay-a3.json"
        ))
        .expect("A3 夹具合法");
        let bl_doc: serde_json::Value = serde_json::from_str(include_str!(
            "fixtures/ac6-replay-baseline.json"
        ))
        .expect("baseline 夹具合法");
        let a2_doc: serde_json::Value = serde_json::from_str(include_str!(
            "fixtures/ac6-replay-a2.json"
        ))
        .expect("A2 夹具合法");

        let a3_batch: ProposedBatch = serde_json::from_value(a3_doc["batch"].clone()).unwrap();
        let bl_batch: ProposedBatch = serde_json::from_value(bl_doc["batch"].clone()).unwrap();
        let a2_batch: ProposedBatch = serde_json::from_value(a2_doc["batch"].clone()).unwrap();

        // ① 钉死两处真机死因：不放宽 term_grounded / provenance.rs:545 整份作废语义。
        {
            let mut a3_rows = vec![provenance::TermProvenance {
                concept: "控制目标分类".into(),
                term: "边界层干扰".into(),
                source: provenance::TermSource::CommonSense,
                ref_name: None,
            }];
            let err = provenance::validate_term_provenance_domain(
                &mut a3_rows,
                true,
                &a3_batch,
                &provenance::ProvenanceDomain::default(),
                &[],
                provenance::Stage1Mode::report_all(),
                true,
            )
            .unwrap_err();
            assert!(
                err.contains("挂号行「边界层干扰」的名词未逐字出现在「控制目标分类」的定义里"),
                "A3 死因必须保持不变：{err}"
            );

            let mut bl_rows = vec![provenance::TermProvenance {
                concept: "声速定义".into(),
                term: "温度".into(),
                source: provenance::TermSource::CommonSense,
                ref_name: None,
            }];
            let err = provenance::validate_term_provenance_domain(
                &mut bl_rows,
                false,
                &bl_batch,
                &provenance::ProvenanceDomain::default(),
                &[],
                provenance::Stage1Mode::report_all(),
                true,
            )
            .unwrap_err();
            assert!(
                err.contains("挂号行「温度」的名词未逐字出现在「声速定义」的定义里"),
                "baseline 死因必须保持不变：{err}"
            );
        }

        // ② 缺省（unset）与显式 off：provenance_candidates_block 逐字节保持基线整句分句。
        let _ctx_on = set_env(REVIEW_CONTEXT_V2_SWITCH_ENV, "on");
        let off_a3 = {
            let _cand_off = crate::switch_env_guard(
                crate::switches::REVIEW_CANDIDATE_NOUNS_SWITCH_ENV,
                Some("off"),
            );
            provenance_candidates_block(&a3_batch)
        };
        let default_a3 = {
            let _cand_unset = crate::switch_env_guard(
                crate::switches::REVIEW_CANDIDATE_NOUNS_SWITCH_ENV,
                None,
            );
            provenance_candidates_block(&a3_batch)
        };
        assert_eq!(default_a3, off_a3, "未设 = 缺省 off（与今日逐字节一致）");
        assert!(
            off_a3.contains("干扰控制诉求划分为减小分离区"),
            "off 臂维持既有整句分句：{off_a3}"
        );

        // ③ on 臂：原子逐字候选词——拆开长句，且每条候选都通过 term_grounded。
        let _cand_on = crate::switch_env_guard(
            crate::switches::REVIEW_CANDIDATE_NOUNS_SWITCH_ENV,
            Some("on"),
        );
        let on_a3 = provenance_candidates_block(&a3_batch);
        assert!(
            !on_a3.contains("干扰控制诉求划分为减小分离区"),
            "on 臂不再输出未切分的整句分句：{on_a3}"
        );
        assert!(
            !on_a3.contains("壁面处由近壁速度梯度与黏性系数共同决定的切向应力"),
            "on 臂不再输出 23 字整句：{on_a3}"
        );
        for want in ["近壁速度梯度", "黏性系数", "干扰控制诉求", "壁面静压", "氧分压"] {
            assert!(on_a3.contains(want), "on 臂 A3 候选词应含「{want}」：{on_a3}");
        }
        assert!(
            !on_a3.contains("边界层干扰"),
            "「边界层干扰」不在定义原文，不得进候选：{on_a3}"
        );

        let on_a2 = provenance_candidates_block(&a2_batch);
        assert!(
            !on_a2.contains("根据纹影图像灰度变化辨认流场中密度梯度带的位置与走"),
            "on 臂 A2 不再输出 25 字截断整句：{on_a2}"
        );
        for want in ["纹影图像", "密度梯度带", "壁面静压", "压强系数"] {
            assert!(on_a2.contains(want), "on 臂 A2 候选词应含「{want}」：{on_a2}");
        }

        let on_bl = provenance_candidates_block(&bl_batch);
        println!("AC6_CANDS_BL:{on_bl}\nAC6_CANDS_A2:{on_a2}\nAC6_CANDS_A3:{on_a3}");
        for want in ["微弱压强扰动", "介质压缩性", "惯性", "理想气体", "比热比"] {
            assert!(on_bl.contains(want), "on 臂 baseline 候选词应含「{want}」：{on_bl}");
        }
        // 核对每条渲染候选词都严格满足 term_grounded(cand, definition)。
        for (batch, block) in [(&a3_batch, &on_a3), (&a2_batch, &on_a2), (&bl_batch, &on_bl)] {
            for mint in &batch.mints {
                let prefix = format!("- 提名「{}」挂号表候选词（取自定义原文，常识/缺失行请从中逐字照抄）：", mint.canonical);
                let line = block
                    .lines()
                    .find(|l| l.starts_with(&prefix))
                    .unwrap_or_else(|| panic!("应渲染提名「{}」的候选行：{block}", mint.canonical));
                let items = &line[prefix.len()..];
                for cand in items.split('、') {
                    assert!(
                        provenance::term_grounded(cand, &mint.definition),
                        "候选词「{cand}」必须逐字落在「{}」定义「{}」内",
                        mint.canonical,
                        mint.definition
                    );
                }
            }
        }
    }

    // ── u04：课程语境词 + 评审翻案锁 + intent/scope 边界去重（ANTI_LOOP 两臂）

    /// u04 边界去重条款（on 臂）：教练声明面条款补「边界只写一次」；off 臂
    /// 逐字节回基线（差集恰为插入 bullet 本身）；未设 = 缺省 on（2026-11-07 A/B 达标后翻缺省）。
    #[test]
    #[serial_test::serial]
    fn anti_loop_switch_gates_coach_system_boundary_clause() {
        const BULLET: &str = "\n- 边界只写一次：「不教 X / 留待后续」这类边界只写在 scope；intent 只写这个点为何存在、承担什么角色，不要把同一条边界在两字段各写一遍。";
        fn system_with(pin: Option<&'static str>) -> (String, impl Drop) {
            struct Restore(Option<String>);
            impl Drop for Restore {
                fn drop(&mut self) {
                    match self.0.take() {
                        Some(value) => unsafe { std::env::set_var(ANTI_LOOP_SWITCH_ENV, value) },
                        None => unsafe { std::env::remove_var(ANTI_LOOP_SWITCH_ENV) },
                    }
                }
            }
            let restore = Restore(match pin {
                Some(value) => {
                    let previous = std::env::var(ANTI_LOOP_SWITCH_ENV).ok();
                    unsafe { std::env::set_var(ANTI_LOOP_SWITCH_ENV, value) };
                    previous
                }
                None => {
                    let previous = std::env::var(ANTI_LOOP_SWITCH_ENV).ok();
                    unsafe { std::env::remove_var(ANTI_LOOP_SWITCH_ENV) };
                    previous
                }
            });
            (coach_system(), restore)
        }
        let (off_arm, _off) = system_with(Some("off"));
        assert!(!off_arm.contains("边界只写一次"), "off 臂零条款：{off_arm}");
        assert!(off_arm.contains("不要堆砌同义边界表述"), "基线声明面条款照旧");
        let (on_arm, _on) = system_with(Some("on"));
        let (default_arm, _default) = system_with(None);
        assert_eq!(on_arm, default_arm, "未设 = 缺省 on（2026-11-06 A/B 达标后翻 on）");
        assert!(on_arm.contains(BULLET), "on 臂补边界去重 bullet：{on_arm}");
        assert_eq!(
            on_arm.replace(BULLET, ""),
            off_arm,
            "off 臂 = on 臂减去 bullet（基线逐字节钉）"
        );
    }

    /// u04 课程语境词块渲染（单源）：空串零注入；非空 = 固定句式。
    #[test]
    fn course_context_words_block_renders_single_source() {
        assert_eq!(course_context_words_block(""), String::new());
        assert_eq!(course_context_words_block("  "), String::new());
        assert_eq!(
            course_context_words_block("手冲、咖啡"),
            "\n【课程语境词】手冲、咖啡——可作定义的背景用语，不单独要求挂号；作为本节点教学对象（teaches）时照常挂号。\n"
        );
    }

    /// u04 语境词进教练每一批（w02 扩面，原仅首批 F6）：花名册空/非空皆
    /// 渲染，且都在【当前就绪】块之前（首批位置不变——首批纪律之后）。
    #[test]
    fn coach_context_words_render_in_every_batch() {
        let mut context = CoachContext::default();
        context.course_context_words = "手冲、咖啡".into();
        let first = context.render();
        assert!(first.contains("【课程语境词】"), "{first}");
        assert!(first.contains("可作定义的背景用语"), "{first}");
        let first_at = first.find("【课程语境词】").unwrap();
        assert!(
            first_at > first.find("首批纪律").unwrap() && first_at < first.find("【当前就绪】").unwrap(),
            "首批块位置不变（首批纪律之后、当前就绪之前）：{first}"
        );
        context.roster = "ready | 甲节点 | teaches(极限@know) assumes()".into();
        let later = context.render();
        let later_at = later.find("【课程语境词】").unwrap();
        assert!(
            later.contains("【课程语境词】")
                && later.contains("可作定义的背景用语")
                && later_at < later.find("【当前就绪】").unwrap(),
            "非首批教练同读豁免面（w02 扩面），位置同首批：{later}"
        );
    }

    /// u04 评审臂两块的字节级钉：on = 评审 user 带【课程语境词】块（w02 起
    /// 经 context.render() 每一批单源携带、恰一次）+ 有状态复审臂带【前轮
    /// 评审意见与教练修订】与翻案锁（w04 补全：同一词源前轮判定的无证据改
    /// 判禁令）；off = 两块零注入（差集恰为两块本身；off 臂语境词空串 =
    /// service 装配口径）；未设 = 缺省 on（2026-11-07 真机 A/B 达标）。
    /// env 全局态：`#[serial]` 互斥。
    #[tokio::test]
    #[serial_test::serial]
    async fn anti_loop_switch_gates_review_context_and_overturn_lock() {
        const COURSE_BLOCK: &str = "\n【课程语境词】手冲、咖啡——可作定义的背景用语，不单独要求挂号；作为本节点教学对象（teaches）时照常挂号。\n";
        const HISTORY: &str = "第 1 轮评审打回：\n- [teaches] 甲: 缺前提（建议：补挂 assumes）";
        const LOCK: &str = "\n\n【前轮评审意见与教练修订】\n第 1 轮评审打回：\n- [teaches] 甲: 缺前提（建议：补挂 assumes）\n【翻案锁】按前轮意见做出的修改，本身不得再判为问题；修改若引入与前轮无关的新硬伤照常报告。对同一词源的前轮判定（如已判常识/已判缺失），无新证据不得改判；认为前轮判定有误时写进 findings 说明，不得以改判方式打回。";
        /// w04 补全句单独钉（条款两臂装配：句在 on 臂、不在 off 臂——
        /// 逐字节差集断言已覆盖，此处按票面要求显式钉句子本身）。
        const OVERTURN_BAN: &str = "对同一词源的前轮判定（如已判常识/已判缺失），无新证据不得改判；认为前轮判定有误时写进 findings 说明，不得以改判方式打回。";
        let capture = |pin: Option<&'static str>| async move {
            struct Restore(Option<String>);
            impl Drop for Restore {
                fn drop(&mut self) {
                    match self.0.take() {
                        Some(value) => unsafe { std::env::set_var(ANTI_LOOP_SWITCH_ENV, value) },
                        None => unsafe { std::env::remove_var(ANTI_LOOP_SWITCH_ENV) },
                    }
                }
            }
            let restore = Restore(match pin {
                Some(value) => {
                    let previous = std::env::var(ANTI_LOOP_SWITCH_ENV).ok();
                    unsafe { std::env::set_var(ANTI_LOOP_SWITCH_ENV, value) };
                    previous
                }
                None => {
                    let previous = std::env::var(ANTI_LOOP_SWITCH_ENV).ok();
                    unsafe { std::env::remove_var(ANTI_LOOP_SWITCH_ENV) };
                    previous
                }
            });
            let completer = ScriptedReview(std::sync::Mutex::new((
                vec!["not json".to_owned()].into_iter(),
                Vec::new(),
            )));
            let mut context = CoachContext::default();
            // off 臂语境词 = 空串（service 装配口径：开关 off → 空表）；
            // on 臂非空。非首批（花名册非空）：w02 起块由 render() 每一批
            // 携带，评审面补注通道已撤销（无双份）。
            context.course_context_words = if pin == Some("off") { "" } else { "手冲、咖啡" }.into();
            context.roster = "ready | 甲节点 | teaches(极限@know) assumes()".into();
            let _ = concept_review(
                &completer,
                None,
                &review_batch_with_mint(),
                &context,
                "",
                &[],
                &[],
                false,
                &review_gate(),
                HISTORY,
            )
            .await;
            let prompts = completer.0.lock().unwrap().1.clone();
            assert!(!prompts.is_empty(), "首轮已捕获");
            let user = prompts[0]
                .split_once('\x1f')
                .expect("captured system\\x1fuser")
                .1
                .to_owned();
            (user, restore)
        };
        let (off_arm, _off) = capture(Some("off")).await;
        assert!(!off_arm.contains("【课程语境词】"), "off 臂零语境词块：{off_arm}");
        assert!(!off_arm.contains("【翻案锁】"), "off 臂零翻案锁：{off_arm}");
        assert!(
            !off_arm.contains(OVERTURN_BAN),
            "off 臂零同干改判禁令（w04 补全句）：{off_arm}"
        );
        let (on_arm, _on) = capture(Some("on")).await;
        let (default_arm, _default) = capture(None).await;
        assert_eq!(on_arm, default_arm, "未设 = 缺省 on（2026-11-06 A/B 达标后翻 on）");
        assert!(default_arm.contains(COURSE_BLOCK), "缺省臂语境词块：{default_arm}");
        assert!(on_arm.contains(COURSE_BLOCK), "on 臂语境词块：{on_arm}");
        assert_eq!(
            on_arm.matches("【课程语境词】").count(),
            1,
            "单源恰一次（render 携带、评审面不补注）：{on_arm}"
        );
        assert!(on_arm.contains(LOCK), "on 臂前轮意见 + 翻案锁：{on_arm}");
        assert!(
            on_arm.contains(OVERTURN_BAN),
            "on 臂翻案锁带同干改判禁令（w04 补全）：{on_arm}"
        );
        assert_eq!(
            on_arm.replace(COURSE_BLOCK, "").replace(LOCK, ""),
            off_arm,
            "off 臂 = on 臂减去两块（基线逐字节钉）"
        );
    }

    /// k07 开关两臂：on 臂判据①为子查结构（登记表外名词/批内提名不算
    /// 出处/内嵌上位词在审/两可词按概念处理）；off 臂逐字回到旧并句措辞。
    /// env 是进程全局态：`#[serial]` 与其它评审判据测试互斥。
    #[test]
    #[serial_test::serial]
    fn concept_review_system_switch_selects_the_criterion_one_wording() {
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => unsafe { std::env::set_var(REVIEW_V2_SWITCH_ENV, value) },
                    None => unsafe { std::env::remove_var(REVIEW_V2_SWITCH_ENV) },
                }
            }
        }
        let previous = std::env::var(REVIEW_V2_SWITCH_ENV).ok();
        let _restore = Restore(previous);
        // 本测试锁 k07 两臂措辞：把 m3 挂号表臂固定在 off（表臂有自己的测试）。
        let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");

        unsafe { std::env::set_var(REVIEW_V2_SWITCH_ENV, "on") };
        let system = concept_review_system();
        for phrase in [
            "登记表外名词",
            "批内提名本身不是出处",
            "内嵌的上位词同样在审",
            "按概念处理",
            "修法",
        ] {
            assert!(system.contains(phrase), "on 臂缺「{phrase}」");
        }
        assert!(!system.contains("三处皆无的名词"), "on 臂不出现旧并句");

        unsafe { std::env::set_var(REVIEW_V2_SWITCH_ENV, "off") };
        let legacy = concept_review_system();
        assert!(legacy.contains("三处皆无的名词"), "off 臂是新版");
        assert!(!legacy.contains("批内提名本身不是出处"));
        assert!(!legacy.contains("内嵌的上位词同样在审"));
        // 换臂只动判据①：②③④与 findings 通道两臂同文。
        for prompt in [&system, &legacy] {
            assert!(prompt.contains("前提足够"), "判据②不随开关变");
            assert!(prompt.contains("批内兄弟节点教出的概念不算已教"));
            assert!(prompt.contains("命名与内涵一致"), "判据③不随开关变");
            assert!(prompt.contains("同一学科语境") && prompt.contains("跨学科"), "ac2 Q2 跨学科不得复用");
            assert!(prompt.contains("候选原定义"), "ac2 Q2 复用裁决指向候选原定义");
            assert!(prompt.contains("难度诚实"), "判据④不随开关变");
            assert!(prompt.contains("findings——数据缺陷留痕"), "findings 通道不动");
        }
        // 开关取值判定只认 off/0/false。
        for value in ["off", "OFF", "0", "false", " False "] {
            assert!(is_review_v2_disabled_value(value));
        }
        for value in ["on", "1", "true", "", "disable"] {
            assert!(!is_review_v2_disabled_value(value));
        }
    }

    // ── sf14：禁换指与修法排序（NO_REFERENCE_SWAP 两臂）────────────────────

    /// sf14 评审面开关两臂：on = 「裁名词」行的修法菜单改为「教 ≻ 用语表 ≻
    /// 改写（末位，不得换指）」（candidate-review-system.txt 真模型探针验证
    /// 文本逐字）；off = 逐字节基线（差分钉：on 臂把新菜单换回旧菜单 ==
    /// off 臂——replace 锚串与 [`FRAGMENT_OUTPUT_CONTRACT`] 的名词行脱钩时
    /// 本测试红）。未设 = 缺省 on（sf14 正式 A/B 达标——收尾提交翻 on）。
    /// 退役钉同场：两臂都不得
    /// 带回「声明面正向提及且出处已覆盖」「这些词不是登记缺口」。env 是
    /// 进程全局态：`#[serial]` 互斥。
    #[test]
    #[serial_test::serial]
    fn no_reference_swap_switch_orders_the_fragment_fix_menu_and_bans_reference_swap() {
        const BASE_MENU: &str = "修法限三选一：并入本批某提名定义改写绕开 / 并入某节点 teaches 挂号自教 / 课程用语表增词提案（写进 findings，勿自行改登记表）。";
        const ORDERED_MENU: &str = "修法按优先级三选一：①并入某节点 teaches 挂号自教（优先——教得出就教）；②课程用语表增词提案（写进 findings）；③并入本批某提名定义改写绕开（末位；不得换指——改写后的定义必须仍指同一对象，不得为绕开出处把名字换成另一个东西）。";
        let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let _v2 = set_env(REVIEW_V2_SWITCH_ENV, "on");
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let _context = set_env(REVIEW_CONTEXT_V2_SWITCH_ENV, "on");

        let _off = crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, Some("off"));
        let off_arm = concept_review_system();
        assert!(off_arm.contains(BASE_MENU), "off 臂修法菜单基线原样");
        assert!(!off_arm.contains("不得换指"), "off 臂零新句：{}", off_arm);
        drop(_off);
        let _unset = crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, None);
        let unset_arm = concept_review_system();
        assert!(
            unset_arm.contains(ORDERED_MENU),
            "未设 = 缺省 on（sf14 正式 A/B 达标——收尾提交翻 on）：{unset_arm}"
        );
        drop(_unset);
        let _on = crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, Some("on"));
        let on_arm = concept_review_system();
        assert_eq!(
            unset_arm,
            on_arm,
            "未设臂 = on 臂（缺省 on——sf14 正式 A/B 达标）"
        );
        assert!(on_arm.contains(ORDERED_MENU), "on 臂新修法菜单：{}", on_arm);
        assert!(!on_arm.contains(BASE_MENU), "on 臂不再有旧菜单");
        assert_eq!(
            on_arm.replace(ORDERED_MENU, BASE_MENU),
            off_arm,
            "off 臂 = on 臂换回旧菜单（基线逐字节钉）"
        );
        for prompt in [&on_arm, &off_arm] {
            assert!(
                !prompt.contains("声明面正向提及且出处已覆盖")
                    && !prompt.contains("这些词不是登记缺口"),
                "退役措辞不得带回（rs3 退役钉）"
            );
        }
    }

    /// sf14 教练面开关两臂：on = 「铸名≠供给」条尾新增两条——改写定义绕开
    /// 出处不得换指 + scope/intent 承诺动作的批内兄弟禁供给
    ///（candidate-coach-system.txt 真模型探针验证文本逐字；落点在概念纪律段，
    /// 不接声明面条款行尾——u04 replace 锚「也不要堆砌同义边界表述。
    /// \n- 道位配平」不受扰）；off = 逐字节基线（差分钉：on 臂减两条 ==
    /// off 臂）。未设 = 缺省 on（sf14 正式 A/B 达标——收尾提交翻 on）。
    /// u04 交互场：anti_loop on + 禁换指 on 时
    /// 两处插入并存（各自 replace 锚互不干扰）。env 是进程全局态：`#[serial]`。
    #[test]
    #[serial_test::serial]
    fn no_reference_swap_switch_gates_the_coach_no_swap_and_sibling_supply_clauses() {
        const BULLETS: &str = "\n- 改写定义绕开出处时不得换指：改写后的定义必须仍指同一对象——把『自然数』改写成『记号』这类为过门换指的写法等于教错，宁可单列提名。\n- scope/intent 里承诺要做的动作同样不得由批内兄弟供给——同批无先后，承诺的动作本批就要能自洽（教它、或留待下一批并从 scope 里如实收窄）。";
        let _anti_off = set_env(ANTI_LOOP_SWITCH_ENV, "off");
        let _off = crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, Some("off"));
        let off_arm = coach_system();
        assert!(!off_arm.contains("不得换指"), "off 臂零新条");
        assert!(!off_arm.contains("批内兄弟供给"), "off 臂零兄弟约束条");
        assert!(
            off_arm.contains("改写绕开") && off_arm.contains("单列提名"),
            "定义原子性条款「改写绕开」「单列提名」永不删（growth_contract 钉）"
        );
        drop(_off);
        let _unset = crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, None);
        let unset_arm = coach_system();
        assert!(
            unset_arm.contains(BULLETS),
            "未设 = 缺省 on（sf14 正式 A/B 达标——收尾提交翻 on）：{unset_arm}"
        );
        drop(_unset);
        let _on = crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, Some("on"));
        let on_arm = coach_system();
        assert_eq!(
            unset_arm,
            on_arm,
            "未设臂 = on 臂（缺省 on——sf14 正式 A/B 达标）"
        );
        assert!(on_arm.contains(BULLETS), "on 臂两条新增：{}", on_arm);
        assert_eq!(
            on_arm.replace(BULLETS, ""),
            off_arm,
            "off 臂 = on 臂减两条（基线逐字节钉）"
        );
        // u04 交互场：anti_loop 恢复 on（缺省），u04 bullet 与 sf14 两条并存。
        let _anti_on = set_env(ANTI_LOOP_SWITCH_ENV, "on");
        let both = coach_system();
        assert!(both.contains("边界只写一次"), "u04 条款照常在位：{}", both);
        assert!(
            both.contains("不得换指") && both.contains("批内兄弟供给"),
            "sf14 两条照常在位"
        );
    }

    // ── ac6-1 基础语域（NOMI_LEARNING_BASIS_REGISTER）与 scope 自洽条款
    //（NOMI_LEARNING_SCOPE_SELF_CONSISTENT）──提示词四组合矩阵：开关×声明
    // 在场。零基础不回归是机械保证：off 或未声明臂 = 逐字节基线（差分钉）。

    /// scope 自洽条款（Q31）的逐字文本与插入弹（锚「- 道位配平：道（本质
    /// 理解）」——u04 插入后仍恰一次出现）。
    const SCOPE_SELF_CONSISTENT_BULLET: &str =
        "- scope 自洽：排除项不得是本节点正面内容绕不开的近邻概念；绕不开的概念写进正向范围，排除只写真正不教的侧面。\n";

    /// ac6-1 ①③（off 臂 / 未声明臂零回归）：开关 off（无论声明在与否）与
    /// 开关 on 但声明未声明，system 与基线逐字节相同；基线本身含三段现行
    /// 「日常经验切口」原文（字节锚）。
    #[test]
    #[serial_test::serial]
    fn basis_register_off_and_undeclared_arms_are_byte_identical_baseline() {
        let _anti = set_env(ANTI_LOOP_SWITCH_ENV, "on");
        let _swap = set_env(NO_REFERENCE_SWAP_SWITCH_ENV, "on");
        let _scope_off = crate::switch_env_guard(SCOPE_SELF_CONSISTENT_SWITCH_ENV, None);
        let _basis_off = crate::switch_env_guard(BASIS_REGISTER_SWITCH_ENV, None);
        let baseline = coach_system();
        // 开关 off + 声明在场 == 基线（逐字节）。
        assert_eq!(
            coach_system_for(true),
            baseline,
            "开关 off + 声明在场 = 逐字节基线（零基础课不回归）"
        );
        // 开关 off + 声明缺席 == 基线。
        assert_eq!(coach_system_for(false), baseline, "开关 off + 未声明 = 逐字节基线");
        drop(_basis_off);
        let _basis_on = crate::switch_env_guard(BASIS_REGISTER_SWITCH_ENV, Some("on"));
        // 开关 on + 未声明 == 基线（ac6-1 测试③：未声明 + on 与 off 逐字节一致）。
        assert_eq!(
            coach_system_for(false),
            baseline,
            "开关 on + 未声明 = 逐字节基线（无基础可条件化）"
        );
        assert_eq!(coach_system(), baseline, "no-arg 入口恒基线（探针回放缝）");
        // 基线含三段现行「日常经验切口」原文（字节锚——现行文案逐字在位）。
        assert!(baseline.contains(DAILY_PURPOSE_ANCHOR), "{baseline}");
        assert!(baseline.contains(DAILY_BULLET_ANCHOR), "{baseline}");
        assert!(baseline.contains(DAILY_CHECK_ANCHOR), "{baseline}");
        // 基线不含任何领域语域 / scope 自洽 / 领域切口词面。
        for marker in ["领域切口", "不要求课程外日常经验", "面向已有该基础", "scope 自洽"] {
            assert!(
                !baseline.contains(marker),
                "基线不得出现「{marker}」"
            );
        }
    }

    /// ac6-1 ①（on 臂 = 声明在场 + 开关 on）：三段「日常经验切口」换成领域
    /// 切口——purpose 从学习者已熟悉的本领域现象/公式/工程场景/实验事实
    /// 引入、不要求课程外日常经验、找不到领域切口不视为不合格；标题纪律
    /// 尾段（类比不进标题）两臂逐字保留。差分钉：on 臂 = off 臂做恰三次
    /// 锚替换（其余字节恒同）。
    #[test]
    #[serial_test::serial]
    fn basis_register_on_with_declared_basis_swaps_daily_experience_for_domain() {
        let _anti = set_env(ANTI_LOOP_SWITCH_ENV, "on");
        let _swap = set_env(NO_REFERENCE_SWAP_SWITCH_ENV, "on");
        let _scope_off = crate::switch_env_guard(SCOPE_SELF_CONSISTENT_SWITCH_ENV, None);
        let _basis_on = crate::switch_env_guard(BASIS_REGISTER_SWITCH_ENV, Some("on"));
        let off_arm = coach_system_for(false);
        let on_arm = coach_system_for(true);
        // on 臂含三段领域切口替换文，不含现行三段原文。
        assert!(on_arm.contains(DAILY_PURPOSE_DOMAIN), "{}", on_arm);
        assert!(on_arm.contains(DAILY_BULLET_DOMAIN), "{on_arm}");
        assert!(on_arm.contains(DAILY_CHECK_DOMAIN), "{on_arm}");
        assert!(!on_arm.contains(DAILY_PURPOSE_ANCHOR), "on 臂不得残留现行 purpose 字段原文");
        assert!(!on_arm.contains(DAILY_BULLET_ANCHOR), "on 臂不得残留现行切口条原文");
        assert!(!on_arm.contains(DAILY_CHECK_ANCHOR), "on 臂不得残留现行自查第 6 条原文");
        assert!(
            !on_arm.contains("找不到日常经验切口的节点不合格"),
            "on 臂不得残留日常经验硬判据"
        );
        // 标题纪律尾段两臂都在（语域条件化不动标题纪律）。
        assert!(on_arm.contains("不得进标题"), "{on_arm}");
        // 差分钉：on 臂 = off 臂做恰三次锚替换——除三段外逐字节恒同。
        assert_eq!(
            on_arm,
            off_arm
                .replace(DAILY_PURPOSE_ANCHOR, DAILY_PURPOSE_DOMAIN)
                .replace(DAILY_BULLET_ANCHOR, DAILY_BULLET_DOMAIN)
                .replace(DAILY_CHECK_ANCHOR, DAILY_CHECK_DOMAIN),
            "on 臂 = off 臂 + 恰三次锚替换（其余字节恒同）"
        );
    }

    /// ac6-1 ④（scope 自洽条款开关独立生效，与语域开关和声明在场无关）：
    /// SCOPE on → 教练 system（no-arg / 未声明 / 在场三入口）都含条款；off →
    /// 都不含。差分钉：on 臂 = off 臂 + 恰一次条款插入；落点在 scope 规则
    /// 处（声明面条款之后、道位配平条之前）；与 u04「边界只写一次」并存时
    /// 两条款共存且语序不变。
    #[test]
    #[serial_test::serial]
    fn scope_self_consistent_clause_is_switch_gated_and_basis_independent() {
        let _anti = set_env(ANTI_LOOP_SWITCH_ENV, "on");
        let _swap = set_env(NO_REFERENCE_SWAP_SWITCH_ENV, "on");
        let _basis_on = crate::switch_env_guard(BASIS_REGISTER_SWITCH_ENV, Some("on"));
        let _scope_on = crate::switch_env_guard(SCOPE_SELF_CONSISTENT_SWITCH_ENV, Some("on"));
        let coach_no_arg = coach_system();
        let for_false = coach_system_for(false);
        let for_true = coach_system_for(true);
        for (name, prompt) in [
            ("no-arg", &coach_no_arg),
            ("未声明", &for_false),
            ("在场", &for_true),
        ] {
            assert!(
                prompt.contains(SCOPE_SELF_CONSISTENT_BULLET),
                "SCOPE on 时{name}臂须含 scope 自洽条款：{prompt}"
            );
        }
        // 落点：声明面条款之后、道位配平条之前。
        let declaration_idx = for_true.find("也不要堆砌同义边界表述").expect("声明面条款尾在场");
        let clause_idx = for_true.find(SCOPE_SELF_CONSISTENT_BULLET).expect("条款在场");
        let tier_idx = for_true.find("- 道位配平：道（本质理解）").expect("道位配平条在场");
        assert!(
            declaration_idx < clause_idx && clause_idx < tier_idx,
            "条款插在 scope 规则处：declaration={declaration_idx} clause={clause_idx} tier={tier_idx}"
        );
        // 差分钉：off 臂 = on 臂减恰一次条款弹（其余字节恒同）。
        drop(_scope_on);
        let _scope_off = crate::switch_env_guard(SCOPE_SELF_CONSISTENT_SWITCH_ENV, None);
        let off_arm = coach_system_for(true);
        assert!(
            !off_arm.contains(SCOPE_SELF_CONSISTENT_BULLET),
            "off 臂零条款：{off_arm}"
        );
        assert_eq!(
            for_true.replace(SCOPE_SELF_CONSISTENT_BULLET, ""),
            off_arm,
            "off 臂 = on 臂减恰一次条款插入（基线逐字节钉）"
        );
        // u04 交互场已固定 anti_loop=on：边界只写一次与 scope 自洽并存。
        let _scope_on2 = crate::switch_env_guard(SCOPE_SELF_CONSISTENT_SWITCH_ENV, Some("on"));
        let both = coach_system_for(true);
        assert!(both.contains("边界只写一次"), "u04 条款照常在位：{both}");
        assert!(both.contains(SCOPE_SELF_CONSISTENT_BULLET), "scope 自洽条款照常在位");
    }


    /// m3 挂号表臂：评审系统提示词织入表格条款——判据①改「按表核对」（V2
    /// 框定/四入口措辞保留为表的语义说明）+ 输出契约段（来源四值/逐字规则/
    /// 机械执法语义）。条款覆盖短语断言：改词表/删条款 = 本测试红。
    #[test]
    #[serial_test::serial]
    fn provenance_arm_weaves_the_table_contract_into_the_review_prompt() {
        let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let _v2 = set_env(REVIEW_V2_SWITCH_ENV, "on");
        let system = concept_review_system();
        for phrase in [
            // 表键与来源四值（缺失承重）。
            "term_provenance",
            "已教|已会声明|自教|常识|缺失",
            // 判据①程序句（V2 框定措辞保留为语义说明）。
            "逐词落行",
            "登记表外名词",
            "批内提名本身不是出处",
            "内嵌的上位词同样在审",
            // 机械核对条款的提示词面：循环自证/本批提名不当已教出处/缺失
            // 自认通道/逐字落地/全覆盖/结论无效。
            "循环自证",
            // p01 自证显性化：自查式禁令提到条款头部（真机病历首轮仍犯）。
            "自教行 ref ≠ 本行 concept",
            "自己不能证明自己",
            "恒无效",
            "本批产出不是已教出处",
            "洗成常识",
            "逐字取自该提名定义原文",
            "至少一行",
            "结论无效",
        ] {
            assert!(system.contains(phrase), "挂号表臂缺「{phrase}」");
        }
        // rs2（learnhub #252）：同形词盲区注记退役——常识行撞名池由机械归一
        // 接手（provenance::validate_term_provenance 三前提改判+findings 留
        // 痕），提示词不再教模型自己绕。
        assert!(
            !system.contains("同形词盲区"),
            "同形词条款已退役，不得回潜"
        );
        // 表臂不出现 V1 旧并句（V1 把「随批铸名」算出处，与表矛盾）。
        assert!(!system.contains("三处皆无的名词"));

        // off 臂零表条款：不要求表 = k07 后行为（提示词与机械校验都不在）。
        let _off = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let plain = concept_review_system();
        for phrase in ["term_provenance", "已教|已会声明|自教|常识|缺失", "逐词落行"] {
            assert!(!plain.contains(phrase), "off 臂不得出现「{phrase}」");
        }
        assert!(plain.contains("登记表外名词"), "off 臂照常走 V2 措辞");
    }

    /// k07 挂号 finding 走通 j09 warn 留痕通道的解析面：pass 结论附带的
    /// findings（挂号类 issue）原样透出，不阻断批次。
    #[tokio::test]
    async fn concept_review_passes_registration_findings_through() {
        struct Fixed(std::sync::Mutex<Option<String>>);
        #[async_trait::async_trait]
        impl LearningCompleter for Fixed {
            async fn complete(
                &self,
                _: Option<(&str, &str)>,
                _: &str,
                _: &str,
                _: u32,
            ) -> Result<String, nomifun_common::AppError> {
                unreachable!("review only uses the json seam")
            }
            async fn complete_json_with_thinking(
                &self,
                _: Option<(&str, &str)>,
                _: &str,
                _: &str,
                _: u32,
                _: Option<f32>,
            ) -> Result<String, nomifun_common::AppError> {
                self.0
                    .lock()
                    .unwrap()
                    .take()
                    .ok_or_else(|| nomifun_common::AppError::Internal("script exhausted".into()))
            }
        }
        let reply = serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "findings": [{
                "node": "校准研磨度",
                "field": "mints",
                "issue": "概念名内嵌的上位词「研磨度」未在册、无人教，按概念处理属挂号缺失（疑似数据面缺概念）",
                "advice": "补教「研磨度」或把该节点并入已教概念"
            }]
        });
        let completer = Fixed(std::sync::Mutex::new(Some(
            serde_json::to_string(&reply).unwrap(),
        )));
        let batch = batch_of(vec![node("校准研磨度", vec![], vec![])]);
        let review =
            concept_review(&completer, None, &batch, &CoachContext::default(), "", &[], &[], false, &review_gate(), "").await;
        assert!(review.problems.is_empty(), "pass 不阻断：{review:?}");
        assert_eq!(review.findings.len(), 1, "{review:?}");
        assert!(review.findings[0].issue.contains("内嵌的上位词"));
        assert_eq!(review.findings[0].node, "校准研磨度");
    }

    // ── 评审挂号表 term_provenance（m3）：恰一次带死因重试 → Degraded ──────

    /// 脚本化评审 completer：按序吐回包并记录每次 prompt（重试反馈的死因
    /// 断言面）。
    struct ScriptedReview(std::sync::Mutex<(std::vec::IntoIter<String>, Vec<String>)>);
    /// r01 传输失败 harness：前 `errs` 次调用返回 Timeout（不消费队列），
    /// 其后照 ScriptedReview 供稿。
    struct FlakyReview(
        std::sync::Mutex<(usize, std::vec::IntoIter<String>, Vec<String>)>,
    );
    #[async_trait::async_trait]
    impl LearningCompleter for FlakyReview {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("review only uses the json seam")
        }
        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            let mut guard = self.0.lock().unwrap();
            guard.2.push(format!("{system}\n\x1f{user}"));
            if guard.0 > 0 {
                guard.0 -= 1;
                return Err(nomifun_common::AppError::Timeout(
                    "评审调用传输失败（测试注入）".into(),
                ));
            }
            guard
                .1
                .next()
                .ok_or_else(|| nomifun_common::AppError::Internal("script exhausted".into()))
        }
    }
    #[async_trait::async_trait]
    impl LearningCompleter for ScriptedReview {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("review only uses the json seam")
        }
        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            let mut guard = self.0.lock().unwrap();
            guard.1.push(format!("{system}\n\x1f{user}"));
            guard
                .0
                .next()
                .ok_or_else(|| nomifun_common::AppError::Internal("script exhausted".into()))
        }
    }

    /// 挂号表集成测试批：节点 teaches「所有权」（自教域），铸名「借用」
    /// （定义含 所有权/引用/作用域）。
    fn review_batch_with_mint() -> ProposedBatch {
        ProposedBatch {
            nodes: vec![node("判读借用", vec![reference("所有权", ConceptTier::Know)], vec![])],
            mints: vec![ConceptMint {
                canonical: "借用".into(),
                aliases: Vec::new(),
                definition: "所有权不变式下多读一写：引用随作用域在编译期检查。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        }
    }

    fn pass_with_table(rows: serde_json::Value) -> String {
        serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "term_provenance": rows,
        }))
        .unwrap()
    }

    // ── sf13 夹具回放（评审整路）────────────────────────────────────────

    /// sf13 票面夹具（真机 pg1 咖啡课第 1 批，与 provenance 单测同一份
    /// `include_str!` 资产，原文未改）。
    fn sf13_fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../../../docs/tracker/learning-stability-foundation/assets/sf13-pg1-batch1-provenance-fixture.json"
        ))
        .expect("票面夹具可解析")
    }

    /// 夹具批：5 铸名 + 5 节点（teaches = 各自提名，assumes = 粉水比记法）。
    fn sf13_batch() -> ProposedBatch {
        let batch = &sf13_fixture()["batch_1"];
        let mints = batch["mints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|mint| ConceptMint {
                canonical: mint["canonical"].as_str().unwrap().to_owned(),
                aliases: mint["aliases"]
                    .as_array()
                    .map(|aliases| {
                        aliases
                            .iter()
                            .map(|alias| alias.as_str().unwrap().to_owned())
                            .collect()
                    })
                    .unwrap_or_default(),
                definition: mint["definition"].as_str().unwrap().to_owned(),
                source: None,
            })
            .collect();
        let nodes = batch["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| ProposedNode {
                title: node["title"].as_str().unwrap().to_owned(),
                purpose: "p".into(),
                intent: String::new(),
                scope: String::new(),
                est: Some(20),
                difficulty: None,
                teaches: node["teaches"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|name| ConceptRefInput {
                        name: name.as_str().unwrap().to_owned(),
                        tier: ConceptTier::Know,
                    })
                    .collect(),
                assumes: node["assumes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|name| ConceptRefInput {
                        name: name.as_str().unwrap().to_owned(),
                        tier: ConceptTier::Know,
                    })
                    .collect(),
            })
            .collect();
        ProposedBatch { nodes, mints, new_aliases: Vec::new(), note: String::new() }
    }

    /// 夹具评审回包（attempt_1 原样表，行 0/2/9 不改）+ pass 结论。
    fn sf13_attempt_1_reply() -> String {
        serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "term_provenance": sf13_fixture()["batch_1"]["review_attempt_1"]["term_provenance"],
        }))
        .unwrap()
    }

    /// sf13 夹具回放（staged 档）：行 0/2 循环自证按行作废——首轮回包原样
    /// 被接受（零重试、零降级），`voided_circular == 2`，被作废行经 findings
    /// 留痕（field = `provenance_voided`），行 9 伪已教 report-only 留痕。
    /// 修复前：首回合整表 Err → 恰一次带死因重试 → attempt_2 仍败 →
    /// Degraded 放行且评审实际没做（票面 G12 病历）。
    #[tokio::test]
    #[serial_test::serial]
    async fn sf13_fixture_attempt_1_is_accepted_with_voided_circular_rows() {
        let _provenance = crate::switch_env_guard(REVIEW_PROVENANCE_SWITCH_ENV, None);
        let _void = crate::switch_env_guard(crate::switches::PROVENANCE_VOID_CIRCULAR_SWITCH_ENV, None);
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![sf13_attempt_1_reply()].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &sf13_batch(),
            &CoachContext::default(),
            "",
            &["粉水比记法".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 1, "作废后首轮回包被接受，零重试：{prompts:?}");
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(!review.degraded, "零降级：{review:?}");
        let provenance = &review.provenance;
        assert_eq!(provenance.rows, 23, "夹具表 23 行：{provenance:?}");
        assert_eq!(provenance.invalid, 0, "{provenance:?}");
        assert_eq!(provenance.retried, 0, "{provenance:?}");
        assert_eq!(provenance.voided_circular, 2, "行 0/2 循环自证作废：{provenance:?}");
        // R-d 留痕：被作废行逐条 findings，field = provenance_voided。
        let voided_findings: Vec<_> = review
            .findings
            .iter()
            .filter(|finding| finding.field == "provenance_voided")
            .collect();
        assert_eq!(voided_findings.len(), 2, "{review:?}");
        assert!(
            voided_findings.iter().all(|finding| finding.issue.contains("循环自证")),
            "{voided_findings:?}"
        );
        assert!(
            review.findings.iter().any(|finding| finding.issue.contains("一次冲煮中注入的全部水")),
            "作废留痕点名 term：{review:?}"
        );
        // 行 9 伪已教（ref = 本批其它提名）report-only 留痕（Stage 1 报告模式缝）。
        assert!(
            review
                .findings
                .iter()
                .any(|finding| finding.field == "term_provenance"
                    && finding.issue.contains("目标总水量")),
            "行 9 report-only 留痕：{review:?}"
        );
    }

    /// sf13 开关 off = 基线逐字节（评审整路）：同一首轮回包回到整表 Err →
    /// 恰一次带死因重试，次轮反馈文案逐字点名循环自证（rs2 死因原样）。
    #[tokio::test]
    #[serial_test::serial]
    async fn sf13_switch_off_replays_baseline_circular_retry() {
        let _provenance = crate::switch_env_guard(REVIEW_PROVENANCE_SWITCH_ENV, None);
        let _void = crate::switch_env_guard(
            crate::switches::PROVENANCE_VOID_CIRCULAR_SWITCH_ENV,
            Some("off"),
        );
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                sf13_attempt_1_reply(),
                // 次轮 = 夹具的带死因重试回包（attempt_2 原文——真机死因
                // 重试把第 0 行循环自证原样保留、其余行大改「缺失」）。
                serde_json::to_string(&serde_json::json!({
                    "verdict": "pass",
                    "problems": [],
                    "term_provenance":
                        sf13_fixture()["batch_1"]["review_attempt_2_after_death_cause_retry"]["term_provenance"],
                }))
                .unwrap(),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &sf13_batch(),
            &CoachContext::default(),
            "",
            &["粉水比记法".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "off 臂首回合整表 Err → 恰一次重试：{prompts:?}");
        assert!(
            prompts[1].contains("循环自证") && prompts[1].contains("指向提名概念自身"),
            "次轮反馈文案逐字等于基线死因：{}",
            prompts[1]
        );
        assert!(review.problems.is_empty(), "{review:?}");
        // 两连败 → Degraded 保守放行：真机病历读数逐字段复现（夹具 note：
        // rows=0 invalid=2 retried=1 degraded=true）——off 臂 = 基线逐字节。
        assert!(review.degraded, "{review:?}");
        assert_eq!(review.provenance.rows, 0, "{review:?}");
        assert_eq!(review.provenance.voided_circular, 0, "off 臂零作废：{review:?}");
        assert_eq!(review.provenance.invalid, 2, "两连败：{review:?}");
        assert_eq!(review.provenance.retried, 1);
    }

    /// sf16：缺失行落账（concept_review 级）。打回轮的挂号表缺失行（自认
    /// 无出处）经 findings 留痕（field = `missing-row`，issue 用「」引概念
    /// 名，node 填批内教该概念的节点标题）——此前随被拒批整批丢弃。同一张
    /// 表里的自落行（term == concept）走 sf13 行级作废：缺失行取**作废过滤
    /// 后的存活行**，被作废行不产缺失行留痕（它的留痕是 `provenance_voided`）。
    #[tokio::test]
    #[serial_test::serial]
    async fn sf16_missing_rows_are_ledgered_as_findings_on_rejection() {
        let _provenance = crate::switch_env_guard(REVIEW_PROVENANCE_SWITCH_ENV, None);
        let _void =
            crate::switch_env_guard(crate::switches::PROVENANCE_VOID_CIRCULAR_SWITCH_ENV, None);
        let batch = ProposedBatch {
            nodes: vec![ProposedNode {
                title: "闷蒸基础".into(),
                purpose: "p".into(),
                intent: String::new(),
                scope: String::new(),
                est: Some(15),
                difficulty: None,
                teaches: vec![ConceptRefInput { name: "闷蒸".into(), tier: ConceptTier::Know }],
                assumes: vec![ConceptRefInput {
                    name: "向量基础".into(),
                    tier: ConceptTier::Know,
                }],
            }],
            mints: vec![ConceptMint {
                canonical: "闷蒸".into(),
                aliases: Vec::new(),
                definition: "注水后静置排气的过程".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        // 打回轮：缺失行（闷蒸/静置排气）+ 自落行（闷蒸/闷蒸——sf13 行级作
        // 废）。缺失行 + reject 自洽（放行会被机械校验直接 Err）。
        let reply = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                {"node": "闷蒸基础", "field": "teaches",
                 "issue": "「闷蒸」在已教账中没出现，本批内容依赖它",
                 "advice": "先教或先挂号闷蒸"}
            ],
            "term_provenance": [
                {"concept": "闷蒸", "term": "静置排气", "source": "缺失"},
                {"concept": "闷蒸", "term": "闷蒸", "source": "自教", "ref": "闷蒸"}
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![reply].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &["向量基础".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        // 打回：problems 原样上抛（缺失行不打 problems——留痕通道独立）。
        assert_eq!(review.problems.len(), 1, "{review:?}");
        assert!(!review.degraded, "表有效，零降级：{review:?}");
        // sf16 R-a：缺失行经 findings 留痕（field = missing-row）。
        let missing: Vec<_> = review
            .findings
            .iter()
            .filter(|finding| finding.field == "missing-row")
            .collect();
        assert_eq!(missing.len(), 1, "缺失行逐行留痕：{review:?}");
        assert_eq!(missing[0].node, "闷蒸基础", "node 填批内教该概念的节点标题：{missing:?}");
        assert!(
            missing[0].issue.contains("「闷蒸」"),
            "issue 用「」引概念名（gap_resolved 靠它退休）：{}",
            missing[0].issue
        );
        assert!(
            missing[0].issue.contains("静置排气"),
            "issue 点名缺失的名词：{}",
            missing[0].issue
        );
        // sf13 联动：被作废的自落行不产缺失行留痕——它的留痕是
        // provenance_voided；作废读数照记。
        assert!(
            review
                .findings
                .iter()
                .all(|finding| finding.field != "missing-row"
                    || !finding.issue.contains("自落")),
            "被作废行不是缺失行留痕：{review:?}"
        );
        assert_eq!(review.provenance.voided_circular, 1, "自落行按行作废：{review:?}");
        assert!(
            review
                .findings
                .iter()
                .any(|finding| finding.field == "provenance_voided"),
            "被作废行走 sf13 留痕：{review:?}"
        );
    }

    fn legal_table() -> serde_json::Value {
        serde_json::json!([
            { "concept": "借用", "term": "所有权", "source": "已教", "ref": "所有权" },
            { "concept": "借用", "term": "作用域", "source": "常识" }
        ])
    }

    /// 环境守卫：评审开关是进程全局态（`#[serial]` 互斥 + Drop 恢复原值）。
    fn set_env(env_var: &'static str, value: &str) -> impl Drop {
        struct Restore(&'static str, Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.1.take() {
                    Some(value) => unsafe { std::env::set_var(self.0, value) },
                    None => unsafe { std::env::remove_var(self.0) },
                }
            }
        }
        let previous = std::env::var(env_var).ok();
        unsafe { std::env::set_var(env_var, value) };
        Restore(env_var, previous)
    }

    /// u02 分账 harness：按序弹出 `Result`（Err = 传输失败注入、Ok = 回包），
    /// 每次调用记录 system\x1fuser——传输失败与违约可任意交错排布。
    struct ScriptedResults(
        std::sync::Mutex<(std::vec::IntoIter<Result<String, nomifun_common::AppError>>, Vec<String>)>,
    );
    #[async_trait::async_trait]
    impl LearningCompleter for ScriptedResults {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("review only uses the json seam")
        }
        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            let mut guard = self.0.lock().unwrap();
            guard.1.push(format!("{system}\n\x1f{user}"));
            guard
                .0
                .next()
                .unwrap_or_else(|| Err(nomifun_common::AppError::Internal("script exhausted".into())))
        }
    }

    /// 评审调用的缺省 gate（f1）：零错误零锚——既有评审测试的缺省装配。
    fn review_gate() -> GateOutcome {
        GateOutcome::default()
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn missing_table_retries_once_then_degrades_with_finding() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                serde_json::to_string(&serde_json::json!({ "verdict": "pass", "problems": [] })).unwrap(),
                serde_json::to_string(&serde_json::json!({ "verdict": "pass", "problems": [] })).unwrap(),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        // Degraded 保守放行：零 problems（评审器故障 ≠ 批缺陷），降级留痕
        // 走 findings（调用方落 j09 通道 → k02 水位消费）。
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.reuse.is_empty(), "{review:?}");
        assert_eq!(review.findings.len(), 1, "降级必须留痕：{review:?}");
        assert!(
            review.findings[0].issue.contains("Degraded") && review.findings[0].issue.contains("缺挂号表行"),
            "留痕带死因：{:?}",
            review.findings[0]
        );
        assert_eq!(
            review.provenance,
            provenance::ProvenanceReadout { rows: 0, invalid: 2, retried: 1, degraded: true, external_hits: 0, normalized: 0, stage1_label: Some("covered-enforce"), ..Default::default() }
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "重试恰一次：{prompts:?}");
        assert!(prompts[1].contains("缺挂号表行"), "次轮须携带死因：{}", prompts[1]);
        assert!(prompts[1].contains("挂号表不可用"), "次轮须点名挂号表：{}", prompts[1]);
    }

    /// p01 自证显性化的真机病历同形钉（run-1793828585963 call2：`{concept:
    /// 手冲器具功能, term:滤杯, source:自教, ref:手冲器具功能}` ref = concept
    /// 自身，禁令条款在场仍首轮犯 → 死因重试烧掉 303s）：自教 ref 指向本行
    /// concept 自身的响应被拒，反馈文案点名循环自证，次轮修正恢复。
    #[tokio::test]
    #[serial_test::serial]
    async fn self_taught_ref_at_own_concept_retries_with_circular_death_cause() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let bad = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "term_provenance": [
                { "concept": "借用", "term": "所有权", "source": "自教", "ref": "借用" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![bad, pass_with_table(legal_table())].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "{review:?}");
        assert_eq!(review.provenance.rows, 2, "次轮修正恢复：{review:?}");
        assert_eq!(review.provenance.invalid, 1, "首轮循环自证被拒");
        assert_eq!(review.provenance.retried, 1, "带死因重试恰一次");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "重试恰一次：{prompts:?}");
        assert!(
            prompts[1].contains("循环自证") && prompts[1].contains("指向提名概念自身"),
            "次轮反馈文案点名循环自证：{}",
            prompts[1]
        );
    }

    /// rs2（learnhub #252 裁决 B 平移）红绿样（rs5 病历②「次数同形」随身
    /// 夹具随本票落地）：常识行撞名池（同形异义，计数义撞已教概念义）在
    /// 旧语义下整份作废重掷——归一语义下机械改判已教 ref=次数、findings
    /// 留痕（node="批"）、单轮结论可用零重掷。
    #[tokio::test]
    #[serial_test::serial]
    async fn counting_homograph_pool_hit_normalizes_without_retry_and_leaves_findings() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![pass_with_table(serde_json::json!([
                { "concept": "多项式", "term": "次数", "source": "常识" }
            ]))]
            .into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: Vec::new(),
            mints: vec![ConceptMint {
                canonical: "多项式".into(),
                aliases: Vec::new(),
                definition: "由变量与系数经加减乘与正整数次幂构成，次数取各项次数的最大值。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &["次数".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "归一后结论可用不重掷：{review:?}");
        assert_eq!(
            completer.0.lock().unwrap().1.len(),
            1,
            "零重掷（旧语义下该形态整份作废重掷）"
        );
        assert_eq!(review.provenance.normalized, 1, "归一行数进读数：{review:?}");
        assert_eq!(review.findings.len(), 1, "改判逐条进 findings：{review:?}");
        assert_eq!(review.findings[0].node, "批", "批级意见不点名节点：{review:?}");
        assert!(
            review.findings[0].issue.contains("次数")
                && review.findings[0].issue.contains("已教")
                && review.findings[0].issue.contains("ref=次数"),
            "finding 点名 term 与改判后 source/ref：{:?}",
            review.findings[0]
        );
    }

    /// rs5 病历①随身夹具（随本票落地；输出契约负例原文同形——run-
    /// 1793828585963 病历的滤杯案）：自教行 ref 指向提名自身的循环自证
    /// 仍走死因重试恰一次——归一只认常识行，自教行伪不在归一域。
    #[tokio::test]
    #[serial_test::serial]
    async fn filter_cup_circular_self_reference_still_retries() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let bad = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "term_provenance": [
                { "concept": "手冲器具功能", "term": "滤杯", "source": "自教", "ref": "手冲器具功能" }
            ]
        }))
        .unwrap();
        let good = pass_with_table(serde_json::json!([
            { "concept": "手冲器具功能", "term": "滤杯", "source": "常识" }
        ]));
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![bad, good].into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: Vec::new(),
            mints: vec![ConceptMint {
                canonical: "手冲器具功能".into(),
                aliases: Vec::new(),
                definition: "手冲器具功能由滤杯、水柱与注水手法共同决定。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "次轮修正恢复：{review:?}");
        assert_eq!(review.provenance.rows, 1, "{review:?}");
        assert_eq!(review.provenance.invalid, 1, "首轮循环自证被拒");
        assert_eq!(review.provenance.retried, 1, "带死因重试恰一次");
        assert_eq!(review.provenance.normalized, 0, "自教行伪不得归一：{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "循环自证仍须重试：{prompts:?}");
        assert!(
            prompts[1].contains("循环自证"),
            "次轮反馈文案点名循环自证：{}",
            prompts[1]
        );
    }

    /// rs2（上游 #252 :2178 形态平移）：带 ref 的常识行撞名池仍 Err 重试
    /// ——归一前提 ref 为空不成立，次轮反馈点名「不得带 ref」。
    #[tokio::test]
    #[serial_test::serial]
    async fn common_sense_row_with_ref_and_pool_hit_retries_once() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let bad = pass_with_table(serde_json::json!([
            { "concept": "借用", "term": "所有权", "source": "常识", "ref": "借用" }
        ]));
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![bad, pass_with_table(legal_table())].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "次轮修正恢复：{review:?}");
        assert_eq!(review.provenance.rows, 2, "{review:?}");
        assert_eq!(review.provenance.normalized, 0, "带 ref 行不得归一：{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "带 ref 的常识行仍须重试");
        assert!(
            prompts[1].contains("不得带 ref"),
            "次轮反馈须指名常识行不得带 ref：{}",
            prompts[1]
        );
    }

    // ── 复用命中锚接线（f1；A1/A3）──────────────────────────────────────────

    /// f1：机械锚注入块随 user 消息进评审（只含 external_anchors_mech，来源
    /// 注记），行 concept 锚定锚 canonical 放行，external_hits 进读数。
    #[tokio::test]
    #[serial_test::serial]
    async fn mech_anchors_inject_and_release_anchored_row_concept() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let mut gate = review_gate();
        gate.external_anchors_mech = vec![ExternalAnchor {
            name: "percent".into(),
            concept_id: "01JANCHORXXXXXXXXXXXXXXXXXX".into(),
            canonical: "门口判读".into(),
            source: AnchorSource::DirectHost,
        }];
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![pass_with_table(serde_json::json!([
                { "concept": "借用", "term": "所有权", "source": "已教", "ref": "所有权" },
                { "concept": "门口判读", "term": "门口判读", "source": "已教", "ref": "门口判读" }
            ]))]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned(), "门口判读".to_owned()],
            &[],
            false,
            &gate,
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.findings.is_empty(), "锚放行不留痕：{review:?}");
        assert_eq!(review.provenance.rows, 2, "{review:?}");
        assert_eq!(review.provenance.external_hits, 1, "锚命中行进读数");
        let prompts = &completer.0.lock().unwrap().1;
        assert!(
            prompts[0].contains("【本批复用命中")
                && prompts[0].contains("门口判读（定义直定复用）"),
            "机械锚注入块随 user 消息：{}",
            prompts[0]
        );
    }

    /// f1（A1 第三源）：评审 reuse[] 核验通过 → 锚入放行域——零机械锚时
    /// 同样放行行 concept = 宿主正名的挂号行；注入块不出现（A3：reuse 是
    /// 响应后才可核验的量，不入块）。
    #[tokio::test]
    #[serial_test::serial]
    async fn reuse_ruling_anchor_releases_row_concept_without_mech() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let host = "01JHOSTAAAAAAAAAAAAAAAAAAAAAA";
        let mut gate = review_gate();
        gate.nominations = vec![NominationPlan {
            name: "借用".into(),
            direct_host: None,
            candidates: Vec::new(),
            evidence: Vec::new(),
        }];
        gate.registry_concept_ids = [host.to_owned()].into_iter().collect();
        gate.mint_registry = vec![defnear::RegistryEntry {
            concept_id: host.into(),
            canonical: "线性组合".into(),
            definition: String::new(),
            active_aliases: Vec::new(),
        }];
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![serde_json::to_string(&serde_json::json!({
                "verdict": "pass",
                "reuse": [{ "name": "借用", "concept_id": host }],
                "term_provenance": [
                    { "concept": "借用", "term": "所有权", "source": "已教", "ref": "所有权" },
                    { "concept": "线性组合", "term": "作用域", "source": "常识" }
                ]
            }))
            .unwrap()]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned(), "线性组合".to_owned()],
            &[],
            false,
            &gate,
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.findings.is_empty(), "{review:?}");
        assert_eq!(review.provenance.rows, 2, "{review:?}");
        assert_eq!(review.provenance.external_hits, 1, "reuse 锚放行且计数");
        let prompts = &completer.0.lock().unwrap().1;
        assert!(
            !prompts[0].contains("【本批复用命中"),
            "reuse 锚不入注入块（A3）：{}",
            prompts[0]
        );
    }

    /// f1（A1 代价面 + A2）：reuse 编造 concept_id → 锚不入集，其挂号行照
    /// 拒一轮（死因带存量指引）；次轮修正恢复——指引使重试可满足。
    #[tokio::test]
    #[serial_test::serial]
    async fn fabricated_reuse_id_leaves_row_unanchored_until_retry() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let mut gate = review_gate();
        gate.nominations = vec![NominationPlan {
            name: "借用".into(),
            direct_host: None,
            candidates: Vec::new(),
            evidence: Vec::new(),
        }];
        let bad = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "reuse": [{ "name": "借用", "concept_id": "01JGHOSTXXXXXXXXXXXXXXXXXXXX" }],
            "term_provenance": [
                { "concept": "借用", "term": "所有权", "source": "已教", "ref": "所有权" },
                { "concept": "线性组合", "term": "作用域", "source": "常识" }
            ]
        }))
        .unwrap();
        let good = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "term_provenance": [
                { "concept": "借用", "term": "所有权", "source": "已教", "ref": "所有权" },
                { "concept": "借用", "term": "作用域", "source": "常识" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![bad, good].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &gate,
            "",
        )
        .await;
        assert!(review.problems.is_empty() && review.findings.is_empty(), "{review:?}");
        assert_eq!(review.provenance.rows, 2, "{review:?}");
        assert_eq!(review.provenance.invalid, 1, "首轮锚域拒绝");
        assert_eq!(review.provenance.retried, 1);
        assert_eq!(
            review.provenance.external_hits, 0,
            "编造锚不入集，末表零锚命中"
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert!(
            prompts[1].contains("不在批内提名，也不在本批复用命中"),
            "死因带存量指引：{}",
            prompts[1]
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn first_invalid_second_valid_recovers_with_rows() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                serde_json::to_string(&serde_json::json!({ "verdict": "pass", "problems": [] })).unwrap(),
                pass_with_table(legal_table()),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.findings.is_empty(), "恢复则不留痕：{review:?}");
        assert_eq!(
            review.provenance,
            provenance::ProvenanceReadout { rows: 2, invalid: 1, retried: 1, degraded: false, external_hits: 0, normalized: 0, stage1_label: Some("covered-enforce"), ..Default::default() }
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn off_arm_requires_no_table_and_makes_one_call() {
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                serde_json::to_string(&serde_json::json!({ "verdict": "pass", "problems": [] })).unwrap(),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        // off 臂 = k07 后行为：不要求表、不做机械校验，缺表照常放行。
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.findings.is_empty(), "{review:?}");
        assert_eq!(
            review.provenance,
            provenance::ProvenanceReadout::default(),
            "off 臂零校验零读数"
        );
        assert_eq!(completer.0.lock().unwrap().1.len(), 1, "off 臂单次调用");
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn unparseable_source_word_is_a_retryable_table_defect() {
        // 词表外 source = 机械校验看不到的表伪形态（serde 解析失败），与行伪
        // 同路：恰一次带死因重试。
        let _env = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                pass_with_table(serde_json::json!([
                    { "concept": "借用", "term": "作用域", "source": "大概会" }
                ])),
                pass_with_table(legal_table()),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.findings.is_empty(), "次轮干净结论恢复：{review:?}");
        assert_eq!(
            review.provenance,
            provenance::ProvenanceReadout { rows: 2, invalid: 1, retried: 1, degraded: false, external_hits: 0, normalized: 0, stage1_label: Some("covered-enforce"), ..Default::default() }
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert!(
            prompts[1].contains("挂号表不可用"),
            "次轮须携带表形状缺陷死因：{}",
            prompts[1]
        );
    }

    #[test]
    #[serial_test::serial]
    fn provenance_switch_value_predicate_follows_off_convention() {
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => unsafe { std::env::set_var(REVIEW_PROVENANCE_SWITCH_ENV, value) },
                    None => unsafe { std::env::remove_var(REVIEW_PROVENANCE_SWITCH_ENV) },
                }
            }
        }
        let _restore = Restore(std::env::var(REVIEW_PROVENANCE_SWITCH_ENV).ok());
        for value in ["off", "OFF", "0", "false", " False "] {
            assert!(is_review_provenance_disabled_value(value), "{value:?} 关闭");
        }
        for value in ["on", "1", "true", "", "disable"] {
            assert!(!is_review_provenance_disabled_value(value), "{value:?} 不关闭");
        }
        // 未设 = 开启（默认臂）。
        unsafe { std::env::remove_var(REVIEW_PROVENANCE_SWITCH_ENV) };
        assert!(review_provenance_enabled());
        unsafe { std::env::set_var(REVIEW_PROVENANCE_SWITCH_ENV, "off") };
        assert!(!review_provenance_enabled());
    }

    // ── 评审碎片裁决面（m9 补接）：独立清单独立校验，两档分流 ─────────────

    /// 碎片契约织入评审系统提示词（挂号表两臂皆织——碎片面与挂号表面正交；
    /// 碎片面 off = 整面休眠零条款）。条款覆盖短语断言：删条款/改词表 = 红。
    /// absorb-8 z02：词表三值 + 行形状 source 字段 + 范围外裁决规则与机械核。
    #[test]
    #[serial_test::serial]
    fn fragment_arm_weaves_the_verdict_contract_into_the_review_prompt() {
        let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let system = concept_review_system();
        for phrase in [
            "碎片裁决 fragments——输出硬约束",
            "噪声|名词|范围外",
            "每个片段都要有显式裁决",
            "子串互含也算处置",
            "判名词却放行 = 自相矛盾",
            "结论无效",
            "宁滥勿缺",
            "\"source\": \"definition|node_title|intent|scope\"",
            "同词多标签任取其一",
            // rs3（learnhub #213）：p01 噪声「声明面正向提及且出处已覆盖」
            // 散文自证出口退役——正向提及回归范围外(b) + 正向快路机械核。
            "本批教出可指认的正向声明",
            "正向快路",
            "本批教出名集",
            "快路只收紧",
            "快路不中且三条不满足任一",
            // rs3（learnhub #218）未来提及边界句：路线图提及判噪声不作
            // 范围外；核心概念借句声明本课角色按名词处置。
            "未来提及边界",
            "判**噪声**，不作「范围外」",
            "按**名词**处置——查无出处照打",
            "不重复找出处",
            // p01 清单瘦身的 prompt 配套：合并渲染 + 一行覆盖多源。
            "同词多源合并为一行",
            "每个词一行",
            "覆盖它的全部来源行",
            "写『不教积分』不是使用积分",
            "只出现在标题/定义里的正向用词不构成边界声明",
            "范围外的机械核",
            "引任一边界来源即可",
            "逐字命中本批某节点对应字段",
        ] {
            assert!(system.contains(phrase), "碎片臂缺「{phrase}」");
        }
        // p01 噪声出口退役钉（rs3）：散文自证出口不得残留（正向提及回归
        // 范围外(b)+快路机械核，噪声回归纯切词/元语言义）。
        assert!(
            !system.contains("声明面正向提及且出处已覆盖")
                && !system.contains("这些词不是登记缺口"),
            "p01 噪声「声明面正向提及」出口已退役，契约不得残留"
        );
        // 挂号表两臂同织（正交面，off 挂号表不牵连碎片）。
        let _provenance_off = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let v1_arm = concept_review_system();
        assert!(
            v1_arm.contains("碎片裁决 fragments——输出硬约束"),
            "挂号表 off 臂照常织碎片契约"
        );
        assert!(v1_arm.contains("advice 范围（点修守卫对齐）"), "m5 条款不动");
        // p01 共用出处条款只随挂号表面织入：off 臂提示词里不存在
        // term_provenance，条款不得泄漏（空指向即噪声）。
        assert!(
            !v1_arm.contains("不重复找出处") && !v1_arm.contains("term_provenance"),
            "挂号表 off 臂不带共用出处条款"
        );

        // 碎片面 off = 零条款（挂号表条款不随碎片面走；三值词表与范围外
        // 裁决规则同条款一起消失——off 臂 = 面前行为）。
        let _fragments_off = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "off");
        let plain = concept_review_system();
        for phrase in ["碎片裁决 fragments", "噪声|名词", "范围外", "机械点名清单"] {
            assert!(!plain.contains(phrase), "碎片 off 臂不得出现「{phrase}」");
        }
        assert!(plain.contains("advice 范围（点修守卫对齐）"), "m5 条款恒在");
    }

    /// 判据①框定面补 intent/scope（absorb-8 z02）+ 边界声明豁免条款（范围外
    /// 点名≠引用——防判据①与范围外裁决互相矛盾打乒乓）。条款覆盖短语断言。
    #[test]
    #[serial_test::serial]
    fn criterion_one_frames_intent_scope_and_forgives_boundary_mentions() {
        let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let system = concept_review_system();
        for phrase in [
            "节点标题与 purpose、每节点的 intent/scope 声明，以及随批 mints",
            "scope/intent 划出的边界不是无出处缺口",
            "不构成对该词的引用",
            "出处核对不得因它在本节点无出处而打回",
        ] {
            assert!(system.contains(phrase), "判据①缺「{phrase}」");
        }
        // 判据①旧版（V1 off 臂）逐字保留——本票不动它（off 臂 = 改版前措辞）。
        // V1 臂 = 挂号表 off + V2 off（provenance on 恒走 V2，与 V2 开关无关）。
        let _provenance_off = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let _v2_off = set_env(crate::learning_graph::REVIEW_V2_SWITCH_ENV, "off");
        let plain = concept_review_system();
        assert!(
            plain.contains("节点标题与 purpose 里出现的每个领域名词"),
            "V1 并句措辞不动"
        );
        assert!(
            !plain.contains("scope/intent 划出的边界不是无出处缺口"),
            "V1 臂不带新条款"
        );
    }

    /// 范围外裁决端到端（absorb-8 z02 病历形态，learnhub
    /// `out_of_scope_multi_source_term_accepts_any_boundary_citation` 同缝）：
    /// 同词双源清单（intent+scope），裁决行报 scope 判范围外 = 干净放行，
    /// 读数记 rows；单行硬比会核伪的形态在此全链路通过。
    #[tokio::test]
    #[serial_test::serial]
    async fn out_of_scope_boundary_citation_passes_clean_end_to_end() {
        use fragment_verdict::FragmentSource;
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let reply = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "term_provenance": [],
            "fragments": [
                { "term": "方程", "verdict": "范围外", "source": "scope", "note": "scope 原文「不引入方程」" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![reply].into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不做展开与化简，不引入方程")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![
            fragment_verdict::NameFragment { term: "方程".into(), source: FragmentSource::Intent },
            fragment_verdict::NameFragment { term: "方程".into(), source: FragmentSource::Scope },
        ];
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &naming,
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "范围外放行不打回：{review:?}");
        assert!(review.findings.is_empty(), "零留痕：{review:?}");
        assert_eq!(
            review.fragments,
            fragment_verdict::FragmentReadout {
                fragments: 1,
                rows: 1,
                unhandled: 0,
                degraded: false,
                verdicts: fragment_verdict::FragmentVerdictCounts {
                    noise: 0,
                    noun: 0,
                    out_of_scope: 1
                },
                by_source: fragment_verdict::FragmentSourceCounts {
                    definition: 0,
                    node_title: 0,
                    intent: 1,
                    scope: 1
                },
            },
            "读数 fragments 口径 = 合并后行数（跨源同词一行）、单裁决行放行；sf19：分布落范围外桶、分源计 intent+scope 两行：{review:?}"
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert!(
            prompts[0].contains("1. 方程 [intent][scope]"),
            "跨源同词合并一行多标签渲染：{}",
            prompts[0]
        );
    }

    /// 范围外机械核失败（行报非边界来源）：结论不可用——恰一次带死因重试
    /// （次轮反馈指名死因），仍败 = Degraded 保守放行留痕（与「名词却放行」
    /// 同缝）。
    #[tokio::test]
    #[serial_test::serial]
    async fn out_of_scope_machine_check_failure_retries_then_degrades() {
        use fragment_verdict::FragmentSource;
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let bad = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "fragments": [
                { "term": "方程", "verdict": "范围外", "source": "definition", "note": "定义里提过方程" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![bad.clone(), bad].into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不引入方程")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![
            fragment_verdict::NameFragment { term: "方程".into(), source: FragmentSource::Intent },
            fragment_verdict::NameFragment { term: "方程".into(), source: FragmentSource::Scope },
        ];
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &naming,
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "Degraded 保守放行：{review:?}");
        assert_eq!(review.findings.len(), 1, "降级必须留痕：{review:?}");
        assert_eq!(review.findings[0].field, "fragments", "{:?}", review.findings[0]);
        assert!(review.fragments.degraded, "{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "重试恰一次：{prompts:?}");
        assert!(
            prompts[1].contains("碎片裁决不可用") && prompts[1].contains("非 intent/scope"),
            "次轮须携带范围外机械核死因：{}",
            prompts[1]
        );
    }

    /// r01 病历同形（run-1793859632428）：批级意见（node 空串）的 reject
    /// 回包是合法结论——评审被尊重，不再触发契约违约降级。
    #[tokio::test]
    #[serial_test::serial]
    async fn empty_node_batch_level_reject_is_honored() {
        let reply = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "", "field": "mints", "issue": "提名定义预设的构件概念无出处", "advice": "并入某节点 teaches 自教" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((vec![reply].into_iter(), Vec::new())));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("辨认绿茶：凭未发酵这一条从茶叶里认出绿茶", "建立绿茶辨识", "不教红茶发酵")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert_eq!(review.problems.len(), 1, "批级意见 reject 被尊重：{review:?}");
        assert!(!review.degraded, "合法回包不降级：{review:?}");
        assert!(review.findings.is_empty(), "无缺席留痕：{review:?}");
    }

    /// r01 C：回包契约违约（issue 空串）恰一次带死因重试——次轮反馈携带
    /// 违约条目文摘，重试救回则结论被尊重。
    #[tokio::test]
    #[serial_test::serial]
    async fn contract_violation_retries_with_death_cause_then_rescues() {
        let bad = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "", "field": "mints", "issue": "", "advice": "a" }
            ]
        }))
        .unwrap();
        let good = serde_json::to_string(&serde_json::json!({ "verdict": "pass" })).unwrap();
        let completer =
            ScriptedReview(std::sync::Mutex::new((vec![bad, good].into_iter(), Vec::new())));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("x", "i", "s")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "重试救回：{review:?}");
        assert!(!review.degraded, "{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "恰一次重试：{prompts:?}");
        assert!(
            prompts[1].contains("【评审缺席重试】")
                && prompts[1].contains("ng.review.problems"),
            "次轮须携带违约条目死因：{}",
            prompts[1]
        );
    }

    /// rs5 ③病历夹具（learnhub #169 三角形批同形，reject 方向钉）：「三角形」
    /// 定义折入未在册名词（线段/内角）判**名词**——problems 必须指名折叠
    /// 名词，方向 = 打回（结论被尊重，不降级不重试；不锁挂号表行完备性：
    /// 本夹具挂号表面 off，碎片裁决独立核）。
    #[tokio::test]
    #[serial_test::serial]
    async fn triangle_definition_folding_into_unregistered_nouns_is_rejected() {
        let _provenance_off = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let reply = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "", "field": "mints", "issue": "「三角形」定义折入未在册名词「线段」「内角」，查无出处",
                  "advice": "并入本批某提名定义改写绕开，或并入某节点 teaches 挂号自教" }
            ],
            "fragments": [
                { "term": "线段", "verdict": "名词", "note": "定义折入的构件名词，查无出处" },
                { "term": "内角", "verdict": "名词", "note": "定义折入的构件名词，查无出处" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((vec![reply].into_iter(), Vec::new())));
        let batch = ProposedBatch {
            nodes: vec![node("判读三角形", vec![], vec![])],
            mints: vec![ConceptMint {
                canonical: "三角形".into(),
                aliases: Vec::new(),
                definition: "由三条线段围成的图形，内角和是 180 度。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段"), naming_frag("内角")],
            false,
            &review_gate(),
            "",
        )
        .await;
        // reject 方向：problems 原样透出且指名两个折叠名词；无降级留痕、
        // 单轮出闸（名词裁决 + 指名自洽，不吃重试）。
        assert_eq!(review.problems.len(), 1, "打回方向：{review:?}");
        assert!(
            review.problems[0].issue.contains("线段") && review.problems[0].issue.contains("内角"),
            "problems 指名折叠名词：{:?}",
            review.problems[0]
        );
        assert!(!review.degraded, "{review:?}");
        assert!(review.findings.is_empty(), "无缺席/未处置留痕：{review:?}");
        assert_eq!(
            review.fragments,
            fragment_verdict::FragmentReadout {
                fragments: 2,
                rows: 2,
                unhandled: 0,
                degraded: false,
                verdicts: fragment_verdict::FragmentVerdictCounts {
                    noise: 0,
                    noun: 2,
                    out_of_scope: 0
                },
                by_source: fragment_verdict::FragmentSourceCounts {
                    definition: 2,
                    node_title: 0,
                    intent: 0,
                    scope: 0
                },
            },
            "{review:?}"
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 1, "自洽结论单轮出闸：{prompts:?}");
    }

    /// rs5 ④病历夹具（learnhub 11-17 59,617 字符呓语同形）：评审把思考写成
    /// 意识流回包（超长非 JSON 散文，「We need answer JSON」式开头）→
    /// parse-fail → 死因重试恰一次 → 合法回包救回（Degraded 不触发）。
    #[tokio::test]
    #[serial_test::serial]
    async fn rambling_non_json_reply_retries_once_with_death_cause_then_recovers() {
        let _provenance_off = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        // 几 KB 长中文散文（真机病历 59k 的机制等价物，无需等长）：无任何
        // JSON 对象边界——意识流把六份输出契约揉进思考直接外吐。
        let mut ramble =
            String::from("We need answer JSON 我先把这一批的学习点从根源上重新审视一遍，");
        for _ in 0..80 {
            ramble.push_str(
                "拾起手冲器具的流速差异要从研磨度说起，温度计的读数窗口决定了闷蒸时长的判断，\
                 而滤纸的绕流路径又反过来约束了注水手法的选择余地，",
            );
        }
        let legal = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "fragments": [ { "term": "线段", "verdict": "噪声", "note": "切词碎片" } ]
        }))
        .unwrap();
        let completer =
            ScriptedReview(std::sync::Mutex::new((vec![ramble, legal].into_iter(), Vec::new())));
        let batch = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段")],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "救回不阻断：{review:?}");
        assert!(!review.degraded, "合法回包救回，Degraded 不触发：{review:?}");
        assert!(!review.fragments.degraded, "{review:?}");
        assert_eq!(review.fragments.rows, 1, "救回结论照常消费：{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "死因重试恰一次：{prompts:?}");
        assert!(
            prompts[1].contains("【评审缺席重试】")
                && prompts[1].contains("评审回包不是单个 JSON 对象"),
            "次轮携带 parse-fail 死因：{}",
            prompts[1]
        );
    }

    /// r01 C：违约两连 → Degraded 保守放行 + findings 留痕 + degraded 信号。
    #[tokio::test]
    #[serial_test::serial]
    async fn contract_violation_twice_degrades_with_trail_and_signal() {
        let bad = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "", "field": "mints", "issue": "", "advice": "a" }
            ]
        }))
        .unwrap();
        let completer =
            ScriptedReview(std::sync::Mutex::new((vec![bad.clone(), bad].into_iter(), Vec::new())));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("x", "i", "s")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "Degraded 保守放行：{review:?}");
        assert!(review.degraded, "降级信号必须在场：{review:?}");
        assert_eq!(review.findings.len(), 1, "留痕恰一条：{review:?}");
        assert_eq!(review.findings[0].field, "review", "{:?}", review.findings[0]);
        assert!(
            review.findings[0].issue.contains("评审缺席") && review.findings[0].issue.contains("Degraded"),
            "留痕带缺席语义与死因：{:?}",
            review.findings[0]
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "重试恰一次后降级：{prompts:?}");
    }

    /// r01 C：评审调用传输失败恰一次重试救回（传输失败不占点修预算）。
    #[tokio::test]
    #[serial_test::serial]
    async fn transport_failure_retries_then_rescues() {
        let good = serde_json::to_string(&serde_json::json!({ "verdict": "pass" })).unwrap();
        let completer = FlakyReview(std::sync::Mutex::new((
            1,
            vec![good].into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("x", "i", "s")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "重试救回：{review:?}");
        assert!(!review.degraded, "{review:?}");
        let prompts = &completer.0.lock().unwrap().2;
        assert_eq!(prompts.len(), 2, "恰一次重试：{prompts:?}");
        assert!(
            prompts[1].contains("评审调用失败"),
            "次轮须携带传输死因：{}",
            prompts[1]
        );
    }

    /// r01 C：传输失败两连 → Degraded 保守放行 + 留痕 + 信号（读数面不再
    /// 把「评审缺席」伪装成「评审通过」——真机病历 run-1793858439491）。
    #[tokio::test]
    #[serial_test::serial]
    async fn transport_failure_twice_degrades_with_signal() {
        let completer = FlakyReview(std::sync::Mutex::new((usize::MAX, vec![].into_iter(), Vec::new())));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("x", "i", "s")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "Degraded 保守放行：{review:?}");
        assert!(review.degraded, "降级信号必须在场：{review:?}");
        assert_eq!(review.findings.len(), 1, "留痕恰一条：{review:?}");
        assert!(review.findings[0].issue.contains("评审调用失败"), "{:?}", review.findings[0]);
        let prompts = &completer.0.lock().unwrap().2;
        assert_eq!(prompts.len(), 2, "重试恰一次后降级：{prompts:?}");
    }

    // ── u02：评审重试按失败原因分账 + 超时话术 + 降级保全 problems ──────────

    /// u02 分账（超时→违约各一次仍救回，真机 run-1793951137445 第 3 轮病历
    /// 同形）：传输失败走**独立额度**与新话术（无回包可修正——不再套「修正
    /// 违约处」句），违约重试沿用现话术；两额度互不占用。
    #[tokio::test]
    #[serial_test::serial]
    async fn transport_then_contract_failure_each_retry_once_and_recover() {
        let _prov = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let _frag = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "off");
        let good = serde_json::to_string(&serde_json::json!({ "verdict": "pass" })).unwrap();
        let completer = ScriptedResults(std::sync::Mutex::new((
            vec![
                // 任意传输失败即可触发传输重试分支——本测试不依赖超时值。
                Err(nomifun_common::AppError::Timeout(
                    "coach call timed out".into(),
                )),
                Ok("not json".to_owned()),
                Ok(good),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("x", "i", "s")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer, None, &batch, &CoachContext::default(), "", &[], &[], false, &review_gate(),
            "",
        )
        .await;
        assert!(!review.degraded, "两额度各用一次仍救回：{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 3, "超时一次 + 违约一次 + 救回：{prompts:?}");
        assert!(
            prompts[1].contains("【评审调用失败重试】"),
            "传输重试独立话术：{}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("没有收到回包——请完整重新评审本批"),
            "传输话术给「完整重评」出口：{}",
            prompts[1]
        );
        assert!(
            !prompts[1].contains("修正上一轮回包的违约处"),
            "无回包可修正，不套违约句：{}",
            prompts[1]
        );
        assert!(
            prompts[2].contains("【评审缺席重试】") && prompts[2].contains("修正上一轮回包的违约处"),
            "违约重试沿用现话术：{}",
            prompts[2]
        );
    }

    /// u02 分账镜像（违约→超时各一次仍救回）：两额度任意交错各自恰一次。
    #[tokio::test]
    #[serial_test::serial]
    async fn contract_then_transport_failure_each_retry_once_and_recover() {
        let _prov = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let _frag = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "off");
        let good = serde_json::to_string(&serde_json::json!({ "verdict": "pass" })).unwrap();
        let completer = ScriptedResults(std::sync::Mutex::new((
            vec![
                Ok("not json".to_owned()),
                // 任意传输失败即可——本测试不依赖超时值。
                Err(nomifun_common::AppError::Timeout(
                    "coach call timed out".into(),
                )),
                Ok(good),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("x", "i", "s")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let review = concept_review(
            &completer, None, &batch, &CoachContext::default(), "", &[], &[], false, &review_gate(),
            "",
        )
        .await;
        assert!(!review.degraded, "{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 3, "{prompts:?}");
        assert!(
            prompts[1].contains("【评审缺席重试】"),
            "违约轮先走现话术：{}",
            prompts[1]
        );
        assert!(
            prompts[2].contains("【评审调用失败重试】"),
            "传输轮走独立话术与额度：{}",
            prompts[2]
        );
    }

    /// u02 降级保全：最后一次**成功解析**的 verdict 的 problems 在降级时逐
    /// 条转 findings（field=`review_problems`，issue 以「降级前评审已提出：」
    /// 开头，node/advice 保留）；放行语义不变（零 problems、degraded 信号在
    /// 场、降级留痕本体仍在）——真机 run-1793859632428 吞 6 条硬伤 / 病历同形。
    #[tokio::test]
    #[serial_test::serial]
    async fn degraded_outcome_preserves_last_parsed_problems_as_findings() {
        let _prov = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let reject_no_table = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "判读借用", "field": "teaches",
                  "issue": "「借用」缺可核查的不变式语境", "advice": "补挂 assumes" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![reject_no_table.clone(), reject_no_table].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.degraded, "挂号表两连败降级：{review:?}");
        assert!(review.problems.is_empty(), "Degraded 保守放行：{review:?}");
        let preserved: Vec<_> = review
            .findings
            .iter()
            .filter(|finding| finding.field == "review_problems")
            .collect();
        assert_eq!(preserved.len(), 1, "problems 转 findings：{review:?}");
        assert!(
            preserved[0].issue.starts_with("降级前评审已提出："),
            "{:?}",
            preserved[0]
        );
        assert!(preserved[0].issue.contains("缺可核查的不变式语境"));
        assert_eq!(preserved[0].node, "判读借用", "node 保留");
        assert_eq!(preserved[0].advice, "补挂 assumes", "advice 保留");
        assert!(
            review
                .findings
                .iter()
                .any(|finding| finding.field == "term_provenance" && finding.issue.contains("Degraded")),
            "降级留痕本体仍在：{review:?}"
        );
    }

    /// 碎片面开关取值判定（off/0/false；未设 = 开启）。
    #[test]
    #[serial_test::serial]
    fn fragments_switch_predicate_follows_off_convention() {
        for value in ["off", "OFF", "0", "false", " False "] {
            assert!(is_review_fragments_disabled_value(value), "{value:?} 关闭");
        }
        for value in ["on", "1", "true", "", "disable"] {
            assert!(!is_review_fragments_disabled_value(value), "{value:?} 不关闭");
        }
        let _on = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        assert!(review_fragments_enabled());
        drop(_on);
        let _off = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "off");
        assert!(!review_fragments_enabled());
        unsafe { std::env::remove_var(REVIEW_FRAGMENTS_SWITCH_ENV) };
        assert!(review_fragments_enabled(), "未设 = 开启（默认臂）");
    }

    /// 每片段都有处置（噪声裁决）→ 干净放行：零 findings 零 problems，读数
    /// 记 total/rows；点名清单随 user 消息注入（编号行 + 空表明示句）。
    #[tokio::test]
    #[serial_test::serial]
    async fn every_disposed_fragment_passes_clean() {
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let reply = serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "fragments": [
                { "term": "线段", "verdict": "噪声", "note": "切词碎片" },
                { "term": "内角", "verdict": "噪声", "note": "元语言组合" }
            ]
        });
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![serde_json::to_string(&reply).unwrap()].into_iter(),
            Vec::new(),
        )));
        let batch = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段"), naming_frag("内角")],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "{review:?}");
        assert!(review.findings.is_empty(), "全覆盖零留痕：{review:?}");
        assert_eq!(
            review.fragments,
            fragment_verdict::FragmentReadout {
                fragments: 2,
                rows: 2,
                unhandled: 0,
                degraded: false,
                verdicts: fragment_verdict::FragmentVerdictCounts {
                    noise: 2,
                    noun: 0,
                    out_of_scope: 0
                },
                by_source: fragment_verdict::FragmentSourceCounts {
                    definition: 2,
                    node_title: 0,
                    intent: 0,
                    scope: 0
                },
            }
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert!(prompts[0].contains("【机械点名清单"), "点名清单随 user 注入：{}", prompts[0]);
        assert!(
            prompts[0].contains("1. 线段 [definition]") && prompts[0].contains("2. 内角 [definition]"),
            "点名清单行带来源标记：{}",
            prompts[0]
        );
        assert!(prompts[0].contains("碎片裁决 fragments"), "系统提示词带契约：{}", prompts[0]);
    }

    /// 未处置片段（缺省 report-only 臂）：逐条降 findings（j09 通道 → k02
    /// 水位消费），不打回批——零 problems，读数记 unhandled。
    #[tokio::test]
    #[serial_test::serial]
    async fn missing_disposition_lands_report_only_finding() {
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                serde_json::to_string(&serde_json::json!({ "verdict": "pass", "problems": [] }))
                    .unwrap(),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let batch = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段"), naming_frag("内角")],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "report-only 不打回：{review:?}");
        assert_eq!(review.findings.len(), 2, "未处置逐条留痕：{review:?}");
        for finding in &review.findings {
            assert_eq!(finding.field, "fragments");
            assert!(finding.issue.contains("未处置"), "{finding:?}");
            assert!(finding.node.is_empty(), "批级意见不点名节点");
        }
        assert_eq!(
            review.fragments,
            fragment_verdict::FragmentReadout {
                fragments: 2,
                rows: 0,
                unhandled: 2,
                degraded: false,
                // 无裁决行 = 三值分布恒零桶；分源计数只看机械清单（与处置无
                // 关），两行 definition 照计。
                verdicts: fragment_verdict::FragmentVerdictCounts {
                    noise: 0,
                    noun: 0,
                    out_of_scope: 0
                },
                by_source: fragment_verdict::FragmentSourceCounts {
                    definition: 2,
                    node_title: 0,
                    intent: 0,
                    scope: 0
                },
            }
        );
    }

    /// enforce 臂（服务面注入 fragment_enforce=true——开关读数在调用方，
    /// 不经进程 env）：未处置片段合成打回问题（L1 级门失败，走既有重裁
    /// 回路），findings 不重复留痕；全处置时 enforce 臂不误伤（干净结论
    /// 照常放行）。
    #[tokio::test]
    #[serial_test::serial]
    async fn enforce_arm_synthesizes_rejection_for_unhandled_fragments() {
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let unhandled_reply = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "fragments": [{ "term": "线段", "verdict": "噪声", "note": "切词碎片" }]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![unhandled_reply].into_iter(),
            Vec::new(),
        )));
        let batch = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段"), naming_frag("内角")],
            true,
            &review_gate(),
            "",
        )
        .await;
        assert_eq!(review.problems.len(), 1, "未处置合成打回问题：{review:?}");
        assert!(
            review.problems[0].issue.contains("内角") && review.problems[0].issue.contains("未有着落"),
            "{:?}",
            review.problems[0]
        );
        assert!(review.problems[0].node.is_empty(), "批级意见不点名节点");
        assert!(review.findings.is_empty(), "enforce 臂不重复降 findings：{review:?}");
        assert_eq!(review.fragments.unhandled, 1, "{review:?}");

        // 全处置 = enforce 臂零误伤。
        let disposed_reply = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "fragments": [
                { "term": "线段", "verdict": "噪声", "note": "切词碎片" },
                { "term": "内角", "verdict": "噪声", "note": "元语言组合" }
            ]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![disposed_reply].into_iter(),
            Vec::new(),
        )));
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段"), naming_frag("内角")],
            true,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "全处置不误伤：{review:?}");
        assert!(review.findings.is_empty(), "{review:?}");
    }

    /// 「名词」判决自相矛盾（判名词却放行）：结论不可用——恰一次带死因重试
    /// （次轮带碎片死因与补裁决纪律），仍败 = Degraded 保守放行，留痕走
    /// field=fragments 的 findings 行。
    #[tokio::test]
    #[serial_test::serial]
    async fn noun_verdict_contradiction_retries_once_then_degrades() {
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let contradictory = serde_json::to_string(&serde_json::json!({
            "verdict": "pass",
            "problems": [],
            "fragments": [{ "term": "线段", "verdict": "名词", "note": "构件名词" }]
        }))
        .unwrap();
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![contradictory.clone(), contradictory].into_iter(),
            Vec::new(),
        )));
        let batch = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段")],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty(), "Degraded 保守放行：{review:?}");
        assert_eq!(review.findings.len(), 1, "降级必须留痕：{review:?}");
        assert_eq!(review.findings[0].field, "fragments", "{:?}", review.findings[0]);
        assert!(
            review.findings[0].issue.contains("Degraded") && review.findings[0].issue.contains("判「名词」"),
            "留痕带死因：{:?}",
            review.findings[0]
        );
        assert!(review.fragments.degraded, "{review:?}");
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 2, "重试恰一次：{prompts:?}");
        assert!(
            prompts[1].contains("碎片裁决不可用") && prompts[1].contains("判「名词」"),
            "次轮须携带碎片死因：{}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("补齐被点名的片段处置"),
            "次轮带碎片重试纪律：{}",
            prompts[1]
        );
    }

    /// 旧包容缺（serde default）：存量评审形态不带 fragments 键——非空点名
    /// 清单下按未处置分流（report-only 留痕），解析照常成功不降级。
    #[tokio::test]
    #[serial_test::serial]
    async fn legacy_reply_without_fragments_key_is_tolerated() {
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "on");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                serde_json::to_string(&serde_json::json!({
                    "verdict": "pass",
                    "term_provenance": [
                        { "concept": "借用", "term": "所有权", "source": "已教", "ref": "所有权" }
                    ]
                }))
                .unwrap(),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let batch = review_batch_with_mint();
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &["所有权".to_owned()],
            &[naming_frag("线段")],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(
            review.provenance.rows == 1 && !review.provenance.degraded,
            "挂号表面照常工作：{review:?}"
        );
        assert_eq!(review.findings.len(), 1, "碎片按未处置 report-only：{review:?}");
        assert!(review.findings[0].issue.contains("线段"), "{review:?}");
    }

    /// 碎片面 off = 整面休眠：非空点名清单不注入、不校验、不落 findings，
    /// 单次调用，读数恒零（off 臂 = 面前行为）。
    #[tokio::test]
    #[serial_test::serial]
    async fn fragments_off_arm_is_fully_inert() {
        let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, "off");
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec![
                serde_json::to_string(&serde_json::json!({ "verdict": "pass", "problems": [] }))
                    .unwrap(),
            ]
            .into_iter(),
            Vec::new(),
        )));
        let batch = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let review = concept_review(
            &completer,
            None,
            &batch,
            &CoachContext::default(),
            "",
            &[],
            &[naming_frag("线段")],
            false,
            &review_gate(),
            "",
        )
        .await;
        assert!(review.problems.is_empty() && review.findings.is_empty(), "{review:?}");
        assert_eq!(
            review.fragments,
            fragment_verdict::FragmentReadout::default(),
            "off 臂零校验零读数"
        );
        let prompts = &completer.0.lock().unwrap().1;
        assert_eq!(prompts.len(), 1, "off 臂单次调用");
        assert!(!prompts[0].contains("机械点名清单"), "不注入清单：{}", prompts[0]);
        assert!(!prompts[0].contains("碎片裁决 fragments"), "不带契约：{}", prompts[0]);
    }

    /// advice 范围条款（m5 #175A，learnhub node-growth-review「advice 范围
    /// (点修守卫对齐)」同构）：两臂（挂号表 on/off）同织——条款管 problems
    /// 输出形状，与挂号表面正交。条款覆盖短语断言：删条款/改措辞 = 本测试红。
    #[test]
    #[serial_test::serial]
    fn advice_scope_clause_is_in_both_review_arms() {
        let _on = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let system = concept_review_system();
        for phrase in [
            "advice 范围（点修守卫对齐）",
            "该条问题的 `node` 必须填那个节点的标题",
            "批级意见不点名任何节点",
            "advice 文字里提到的节点名不构成点名",
            "只动随批 mints / new_aliases 提名自身",
        ] {
            assert!(system.contains(phrase), "on 臂缺「{phrase}」");
        }
        let _off = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "off");
        let plain = concept_review_system();
        for phrase in [
            "advice 范围（点修守卫对齐）",
            "批级意见不点名任何节点",
            "advice 文字里提到的节点名不构成点名",
        ] {
            assert!(plain.contains(phrase), "off 臂缺「{phrase}」");
        }
    }

    /// 有状态复审开关（m5 #175C）：取值判定只认 off/0/false；未设 = 开启。
    #[test]
    #[serial_test::serial]
    fn review_state_switch_predicate_follows_off_convention() {
        for value in ["off", "OFF", "0", "false", " False "] {
            assert!(is_review_state_disabled_value(value), "{value:?} 关闭");
        }
        for value in ["on", "1", "true", "", "disable"] {
            assert!(!is_review_state_disabled_value(value), "{value:?} 不关闭");
        }
        let _restore = set_env(REVIEW_STATE_SWITCH_ENV, "on");
        assert!(review_state_enabled());
        drop(_restore);
        let _off = set_env(REVIEW_STATE_SWITCH_ENV, "off");
        assert!(!review_state_enabled());
        unsafe { std::env::remove_var(REVIEW_STATE_SWITCH_ENV) };
        assert!(review_state_enabled(), "未设 = 开启（默认臂）");
    }

    /// 重排提示词（m5 #175A/#175C）：点名集定义句恒在（#175A 模型面，两臂
    /// 同文）；前轮评审意见段随 `prior_review` 非空注入（独立段 + 反乒乓纪
    /// 律句 + 往返记录原文），空 = 零注入、字节回到既有形态（off 臂面）。
    #[tokio::test]
    async fn redraft_prompt_carries_point_name_clause_and_prior_review_section() {
        let history = "第 1 轮评审打回：\n- [teaches] 用定义计算极限: 缺前提（建议：补挂 assumes）";
        // 空脚本：回包缺失按调用失败处理——prompt 已先记录，装配面照样可断言。
        let completer = ScriptedReview(std::sync::Mutex::new((Vec::new().into_iter(), Vec::new())));
        let previous = batch_of(vec![node(
            "用定义计算极限",
            vec![reference("极限", ConceptTier::Know)],
            vec![],
        )]);
        let _ = coach_redraft(
            &completer,
            None,
            &CoachContext::default(),
            &previous,
            "- [teaches] 用定义计算极限: 缺前提（建议：补挂 assumes）",
            history,
        )
        .await;
        let _ = coach_redraft(
            &completer,
            None,
            &CoachContext::default(),
            &previous,
            "- [ng.refs.resolvable] 节点「甲」引用未铸名概念",
            "",
        )
        .await;
        let prompts = completer.0.lock().unwrap().1.clone();
        assert_eq!(prompts.len(), 2);
        // on 臂面：独立意见段 + 反乒乓纪律 + 往返记录原文 + 点名集定义句。
        assert!(prompts[0].contains("【前轮评审意见"), "on 臂须带意见段：{}", prompts[0]);
        assert!(prompts[0].contains("已修不重提") && prompts[0].contains("已过不翻案"));
        // 纪律句单源：注入的必须是共享常量的逐字全文（与 into_feedback 同文）。
        assert!(prompts[0].contains(ANTI_PING_PONG_DISCIPLINE), "{}", prompts[0]);
        assert!(prompts[0].contains("第 1 轮评审打回") && prompts[0].contains("补挂 assumes"));
        // off 臂面（prior 为空）：零注入，意见段不在；点名集定义句恒在。
        assert!(
            !prompts[1].contains("前轮评审意见") && !prompts[1].contains("已修不重提"),
            "空 prior 零注入：{}",
            prompts[1]
        );
        for prompt in &prompts {
            assert!(
                prompt.contains("点名集 = 打回问题清单各条的 node 字段"),
                "点名集定义句恒在：{prompt}"
            );
            assert!(prompt.contains("批级意见不点名任何节点"));
            assert!(prompt.contains("不构成点名"));
        }
    }

    /// 拆步软条款（absorb-8 z02，learnhub `43056f6` 拆步自检同方向——allo
    /// 无 selfcheck phase，落点 = redraft 修订纪律）：拆分产物不再造新并列 +
    /// 对照型豁免保留 + intent/scope 逐半重写禁照抄。零机械门，条款覆盖短语
    /// 断言：删条款 = 本测试红。
    #[tokio::test]
    async fn redraft_discipline_carries_split_step_clause() {
        // 空脚本：回包缺失按调用失败处理——prompt 已先记录，装配面照样可断言。
        let completer = ScriptedReview(std::sync::Mutex::new((Vec::new().into_iter(), Vec::new())));
        let previous = batch_of(vec![node("判读三角形", vec![], vec![])]);
        let _ = coach_redraft(
            &completer,
            None,
            &CoachContext::default(),
            &previous,
            "- [mints] 点名「内角」未有着落",
            "",
        )
        .await;
        let prompts = completer.0.lock().unwrap().1.clone();
        assert_eq!(prompts.len(), 1);
        for phrase in [
            "拆分产物不要再造新并列",
            "避免引入原条目没有的并列词",
            "你拆的是合装，不是把合装换个位置重写",
            "确属对照/对比型连接的合法保留（「分辨 A 与 B」类）",
            "intent/scope 照各自那一半的实际内容逐半重写，禁止照抄原条目",
        ] {
            assert!(prompts[0].contains(phrase), "redraft 修订纪律缺「{phrase}」：{}", prompts[0]);
        }
    }

    /// 评审判据 4 的拆分建议 advice 条款（absorb-8 z02）：建议拆分时给出
    /// 逐半后的 intent/scope 供 redraft 消费。条款覆盖短语断言。
    /// **必须 `#[serial]`**：写进程全局 env——非串行时会与串行测试交错
    /// save/restore，把他人临时置的 `off` 当「旧值」恢复回去，使挂号表开关
    /// 永久关闭（2026-11-06 实证：同轮其它挂号表测试读数全零）。
    #[test]
    #[serial_test::serial]
    fn criterion_four_advice_names_per_half_brief_fields() {
        let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, "on");
        let system = concept_review_system();
        for phrase in [
            "可附拆分建议——建议拆分时给出逐半后的 intent/scope",
            "照各自那一半的实际内容写，不照抄原条目",
            "供重裁直接消费",
        ] {
            assert!(system.contains(phrase), "判据 4 缺「{phrase}」");
        }
    }

    #[test]
    fn validate_batch_rejects_intra_batch_dependency() {
        // 同批无先后、必须同时就绪：本批兄弟的 teaches 不构成 assumes 的供给
        // ——即使概念已随批铸名、也被兄弟教到该档位，依赖它的节点必须留到下一批。
        let mut batch = ProposedBatch {
            new_aliases: Vec::new(),
            nodes: vec![
                node("用提公因式法化简多项式", vec![reference("因式分解", ConceptTier::Know)], vec![]),
                node("用公式法解因式分解题", vec![reference("公式法", ConceptTier::Know)], vec![reference("因式分解", ConceptTier::Know)]),
            ],
            mints: vec![
                ConceptMint { canonical: "因式分解".into(), aliases: vec!["因式拆解".into()], definition: String::new(), source: None },
                ConceptMint { canonical: "公式法".into(), aliases: vec![], definition: String::new(), source: None },
            ],
            note: String::new(),
        };
        let (errors, warns) = validate_batch(&mut batch, &ConceptCoverage::new(), &HashSet::new(), &HashMap::new(), &HashSet::new());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind, "ng.assumes.uncovered");
    }

    #[test]
    fn validate_batch_rejects_uncovered_assumption_instead_of_locking() {
        // 会用-level assumption with only a 知道-level taught coverage: the
        // gate bounces the whole batch (no locked state may ever publish).
        // 该概念已在登记表（生产不变量：coverage 内的概念必然已登记），
        // 唯一打回理由就是假定未被覆盖。
        let mut batch = batch_of(vec![node(
            "应用勾股定理解题",
            vec![],
            vec![reference("勾股定理", ConceptTier::Apply)],
        )]);
        let mut coverage = ConceptCoverage::new();
        coverage.insert("勾股定理".to_owned(), ConceptTier::Know);
        let mut registry = HashSet::new();
        registry.insert("勾股定理".to_owned());
        let (errors, warns) = validate_batch(&mut batch, &coverage, &registry, &HashMap::new(), &HashSet::new());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, "ng.assumes.uncovered");
    }

    #[test]
    fn validate_batch_enforces_course_internal_title_uniqueness() {
        // 批量上限属形状契约（growth_contract）；这里只测需要 DB 事实的
        // 标题重复的机械摘除。
        let mut existing = HashSet::new();
        existing.insert("已有节点".to_owned());
        let mut batch = batch_of(vec![
            node("已有节点", vec![], vec![]),
            node("新节点", vec![], vec![]),
            node("新节点", vec![], vec![]),
        ]);
        let (errors, warns) = validate_batch(
            &mut batch,
            &ConceptCoverage::new(),
            &HashSet::new(),
            &HashMap::new(),
            &existing,
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(warns.len(), 2, "{warns:?}");
        assert!(warns.iter().all(|warn| warn.kind == "ng.title.pruned"));
        assert_eq!(batch.nodes.len(), 1);
        assert_eq!(batch.nodes[0].title, "新节点");

        // 形状契约（细单测在本模块 growth_contract）：同一批 8 个节点。
        let nodes: Vec<serde_json::Value> = (0..8)
            .map(|index| serde_json::json!({ "title": format!("节点{index}"), "purpose": "p" }))
            .collect();
        let value = serde_json::json!({ "nodes": nodes, "mints": [] });
        assert!(
            growth_contract::validate_proposal(&value)
                .iter()
                .any(|violation| violation.code == "ng.batch.size")
        );
    }

    #[test]
    fn validate_batch_rejects_unresolved_concepts_and_mint_collisions() {
        let mut registry = HashSet::new();
        registry.insert("既有概念".to_owned());
        let mut batch = ProposedBatch {
            new_aliases: Vec::new(),
            nodes: vec![node("新节点", vec![reference("既有概念", ConceptTier::Know)], vec![reference("幽灵概念", ConceptTier::Know)])],
            mints: vec![ConceptMint { canonical: "既有概念".into(), aliases: vec![], definition: String::new(), source: None }],
            note: String::new(),
        };
        let (errors, warns) = validate_batch(&mut batch, &ConceptCoverage::new(), &registry, &HashMap::new(), &HashSet::new());
        assert!(errors.iter().any(|error| error.kind == "ng.mints.collision"));
        assert!(errors.iter().any(|error| error.kind == "ng.refs.resolvable"));
    }

    #[test]
    fn ready_set_requires_tier_coverage_and_skips_satisfied_nodes() {
        let candidates = vec![
            ReadyCandidate {
                lesson_id: "uncovered".into(),
                title: "n1".into(),
                assumes: vec![("c1".into(), ConceptTier::Apply)],
                satisfied: false,
            },
            ReadyCandidate {
                lesson_id: "covered".into(),
                title: "n2".into(),
                assumes: vec![("c1".into(), ConceptTier::Know)],
                satisfied: false,
            },
            ReadyCandidate {
                lesson_id: "done".into(),
                title: "n3".into(),
                assumes: vec![],
                satisfied: true,
            },
        ];
        let mut ledger = taught_ledger(vec![("c1".to_owned(), ConceptTier::Know)]);
        assert_eq!(ready_set(&candidates, &ledger), vec!["covered".to_owned()]);
        // Cross-course growth: a higher tier taught elsewhere lifts coverage.
        ledger.insert("c1".to_owned(), ConceptTier::Teach);
        assert_eq!(
            ready_set(&candidates, &ledger),
            vec!["uncovered".to_owned(), "covered".to_owned()]
        );
    }

    /// t7 反转：中文档位（知道/会用/能教）与 est 字符串数字在契约核验前
    /// 被机械归一（可机械判定的不送模型——真机 round 4 死链的引信），
    /// 回包照常装填；语义违规（est 超范围）仍打回，归一不造值。
    #[test]
    fn parse_coach_reply_normalizes_chinese_tiers_and_string_est() {
        let raw = r#"{
            "nodes": [
                { "title": "用配方法解方程", "purpose": "p",
                  "intent": "i", "scope": "s", "est": "15",
                  "teaches": [{"name": "配方法", "tier": "会用"}],
                  "assumes": [{"name": "一元二次方程", "tier": "知道"}] }
            ],
            "mints": [],
            "note": "n"
        }"#;
        let batch = parse_coach_reply(raw).unwrap();
        assert_eq!(batch.nodes[0].est, Some(15), "string est digits normalize");
        assert_eq!(batch.nodes[0].teaches[0].tier, ConceptTier::Apply);
        assert_eq!(batch.nodes[0].assumes[0].tier, ConceptTier::Know);
        // 语义违规不受归一庇护：est "0" 解析为 0 后仍被范围门打回。
        let out_of_range = r#"{
            "nodes": [
                { "title": "用配方法解方程", "purpose": "p", "est": "0",
                  "teaches": [{"name": "配方法", "tier": "会用"}], "assumes": [] }
            ],
            "mints": [],
            "note": "n"
        }"#;
        let error = parse_coach_reply(out_of_range).unwrap_err();
        assert!(
            error.to_string().contains("ng.nodes.est"),
            "range gate still fires after normalization: {error}"
        );
        // 未知档位词（非中英词表）仍打回——归一只认可机械判定的映射。
        let unknown_tier = r#"{
            "nodes": [
                { "title": "用配方法解方程", "purpose": "p", "est": 15,
                  "teaches": [{"name": "配方法", "tier": "熟练"}], "assumes": [] }
            ],
            "mints": [],
            "note": "n"
        }"#;
        let error = parse_coach_reply(unknown_tier).unwrap_err();
        assert!(
            error.to_string().contains("ng.refs.tier"),
            "unknown tier words stay red: {error}"
        );
    }

    /// 退役键名：`minutes` 不在节点键白名单，旧习惯回潮按未知键打回。
    #[test]
    fn retired_minutes_key_is_an_unknown_key_violation() {
        let raw = r#"{
            "nodes": [
                { "title": "用配方法解方程", "purpose": "p", "minutes": 15,
                  "teaches": [{"name": "配方法", "tier": "apply"}], "assumes": [] }
            ],
            "mints": [],
            "note": "n"
        }"#;
        let error = parse_coach_reply(raw).unwrap_err();
        assert!(error.to_string().contains("ng.keys"), "{error}");
    }

    /// 严格路径的正向：契约合规的回包按结构装填并做 trim 归一。
    #[test]
    fn parse_coach_reply_accepts_contract_compliant_reply() {
        let raw = r#"{
            "nodes": [
                { "title": " 用配方法解方程 ", "purpose": " 从配方经验切入 ",
                  "intent": " 为后续公式法补操作底座 ",
                  "scope": " 教配方三步；不碰判别式 ",
                  "est": 15, "difficulty": 3,
                  "teaches": [{"name": " 配方法 ", "tier": "apply"}],
                  "assumes": [{"name": "一元二次方程", "tier": "know"}] }
            ],
            "mints": [ { "canonical": " 配方法 ", "aliases": [" 配方 "], "definition": "" } ],
            "note": " n "
        }"#;
        let batch = parse_coach_reply(raw).unwrap();
        assert_eq!(batch.nodes.len(), 1);
        assert_eq!(batch.nodes[0].title, "用配方法解方程");
        assert_eq!(batch.nodes[0].est, Some(15));
        // 声明面两字段（absorb-8 z01）：装填 + trim 归一。
        assert_eq!(batch.nodes[0].intent, "为后续公式法补操作底座");
        assert_eq!(batch.nodes[0].scope, "教配方三步；不碰判别式");
        assert_eq!(batch.nodes[0].teaches[0].tier, ConceptTier::Apply);
        assert_eq!(batch.nodes[0].assumes[0].tier, ConceptTier::Know);
        assert_eq!(batch.mints[0].canonical, "配方法");
        assert_eq!(batch.mints[0].aliases, vec!["配方"]);
        assert_eq!(batch.note, "n");
    }

    /// serde 面容旧（absorb-8 z01）：缺两键的节点 JSON 照常反序列化为空串
    /// （导入包/旧档语义缺席）——门在 contract 层拦生长 LLM 输出，不在
    /// serde 层拒绝。
    #[test]
    fn proposed_node_deserializes_without_brief_fields_as_empty_strings() {
        let node: ProposedNode = serde_json::from_value(json!({ "title": "旧档节点" })).unwrap();
        assert_eq!(node.intent, "", "缺 intent = 空串（缺席语义）");
        assert_eq!(node.scope, "", "缺 scope = 空串（缺席语义）");
    }

    /// 条款覆盖断言（absorb-8 z01，j08 三闸的单测substring 臂）：COACH_SYSTEM
    /// 声明面条款与 JSON 形状示例的关键短语——删条款 = 本测试红。
    #[test]
    fn coach_system_carries_the_node_declaration_clause() {
        let system = crate::learning_graph::coach_system();
        for phrase in [
            r#""intent": "一句话：为什么有这个学习点"#,
            r#""scope": "一两句：教什么、教到哪、明确不碰什么"#,
            "声明面（intent/scope，每个节点出生即必带）",
            "为什么有这个学习点",
            "教什么、教到哪、明确不碰什么",
            "「不教 X」「X 留待后续」类否定性提及是边界声明",
            "各不超过 200 字",
            "逐半重写",
            "note、purpose、intent 与 scope 用中文",
            // p03 四源知情条款（真机 z02：intent/scope 源贡献 80/127 碎片，
            // 教练对点名负担零知情——知情后引导「照实写」的写法预期）。
            "一并进评审机械点名（四源扫描）",
            "照实写即可，评审按覆盖/边界处置",
            "不必为避免点名而回避具体名词",
            "不要堆砌同义边界表述",
        ] {
            assert!(system.contains(phrase), "COACH_SYSTEM 缺「{phrase}」");
        }
    }

    /// 提名候选集缺省语义条款（p03）：候选缺席 = 登记表无近邻，直接裁新铸
    /// ——与渲染面空省略注记同义对齐（评审 prompt 侧 substring 断言，删句
    /// = 本测试红）。
    #[test]
    fn reuse_ruling_clause_states_empty_candidates_default_to_new_mint() {
        let system = concept_review_system();
        assert!(
            system.contains("候选缺席 = 登记表无近邻，直接裁新铸"),
            "【提名候选集】条款缺候选缺席缺省语义半句"
        );
    }

    /// 铸名完备性提交自查条款（m1，2026-11-16 真机病历：教练照结构块名
    /// 引用「共享状态」不铸名，整批被结构门打回两轮未修上）——COACH_SYSTEM
    /// 须带「块名不是登记表名」的自查句（prompt 侧 substring 断言，删句 =
    /// 本测试红）。条款本身与知识结构对照无关，不随 sb1 退役；只随术语
    /// 更名改称「地形清单」（结构参考材料是 i06 的旧称，GLOSSARY 列为 Avoid）。
    #[test]
    fn coach_system_carries_the_mint_completeness_self_check() {
        let system = coach_system();
        for phrase in [
            "提交自查（铸名完备性）",
            "地形清单里的块名不是登记表名",
            "拿不准的名字宁补一条 mints",
        ] {
            assert!(system.contains(phrase), "COACH_SYSTEM 缺「{phrase}」");
        }
        assert!(!system.contains("结构参考材料"), "COACH_SYSTEM 不再用旧称：{system}");
    }

    #[test]
    fn parse_coach_reply_rejects_garbage() {
        assert!(parse_coach_reply("sure, here is the plan...").is_err());
    }

    fn attempt(lesson: &str, day: i64, correct: bool) -> DigestAttempt {
        DigestAttempt { lesson_id: lesson.to_owned(), day, correct }
    }

    /// 窗口双条款：7 学习日或 10 节点取大；扩展窗口标 extended。
    #[test]
    fn behavior_digest_window_takes_the_larger_clause() {
        // 5 个学习日、20 个节点 → 节点条款生效，5 日全收。
        let mut attempts = Vec::new();
        for day in 1..=5 {
            for index in 0..4 {
                attempts.push(attempt(&format!("n{day}-{index}"), day, true));
            }
        }
        let digest = fold_behavior_digest(&attempts, &[], 6, &HashMap::new());
        assert_eq!(digest.window_nodes, 20);
        assert_eq!(digest.window_days, 5);
        assert!(!digest.extended);

        // 12 个学习日、每天 1 个节点 → 日条款先满，第 10 日收窗，extended。
        let attempts: Vec<DigestAttempt> = (1..=12)
            .map(|day| attempt(&format!("n{day}"), day, true))
            .collect();
        let digest = fold_behavior_digest(&attempts, &[], 13, &HashMap::new());
        assert_eq!(digest.window_days, 10);
        assert_eq!(digest.window_nodes, 10);
        assert!(digest.extended);
    }

    /// 趋势 + 卡点 + 保留率的主体折叠。
    #[test]
    fn behavior_digest_folds_trend_blockers_and_retention() {
        let mut attempts = Vec::new();
        // 前半窗（日 1-2）全对，后半窗（日 3-4）全错 → 下降。
        for day in 1..=2 {
            for index in 0..5 {
                attempts.push(attempt(&format!("n{day}-{index}"), day, true));
            }
        }
        for day in 3..=4 {
            for index in 1..=5 {
                attempts.push(attempt(&format!("n{day}-{index}"), day, false));
            }
        }
        // 卡点：n3-1 停滞 5 天（最近答对从未发生——基线取首次作答日 3，今天 8）。
        let digest = fold_behavior_digest(
            &attempts,
            &[DigestPush { day: 3, passed: true }, DigestPush { day: 4, passed: false }],
            8,
            &HashMap::from([("n3-1".to_owned(), 3)]),
        );
        assert_eq!(digest.trend, AccuracyTrend::Down);
        assert!(digest.blockers.iter().any(|blocker| blocker.lesson_id == "n3-1"));
        assert_eq!(digest.retention, Some((1, 1)));
        let rendered = digest.render(&HashMap::new());
        assert!(rendered.contains("下降"), "{rendered}");
        assert!(rendered.contains("真实保留率：50%"), "{rendered}");
        assert!(rendered.contains("停滞 5 天"), "{rendered}");
    }

    /// 空窗（无作答）渲染为空串，整块省略。
    #[test]
    fn behavior_digest_empty_window_renders_empty() {
        let digest = fold_behavior_digest(&[], &[], 100, &HashMap::new());
        assert!(digest.render(&HashMap::new()).is_empty());
    }

    /// 覆盖读数：存量构成 + 档位足迹 + 清空态提示（纯展示，不作判定）。
    #[test]
    fn coverage_gauge_renders_shared_stock_and_cleared_state() {
        let reading = CoverageReading {
            total: 12,
            met: 4,
            skipped: 2,
            pending_titles: (0..10).map(|index| format!("节点{index}")).collect(),
            tier_footprint: vec![(ConceptTier::Apply, 5), (ConceptTier::Know, 3)],
        };
        let text = render_coverage_gauge(&reading);
        assert!(text.contains("存量 12：已学达标 4、已跳过 2、未达标 6"), "{text}");
        assert!(text.contains("未达标：「节点0」"), "{text}");
        assert!(text.contains("等 2 个"), "10 个只列 8 个: {text}");
        // t7：教练面档位词表改英文。
        assert!(text.contains("apply 5"), "{text}");
        assert!(text.contains("know 3"), "{text}");

        let cleared = render_coverage_gauge(&CoverageReading {
            total: 5,
            met: 4,
            skipped: 1,
            pending_titles: vec![],
            tier_footprint: vec![],
        });
        assert!(cleared.contains("存量无待办"), "{cleared}");
        assert!(cleared.contains("以归档收尾"), "{cleared}");
    }

    #[test]
    fn coach_context_renders_the_gap_contract() {
        let context = CoachContext { ready_count: 2, ..Default::default() };
        let rendered = context.render();
        // t7：就绪目标 7→5（缺口 = 5 − 2 = 3）；数量契约细节仍只住系统提示词。
        assert!(rendered.contains("缺口 3 个"), "{rendered}");
        assert!(rendered.contains("把就绪节点补到 5 个") == false, "the number contract lives in the system prompt");
        assert!(coach_system().contains("把就绪节点补到 5 个"));
        assert!(coach_system().contains("至多 5 个"));
    }

    /// rs7 单旋钮（设 3）随动面（R-b：prompt/verdict 值随开关，结构不改）：
    /// 数量契约段渲染「补到 3 个」「缺口 3-X」，块 4 就绪行渲染目标 3
    ///（缺口 = 3 − 1 = 2）；批容量红线不联动（仍 5——rs7 不碰批上限）。
    /// env 是进程全局态：`#[serial]` + Drop 恢复守卫。
    #[test]
    #[serial_test::serial]
    fn ready_target_switch_drives_the_prompt_number_contract() {
        let _guard = crate::switches::switch_env_guard(
            crate::switches::READY_TARGET_SWITCH_ENV,
            Some("3"),
        );
        let system = coach_system();
        assert!(system.contains("把就绪节点补到 3 个"), "{system}");
        assert!(system.contains("缺口 3-X 个"), "{system}");
        assert!(
            system.contains("至多 5 个"),
            "批容量红线不联动（rs7 不碰批上限）: {system}"
        );
        let context = CoachContext { ready_count: 1, ..Default::default() };
        let rendered = context.render();
        assert!(rendered.contains("目标 3 个，缺口 2 个"), "{rendered}");
        // 批上限直接断言（纯函数级，不再只靠 prompt 渲染间接覆盖）：
        // 「growth 单轮批 ≤ target − ready」——target=3、ready=1 ⇒ 批上限
        // = 2；ready=0 ⇒ 3；批容量红线独立生效（rs7 不碰批上限）。
        assert_eq!(growth_batch_cap(1), 2, "target=3、ready=1 ⇒ 单轮批上限 = 缺口 2");
        assert_eq!(growth_batch_cap(0), 3, "target=3、ready=0 ⇒ 批上限 3（红线 5 之内）");
        assert!(
            growth_batch_cap(0) <= MAX_BATCH_NODES,
            "批上限永不超容量红线（{MAX_BATCH_NODES}）"
        );
    }

    /// k06（learnhub a39d36a 深度本位修订）：档位自省以教学深度本身为准、
    /// 不对照动词字面——操作训练节点全标 know = 低估信号（能按程序做出来
    /// 至少 apply）；首教形式化「写」只是认识步时 know 也如实。
    #[test]
    fn coach_system_tier_self_review_is_depth_based() {
        let system = coach_system();
        assert!(system.contains("教学深度本身"), "{system}");
        assert!(system.contains("不对照动词字面"), "{system}");
        assert!(system.contains("至少该是 apply"), "{system}");
        assert!(system.contains("首教形式化"), "{system}");
    }

    /// 首批九块渲染：地形清单 + 地形门口（首批重点框架语）+ 凝练纪律三行；
    /// 非首批不渲染首批纪律、门口换软参照框架语。
    #[test]
    fn coach_context_renders_the_terrain_list_and_first_batch_discipline() {
        let with_material = CoachContext {
            roster: String::new(),
            terrain_list: "- 块A(a)|主题描述|basic|主干一|无前置".into(),
            terrain_doors: "- [G1]（硬前置）能用配方法解形如 x²=p 的方程".into(),
            ..Default::default()
        };
        let rendered = with_material.render();
        assert!(rendered.contains("【地形清单（"), "{rendered}");
        assert!(!rendered.contains("结构参考材料"), "块头不再用旧称：{rendered}");
        assert!(rendered.contains("- 块A(a)|主题描述|basic|主干一|无前置"), "{rendered}");
        assert!(rendered.contains("首批入口重点参照"), "{rendered}");
        assert!(rendered.contains("能用配方法解形如 x²=p 的方程"), "{rendered}");
        assert!(rendered.contains("首批纪律"), "{rendered}");
        assert!(rendered.contains("入口从地形清单的入门档起步"), "首批纪律首行随术语更名改称：{rendered}");
        assert!(rendered.contains("assumes 必须全空"), "empty-ledger mechanical floor: {rendered}");

        // 老学习者开新课：账非空 × 花名册为空是常态——首批纪律换跨课程口径，
        // 机械地板让位，账标注全局来源（评审/教练不再读成材料矛盾）。
        let veteran = CoachContext {
            roster: String::new(),
            taught_summary: "二的幂@会用、按位权展开@会用".into(),
            coverage_gauge: "已学达标 0 / 已跳过 0 / 未达标 0；概念档位足迹：无".into(),
            ..Default::default()
        };
        let rendered = veteran.render();
        assert!(rendered.contains("跨课程全局"), "{rendered}");
        assert!(!rendered.contains("assumes 必须全空"), "ledger non-empty: no mechanical floor: {rendered}");
        assert!(rendered.contains("本批 assumes 可假定账内已有概念"), "{rendered}");
        assert!(rendered.contains("本课程存量口径"), "{rendered}");

        let doorless = CoachContext { roster: String::new(), ..Default::default() };
        let rendered = doorless.render();
        assert!(rendered.contains("首批纪律"), "{rendered}");
        assert!(!rendered.contains("前置地形门口"), "no doors block when snapshot missing: {rendered}");

        let later_batch = CoachContext {
            roster: "在学 | 节点A".into(),
            terrain_doors: "- [G1]（硬前置）能用配方法解方程".into(),
            ..Default::default()
        };
        let rendered = later_batch.render();
        assert!(!rendered.contains("首批纪律"), "later batches: no first-batch discipline");
        assert!(rendered.contains("软参照"), "later batches: doors read as soft reference: {rendered}");
    }

    // ── sb1（ADR-0018 决定 1–2）：评审退出地形清单、教练改读地形清单 ────────

    /// 评审侧退出（决定 1）：同一个 [`CoachContext`]，教练面带地形清单、评审
    /// 面不带——`concept_review` 发出的 user 消息里既没有清单行也没有块头。
    /// 负断言钉**块头与清单行**，不钉裸子串「地形清单」：首批纪律首行两个
    /// 渲染面同文，也含这四个字。
    #[tokio::test]
    async fn review_input_leaves_out_the_terrain_list_the_coach_reads() {
        let context = CoachContext {
            terrain_list: "- 块A(a)|主题描述|basic|主干一|无前置".into(),
            ..Default::default()
        };
        let completer = ScriptedReview(std::sync::Mutex::new((
            vec!["not json".to_owned()].into_iter(),
            Vec::new(),
        )));
        let _ = concept_review(
            &completer,
            None,
            &review_batch_with_mint(),
            &context,
            "",
            &[],
            &[],
            false,
            &review_gate(),
            "",
        )
        .await;
        let prompts = completer.0.lock().unwrap().1.clone();
        let (_, user) = prompts[0]
            .split_once('\x1f')
            .expect("captured system\\x1fuser");
        assert!(user.contains("【待审批次】"), "评审 user 到达：{user}");
        assert!(
            !user.contains("- 块A(a)|主题描述|basic|主干一|无前置"),
            "评审输入不带地形清单行：{user}"
        );
        assert!(!user.contains("【地形清单"), "评审输入不带地形清单块头：{user}");
        assert!(!user.contains("【结构参考材料"), "评审输入不带结构块头（旧称也不得回潮）：{user}");
        // 同一上下文的教练面照常携带（起草/重裁不动）。
        let coach = context.render();
        assert!(
            coach.contains("- 块A(a)|主题描述|basic|主干一|无前置"),
            "教练面仍读地形清单：{coach}"
        );
    }

    /// 验收①：同一上下文两个渲染面对比——评审输出不含地形清单；且逐字节等于
    /// 「教练渲染去掉地形清单块、并把首批纪律入口句换成评审版」。独立对照 =
    /// 把清单字段清空再走教练面渲染（空字段整块省略是既有行为，正是「跳过
    /// 结构块」的定义）——多一个空行、少一个块都会红。首批与后续批各比一次。
    ///
    /// 两个渲染面的差异**恰三处**：①地形清单块（评审跳过）；②首批纪律的入口
    /// 句（教练按地形清单的入门档起步；评审不带清单，不得自指缺失材料）；
    /// ③概念缺口附注（m3，教练面专属）。本夹具的缺口字段为空——③不出现，
    /// 所以这里逐字节比出的是前两处；第二处是 ADR-0018 决定 1 的必然结果，
    /// 测试显式钉住它。③由
    /// `coach_render_carries_the_concept_gap_block_and_the_review_render_does_not`
    /// 单独钉住：再出现第四处差异，这两个测试必有一个红。
    #[test]
    fn review_render_is_the_coach_render_minus_the_terrain_list_block() {
        let full = CoachContext {
            goal: "学会手冲一杯咖啡".into(),
            proficiency_statement: "能独立冲煮".into(),
            learner_basis: "纯零基础".into(),
            terrain_list: "- 块A(a)|主题描述|basic|主干一|无前置\n- 块B(b)|进阶|advanced|主干一|前置:块A"
                .into(),
            terrain_doors: "- [G1]（硬前置）能辨认水温".into(),
            roster: String::new(),
            taught_summary: "水温@会用".into(),
            coverage_gauge: "已学达标 0 / 已跳过 0 / 未达标 0；概念档位足迹：无".into(),
            behavior_digest: "近窗正确率 80%".into(),
            ready_count: 1,
            registry_excerpt: "水温｜水的口感与萃取".into(),
            course_context_words: "手冲、咖啡".into(),
            concept_gaps: String::new(),
        };
        for (label, roster, doors_framing) in [
            ("首批", String::new(), "首批入口重点参照"),
            ("后续批", "在学 | 节点A".to_owned(), "软参照"),
        ] {
            let context = CoachContext { roster, ..full.clone() };
            let coach = context.render();
            let review = context.render_for_review();
            let without_list =
                CoachContext { terrain_list: String::new(), ..context.clone() }.render();
            // 第二处差异 = 首批纪律的入口句（后续批没有该块，replace 无操作）。
            let expected = without_list.replace(
                "- 入口从地形清单的入门档起步，",
                "- 入口节点须是基线学习者今天真能起步的最底层台阶，",
            );
            assert_eq!(review, expected, "{label}：评审面 = 教练面减地形清单块 + 入口句换评审版（逐字节）");
            assert!(
                !review.contains("地形清单"),
                "{label}：评审面不得自指地形清单（首批纪律入口句已换评审版）"
            );
            assert!(coach.contains("【地形清单"), "{label}：教练面带地形清单块头");
            assert!(coach.contains("- 块A(a)|主题描述"), "{label}：教练面带清单行");
            for header in ["【地形清单", "【结构参考材料"] {
                assert!(!review.contains(header), "{label}：评审面不带块头 {header}");
            }
            assert!(!coach.contains("【结构参考材料"), "{label}：教练面不用旧称");
            // 负断言钉块头不钉裸子串。
            for block in [
                "【学习目标】",
                "（程度声明：能独立冲煮",
                "【前置地形门口",
                "【当前就绪】1 个",
                "【花名册】",
                "【已教概念账（跨课程全局",
                "【覆盖读数",
                "【行为摘要】",
                "【概念登记表",
                "【课程语境词】手冲、咖啡",
                doors_framing,
            ] {
                assert!(review.contains(block), "{label}：评审面保留 {block}");
            }
        }
        let first_batch = CoachContext { roster: String::new(), ..full.clone() };
        let first_review = first_batch.render_for_review();
        let first_coach = first_batch.render();
        assert!(
            first_review.contains("【首批纪律（花名册为空）】"),
            "首批纪律块两渲染面都在（判据不减）"
        );
        assert!(
            first_coach.contains("入口从地形清单的入门档起步"),
            "教练面的入口句按地形清单起步"
        );
        assert!(
            !first_review.contains("地形清单"),
            "评审面不得自指缺失材料——入口句须换评审版：{first_review}"
        );
        assert!(
            first_review.contains("入口节点须是基线学习者今天真能起步的最底层台阶"),
            "评审版入口句在位（判据不减）：{first_review}"
        );
        // 后续批没有首批纪律、清单也为空、缺口字段也为空：两渲染面逐字节相同。
        let listless_later = CoachContext {
            roster: "在学 | 节点A".to_owned(),
            terrain_list: String::new(),
            ..full.clone()
        };
        assert_eq!(
            listless_later.render(),
            listless_later.render_for_review(),
            "非首批、无清单、无缺口：两渲染面逐字节相同"
        );
    }

    // ── m3（概念缺口回灌教练）：缺口块教练面专属 ────────────────────────────

    /// m3 渲染测试的基线上下文：非首批（花名册非空）、无地形清单、无门口
    /// ——两个渲染面在缺口块之外逐字节相同。
    fn gapless_context() -> CoachContext {
        CoachContext {
            goal: "学会手冲一杯咖啡".into(),
            roster: "在学 | 节点A".into(),
            taught_summary: "水温@会用".into(),
            coverage_gauge: "已学达标 0 / 已跳过 0 / 未达标 0；概念档位足迹：无".into(),
            behavior_digest: "近窗正确率 80%".into(),
            ready_count: 1,
            registry_excerpt: "水温｜水的口感与萃取".into(),
            ..Default::default()
        }
    }

    /// m3（D2/D3）：概念缺口块**教练面专属**——落在【已教概念账】之后、
    /// 【覆盖读数】之前，块头 + 框架语 + 行；评审面既无块头也无行（评审不得
    /// 把自己的往批留痕当事实源）。逐字节对照：教练面渲染去掉整块 == 同一
    /// 上下文的评审面渲染——缺口块是本特性给教练面引入的唯一差异。
    #[test]
    fn coach_render_carries_the_concept_gap_block_and_the_review_render_does_not() {
        let lines = "- 已教概念账中未见容器、接口等基础概念，本批节点直接依赖它们（建议：后续批次先补教）\n\
                     - 「死锁」在已教账中没出现，本批 intent 以它为内容依赖";
        let with_gaps = CoachContext {
            concept_gaps: lines.to_owned(),
            ..gapless_context()
        };
        let coach = with_gaps.render();
        let review = with_gaps.render_for_review();
        let block = "\n【未处置概念缺口（评审留痕）】\n\
                     评审在往批留痕里指出、截至留痕时账内没有的概念缺口——参考不是指令：缺口可能已被后续批次补上，以【已教概念账】为准；是否先补、补哪些由你按学习顺序判断。\n\
                     - 已教概念账中未见容器、接口等基础概念，本批节点直接依赖它们（建议：后续批次先补教）\n\
                     - 「死锁」在已教账中没出现，本批 intent 以它为内容依赖\n";
        let at = coach
            .find(block)
            .unwrap_or_else(|| panic!("教练面：块头 + 框架语 + 行整块在位：{coach}"));
        assert_eq!(
            coach.matches("【未处置概念缺口").count(),
            1,
            "缺口块恰出现一次：{coach}"
        );
        assert_eq!(
            at,
            gapless_context().render().find("\n【覆盖读数").unwrap(),
            "缺口块紧接在已教概念账块之后（起点 = 无缺口时覆盖读数块头的位置）"
        );
        assert!(
            coach[..at].ends_with("】\n水温@会用\n"),
            "块前是已教概念账块的结尾：{coach}"
        );
        assert!(
            coach[at + block.len()..].starts_with("\n【覆盖读数"),
            "块后紧接覆盖读数块头：{coach}"
        );
        assert!(
            !review.contains("【未处置概念缺口"),
            "评审面不带缺口块头：{review}"
        );
        for line in lines.split('\n') {
            assert!(!review.contains(line), "评审面不带缺口行「{line}」：{review}");
        }
        assert_eq!(
            coach.replace(block, ""),
            review,
            "缺口块是教练面相对评审面多出的唯一内容（逐字节）"
        );
    }

    /// m3 空态：`concept_gaps` 为空 = 零字节——两个渲染面都逐字节回到加这个
    /// 字段之前的渲染（off 臂）。期望值是加字段之前对同一上下文抄下的全文；
    /// 多一个空行、少一个块都会红。`#[serial]`：全文含就绪目标读数（进程
    /// 全局 env），守卫钉「未设 = 5」。
    #[test]
    #[serial_test::serial]
    fn concept_gap_free_context_renders_the_pre_m3_baseline_bytes() {
        let _guard = crate::switches::switch_env_guard(
            crate::switches::READY_TARGET_SWITCH_ENV,
            None,
        );
        let expected = "\
【学习目标】
学会手冲一杯咖啡

【当前就绪】1 个（目标 5 个，缺口 4 个）

【花名册】
在学 | 节点A

【已教概念账（跨课程全局：含学习者在其他课程所学）】
水温@会用

【覆盖读数（本课程存量口径；纯展示，不构成本批依据）】
已学达标 0 / 已跳过 0 / 未达标 0；概念档位足迹：无

【行为摘要】
近窗正确率 80%

【概念登记表（邻近切片，铸名前先查撞名）】
水温｜水的口感与萃取
";
        let context = gapless_context();
        assert_eq!(context.render(), expected, "教练面：空缺口字段 = 加字段前的全文");
        assert_eq!(
            context.render_for_review(),
            expected,
            "评审面：空缺口字段 = 加字段前的全文"
        );
    }

    /// 验收④：评审提示词（五开关的全部三十二个臂——sf14 加禁换指开关后
    /// 16×2）不再引用知识结构——判据 4 只退役结构对照那一句（决定 1 / Q30 b）：
    /// 难度如实申报句与 z02 拆分建议句逐字保留，`difficulty` 仍是 problems 的
    /// 合法 field，判据条数不变。sf14 同场逐臂钉修法菜单两臂：碎片面开的臂
    /// on = 新菜单（教≻用语表≻改写，禁换指）、off = 旧菜单。env 是进程全局
    /// 态：`#[serial]` + Drop 恢复守卫。
    #[test]
    #[serial_test::serial]
    fn review_prompt_retires_only_the_structure_comparison() {
        let arm = |system: &str, label: &str| {
            for retired in ["结构参考材料", "同名块", "结构材料可能过时", "阶段/档位相符"] {
                assert!(!system.contains(retired), "{label} 臂仍含「{retired}」");
            }
            for kept in [
                "【判据——逐节点核对四条】",
                "4. 难度诚实：节点申报的 difficulty 与内容实际相符——形式化/证明类内容（记号体系、严格推理）不得压 1-2 档；",
                "可附拆分建议——建议拆分时给出逐半后的 intent/scope（照各自那一半的实际内容写，不照抄原条目），供重裁直接消费。",
                "拆分建议写在难度诚实条的 advice 里",
                "\"field\": \"teaches|assumes|mints|title|difficulty\"",
                "数据缺陷观察（如：材料里疑似缺某基础概念、命名与材料用法可能有出入）",
            ] {
                assert!(system.contains(kept), "{label} 臂缺「{kept}」");
            }
        };
        for provenance in ["on", "off"] {
            for v2 in ["on", "off"] {
                for fragments in ["on", "off"] {
                    for context_v2 in ["on", "off"] {
                        for no_swap in ["on", "off"] {
                            let _provenance = set_env(REVIEW_PROVENANCE_SWITCH_ENV, provenance);
                            let _v2 = set_env(REVIEW_V2_SWITCH_ENV, v2);
                            let _fragments = set_env(REVIEW_FRAGMENTS_SWITCH_ENV, fragments);
                            let _context = set_env(REVIEW_CONTEXT_V2_SWITCH_ENV, context_v2);
                            let _no_swap =
                                crate::switch_env_guard(NO_REFERENCE_SWAP_SWITCH_ENV, Some(no_swap));
                            let label = format!(
                                "provenance={provenance} v2={v2} fragments={fragments} context_v2={context_v2} no_swap={no_swap}"
                            );
                            let system = concept_review_system();
                            arm(&system, &label);
                            // sf14 修法菜单只在碎片面开的臂在场；换臂只换菜单句。
                            if fragments == "on" {
                                if no_swap == "on" {
                                    assert!(
                                        system.contains("修法按优先级三选一"),
                                        "{label} 臂缺新修法菜单"
                                    );
                                    assert!(
                                        !system.contains("修法限三选一"),
                                        "{label} 臂残留旧修法菜单"
                                    );
                                } else {
                                    assert!(
                                        system.contains("修法限三选一"),
                                        "{label} 臂修法菜单基线原样"
                                    );
                                    assert!(
                                        !system.contains("不得换指"),
                                        "{label} 臂混入新句"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── sf24：探针回放缝（prompt-replay）与两处纯函数提取的逐字节钉 ──────────
    //
    // R-b 把 `coach_redraft` 的 user 模板提取成 `redraft_user`、把教练面的概念
    // 缺口块提取成 `concept_gap_block`。提取是零行为改动——本节第一条是
    // **提取之前**对同一输入抄下的全文钉（字节数 + sha256），提取落地后原样
    // 不动；缺口块的全文钉是既有的
    // `coach_render_carries_the_concept_gap_block_and_the_review_render_does_not`
    // （块头 + 框架语 + 行的整块字面量，同样不动）。

    /// 测试面的 sha256（十六进制）。
    fn sha256_hex(text: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        let mut hex = String::with_capacity(64);
        for byte in hasher.finalize() {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    /// sf24 R-b 提取前的全文钉：`coach_redraft` 实际发出的 user 在固定输入下
    /// 的字节数与 sha256。期望值是在提取 `redraft_user` **之前**对同一输入抄
    /// 下的已知值——模板多一字节、少一字节、换个标点都红。env 是进程全局态：
    /// `#[serial]` + 守卫钉两个相关开关（回填句未设 = 缺省 on；就绪目标未设
    /// = 5，进教练面渲染）。
    #[tokio::test]
    #[serial_test::serial]
    async fn coach_redraft_user_text_stays_pinned_byte_for_byte() {
        let context = CoachContext {
            goal: "学会手冲一杯咖啡".into(),
            taught_summary: "水温@会用".into(),
            ..Default::default()
        };
        let previous = batch_of(vec![node(
            "用定义计算水温",
            vec![reference("水温", ConceptTier::Know)],
            vec![],
        )]);
        let problems = "- [teaches] 用定义计算水温: 缺前提（建议：补挂 assumes）";
        let cases: [(Option<&str>, &str, usize, &str); 2] = [
            // (回填开关, 前轮评审意见, 字节数, sha256)
            (
                None,
                "第 1 轮评审打回：\n- [teaches] 用定义计算水温: 缺前提（建议：补挂 assumes）",
                3445,
                "953ee0fe9c90e82b2d6301ccc19740da77c46960fb0c1f2ecdd376af52d1e016",
            ),
            (
                Some("off"),
                "",
                2845,
                "d970aa0605351253f956b53eb7612aeed52a64640aec78d98a1c9cedb522a593",
            ),
        ];
        for (splice, prior_review, expected_bytes, expected_sha256) in cases {
            let _ready_target =
                crate::switches::switch_env_guard(crate::switches::READY_TARGET_SWITCH_ENV, None);
            let _splice = crate::switch_env_guard(REDRAFT_SPLICE_SWITCH_ENV, splice);
            // 回包无所谓（解析必败）——captured prompt 才是断言对象。
            let completer = ScriptedReview(std::sync::Mutex::new((
                vec!["not json".to_owned()].into_iter(),
                Vec::new(),
            )));
            let _ = coach_redraft(
                &completer,
                None,
                &context,
                &previous,
                problems,
                prior_review,
            )
            .await;
            let prompts = completer.0.lock().unwrap().1.clone();
            assert_eq!(prompts.len(), 1, "恰一次捕获");
            let user = prompts[0]
                .split('\x1f')
                .nth(1)
                .expect("captured system\\x1fuser")
                .to_owned();
            assert_eq!(
                (user.len(), sha256_hex(&user)),
                (expected_bytes, expected_sha256.to_owned()),
                "REDRAFT_SPLICE={splice:?} prior_review={prior_review:?}：user 全文的 (字节数, sha256)"
            );
        }
    }

    /// sf24 R-b：`coach_redraft` 实际发出的 user 全文 == `redraft_user(...)` 的
    /// 产物，逐字节（回填开关三臂 × 前轮意见空/非空）。回填句用字面量喂给
    /// 纯函数——不经生产的开关判定：纯函数的参数面（渲染上下文 / 上一稿
    /// JSON / 打回问题 / 前轮意见 / 回填句）由此钉死，生产判定只决定第五个
    /// 参数给什么。
    #[tokio::test]
    #[serial_test::serial]
    async fn coach_redraft_sends_exactly_what_redraft_user_renders() {
        const SPLICE_SENTENCE: &str =
            "\n- 未点名节点由系统按上一稿原样回填，你对它们的改动不会生效；只需认真改被点名的部分。";
        let context = gapless_context();
        let previous = batch_of(vec![node(
            "用定义计算水温",
            vec![reference("水温", ConceptTier::Know)],
            vec![],
        )]);
        let previous_json = serde_json::to_string_pretty(&previous).unwrap();
        let problems = "- [teaches] 用定义计算水温: 缺前提（建议：补挂 assumes）";
        let history = "第 1 轮评审打回：\n- [teaches] 用定义计算水温: 缺前提（建议：补挂 assumes）";
        let cases: [(Option<&str>, &str, &str); 5] = [
            // (回填开关, 喂给纯函数的回填句, 前轮评审意见)
            (None, SPLICE_SENTENCE, ""),
            (None, SPLICE_SENTENCE, history),
            (Some("on"), SPLICE_SENTENCE, history),
            (Some("off"), "", history),
            (Some("off"), "", ""),
        ];
        for (splice, splice_sentence, prior_review) in cases {
            let _ready_target =
                crate::switch_env_guard(crate::switches::READY_TARGET_SWITCH_ENV, None);
            let _splice = crate::switch_env_guard(REDRAFT_SPLICE_SWITCH_ENV, splice);
            // 回包无所谓（解析必败）——captured prompt 才是断言对象。
            let completer = ScriptedReview(std::sync::Mutex::new((
                vec!["not json".to_owned()].into_iter(),
                Vec::new(),
            )));
            let _ = coach_redraft(
                &completer,
                None,
                &context,
                &previous,
                problems,
                prior_review,
            )
            .await;
            let prompts = completer.0.lock().unwrap().1.clone();
            assert_eq!(prompts.len(), 1, "恰一次捕获");
            let sent = prompts[0]
                .split('\x1f')
                .nth(1)
                .expect("captured system\\x1fuser");
            assert_eq!(
                sent,
                redraft_user(
                    &context.render(),
                    &previous_json,
                    problems,
                    prior_review,
                    splice_sentence,
                ),
                "REDRAFT_SPLICE={splice:?} prior_review={prior_review:?}：生产发出的 user 须与 redraft_user 逐字节相同"
            );
        }
    }

    /// sf24 R-b：带缺口的教练面渲染 == 无缺口渲染在【覆盖读数】块前恰插入
    /// 一个 `concept_gap_block(lines)` 的产物——块只出现一次、位置不变。块内
    /// 文字（块头 + 框架语 + 行）的逐字节钉在既有的
    /// `coach_render_carries_the_concept_gap_block_and_the_review_render_does_not`。
    #[test]
    #[serial_test::serial]
    fn coach_render_carries_exactly_what_concept_gap_block_renders() {
        let _ready_target =
            crate::switch_env_guard(crate::switches::READY_TARGET_SWITCH_ENV, None);
        let lines = "- 已教概念账中未见「容器」，本批节点直接依赖它（建议：后续批次先补教）\n\
                     - 「死锁」在已教账中没出现，本批 intent 以它为内容依赖";
        let gapless = gapless_context().render();
        let block = concept_gap_block(lines);
        let coach = CoachContext {
            concept_gaps: lines.to_owned(),
            ..gapless_context()
        }
        .render();
        assert_eq!(
            coach,
            gapless.replace("\n【覆盖读数", &format!("{block}\n【覆盖读数")),
            "带缺口的教练面 = 无缺口渲染在覆盖读数块前恰插入一个 concept_gap_block"
        );
        assert_eq!(
            coach.matches("【未处置概念缺口").count(),
            1,
            "缺口块恰出现一次：{coach}"
        );
    }

    // ── sf24 R-a：通用探针回放缝 `replay_raw_call` ─────────────────────────────

    /// 探针回放缝的捕获型替身：记录每次调用的 (model_override, system, user,
    /// 输出上限)，按序弹出预置回包（脚本用尽 = Err）。
    struct CapturingRawCall {
        calls: std::sync::Mutex<Vec<(Option<(String, String)>, String, String, u32)>>,
        replies: std::sync::Mutex<
            std::collections::VecDeque<Result<String, nomifun_common::AppError>>,
        >,
    }

    impl CapturingRawCall {
        fn new(replies: Vec<Result<String, nomifun_common::AppError>>) -> Self {
            Self {
                calls: std::sync::Mutex::new(Vec::new()),
                replies: std::sync::Mutex::new(replies.into()),
            }
        }
    }

    #[async_trait::async_trait]
    impl LearningCompleter for CapturingRawCall {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("探针回放缝只走 json+thinking 缝")
        }
        async fn complete_json_with_thinking(
            &self,
            model_override: Option<(&str, &str)>,
            system: &str,
            user: &str,
            max_tokens: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.calls.lock().unwrap().push((
                model_override.map(|(id, model)| (id.to_owned(), model.to_owned())),
                system.to_owned(),
                user.to_owned(),
                max_tokens,
            ));
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    Err(nomifun_common::AppError::Internal("script exhausted".into()))
                })
        }
    }

    /// sf24 R-a：通道 → 正式 system 提示词实际读取的进程开关清单（探针首行
    /// 回印面）。期望值是环境变量名的字面量——清单漏一个，读数就回印不到
    /// 那个开关。sf14：教练面与评审面（碎片契约的修法菜单）都新增读
    /// `NOMI_LEARNING_NO_REFERENCE_SWAP`，两通道清单同步。
    #[test]
    fn raw_call_channel_lists_the_switches_its_official_system_reads() {
        assert_eq!(
            RawCallChannel::Coach.system_switch_envs(),
            [
                "NOMI_LEARNING_READY_TARGET",
                "NOMI_LEARNING_ANTI_LOOP",
                "NOMI_LEARNING_NO_REFERENCE_SWAP",
                // ac6-1：基础语域与 scope 自洽两开关进教练 system 装配。
                "NOMI_LEARNING_BASIS_REGISTER",
                "NOMI_LEARNING_SCOPE_SELF_CONSISTENT",
            ]
            .as_slice()
        );
        assert_eq!(
            RawCallChannel::Review.system_switch_envs(),
            [
                "NOMI_LEARNING_REVIEW_PROVENANCE",
                "NOMI_LEARNING_REVIEW_V2",
                "NOMI_LEARNING_REVIEW_FRAGMENTS",
                "NOMI_LEARNING_REVIEW_CONTEXT_V2",
                "NOMI_LEARNING_NO_REFERENCE_SWAP",
            ]
            .as_slice()
        );
    }

    /// sf24 R-a：评审通道、不给 system 覆盖——发出的 system 就是当前进程开关
    /// 下 `concept_review_system()` 的正式提示词（on/off 两臂各取一次：开关变
    /// 了 system 跟着变，不是缓存的一份常量）；user 逐字节原样；输出上限 =
    /// 评审上限；回包原文返回、不解析（非 JSON 的回包照样原样返回）。env 是
    /// 进程全局态：`#[serial]` + 守卫钉四个评审开关。
    #[tokio::test]
    #[serial_test::serial]
    async fn replay_raw_call_review_channel_sends_the_official_system_and_returns_the_raw_reply() {
        const RAW_USER: &str = "【学习目标】\n系统学习「编程语言」的核心机制族\n\n【待审批次】\n{\"nodes\":[{\"title\":\"类型转换\",\"est\":25}]}\n";
        const REPLY: &str = "这不是 JSON——回包原文返回，不解析";
        let official = |provenance: Option<&'static str>| async move {
            let _provenance = crate::switch_env_guard(REVIEW_PROVENANCE_SWITCH_ENV, provenance);
            let _v2 = crate::switch_env_guard(REVIEW_V2_SWITCH_ENV, None);
            let _fragments = crate::switch_env_guard(REVIEW_FRAGMENTS_SWITCH_ENV, None);
            let _context = crate::switch_env_guard(REVIEW_CONTEXT_V2_SWITCH_ENV, None);
            let completer = CapturingRawCall::new(vec![Ok(REPLY.to_owned())]);
            let reply =
                replay_raw_call(&completer, None, RawCallChannel::Review, None, RAW_USER).await;
            let calls = completer.calls.lock().unwrap().clone();
            (reply, calls, concept_review_system())
        };

        let (reply, calls, system_on) = official(None).await;
        assert_eq!(reply.unwrap(), REPLY, "回包原文返回");
        let [(model, system, user, max_tokens)] = calls.as_slice() else {
            panic!("恰一次调用：{calls:?}");
        };
        assert!(model.is_none(), "不带模型选择就原样传 None");
        assert_eq!(system, &system_on, "system = 当前开关下的正式评审提示词");
        assert!(system.contains("term_provenance"), "on 臂（未设 = 开）");
        assert_eq!(user, RAW_USER, "user 逐字节原样");
        assert_eq!(*max_tokens, 16384, "评审输出上限");

        let (_, calls_off, system_off) = official(Some("off")).await;
        let [(_, system, _, _)] = calls_off.as_slice() else {
            panic!("恰一次调用：{calls_off:?}");
        };
        assert_eq!(system, &system_off, "off 臂：system 随进程开关变");
        assert_ne!(system, &system_on, "开关变了 system 必须跟着变");
        assert!(!system.contains("term_provenance"), "off 臂不含挂号表输出契约");
    }

    /// sf24 R-a：教练通道——system 是 `coach_system()` 的正式提示词（随教练面
    /// 开关变）、输出上限 = 教练上限、user 逐字节原样。env 是进程全局态：
    /// `#[serial]` + 守卫钉两个教练面开关。
    #[tokio::test]
    #[serial_test::serial]
    async fn replay_raw_call_coach_channel_sends_the_official_system_with_the_coach_token_budget() {
        const RAW_USER: &str = "【学习目标】\n学会手冲一杯咖啡\n\n【上一稿（整批被打回）】\n{\"nodes\":[]}\n";
        let official = |anti_loop: Option<&'static str>| async move {
            let _ready_target =
                crate::switch_env_guard(crate::switches::READY_TARGET_SWITCH_ENV, None);
            let _anti_loop = crate::switch_env_guard(ANTI_LOOP_SWITCH_ENV, anti_loop);
            let completer = CapturingRawCall::new(vec![Ok("{}".to_owned())]);
            let reply =
                replay_raw_call(&completer, None, RawCallChannel::Coach, None, RAW_USER).await;
            let calls = completer.calls.lock().unwrap().clone();
            (reply, calls, coach_system())
        };

        let (reply, calls, system_on) = official(None).await;
        assert_eq!(reply.unwrap(), "{}");
        let [(model, system, user, max_tokens)] = calls.as_slice() else {
            panic!("恰一次调用：{calls:?}");
        };
        assert!(model.is_none());
        assert_eq!(system, &system_on, "system = 当前开关下的正式教练提示词");
        assert!(system.contains("边界只写一次"), "on 臂（未设 = 开）");
        assert_eq!(user, RAW_USER, "user 逐字节原样");
        assert_eq!(*max_tokens, 32768, "教练输出上限");

        let (_, calls_off, system_off) = official(Some("off")).await;
        let [(_, system, _, _)] = calls_off.as_slice() else {
            panic!("恰一次调用：{calls_off:?}");
        };
        assert_eq!(system, &system_off, "off 臂：system 随进程开关变");
        assert_ne!(system, &system_on);
        assert!(!system.contains("边界只写一次"), "off 臂不含边界去重条款");
    }

    /// sf24 R-a：给了 system 覆盖就逐字节用覆盖的，正式提示词不参与（两通道
    /// 同理）；`model_override` 原样透传给 completer。
    #[tokio::test]
    async fn replay_raw_call_uses_the_system_override_verbatim_and_passes_the_model_pick_through() {
        let candidate = "候选评审提示词\n1. 只输出 JSON 对象\n";
        let provider = nomifun_common::ProviderId::new();
        for channel in [RawCallChannel::Coach, RawCallChannel::Review] {
            let completer = CapturingRawCall::new(vec![Ok("{}".to_owned())]);
            let reply = replay_raw_call(
                &completer,
                Some((&provider, "AIPC-deepseek-v4-flash")),
                channel,
                Some(candidate),
                "user 原文",
            )
            .await;
            assert_eq!(reply.unwrap(), "{}");
            let calls = completer.calls.lock().unwrap().clone();
            let [(model, system, user, _)] = calls.as_slice() else {
                panic!("恰一次调用");
            };
            assert_eq!(
                model.as_ref(),
                Some(&(provider.as_str().to_owned(), "AIPC-deepseek-v4-flash".to_owned())),
                "模型选择原样透传"
            );
            assert_eq!(system, candidate, "{channel:?}：system 覆盖逐字节生效");
            assert_eq!(user, "user 原文");
        }
    }

    /// sf24 R-a：只调一次、不重试——传输失败原样上抛（恰一次调用）；不过门、
    /// 不解析——违反评审契约的回包照样原样返回。
    #[tokio::test]
    async fn replay_raw_call_makes_a_single_attempt_and_never_retries_or_gates() {
        let completer = CapturingRawCall::new(vec![Err(nomifun_common::AppError::Timeout(
            "coach call timed out".into(),
        ))]);
        let reply = replay_raw_call(&completer, None, RawCallChannel::Review, Some("sys"), "user").await;
        assert!(
            matches!(reply, Err(nomifun_common::AppError::Timeout(_))),
            "传输失败原样上抛：{reply:?}"
        );
        assert_eq!(
            completer.calls.lock().unwrap().len(),
            1,
            "不重试：恰一次调用"
        );

        let contract_breaking = "{\"verdict\":\"maybe\",\"problems\":\"not-an-array\"}";
        let completer = CapturingRawCall::new(vec![Ok(contract_breaking.to_owned())]);
        let reply = replay_raw_call(&completer, None, RawCallChannel::Review, Some("sys"), "user").await;
        assert_eq!(
            reply.unwrap(),
            contract_breaking,
            "不过门、不解析：违约回包原样返回"
        );
    }

    // ── rs10 分块冻结探针缝（staged_review_system + 机械核薄封装）────────────

    /// rs10 探针夹具批：一节点（teaches 水温）+ 一铸名「滤杯」（定义含「器具」
    /// 供常识行逐字落地）；known 面 = 手冲入门 ∪ 滤杯 ∪ 水温（水温进 covered）。
    fn staged_probe_batch() -> ProposedBatch {
        ProposedBatch {
            nodes: vec![ProposedNode {
                title: "手冲入门".into(),
                purpose: String::new(),
                intent: String::new(),
                scope: String::new(),
                est: Some(20),
                difficulty: None,
                teaches: vec![reference("水温", ConceptTier::Apply)],
                assumes: Vec::new(),
            }],
            mints: vec![ConceptMint {
                canonical: "滤杯".into(),
                aliases: Vec::new(),
                definition: "承接咖啡粉、让热水穿过粉层萃取的器具。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        }
    }

    fn staged_probe_known() -> Vec<String> {
        vec!["手冲入门".into(), "滤杯".into(), "水温".into()]
    }

    /// rs10 R-a：分轮 system 的三段各自显式声明「只输出被索取的块」纪律；
    /// 索取块清单织进 Table/Fragments 两轮的 system；聚合轮不带块清单，且
    /// 带冻结纪律（已核定行不得改写、不得洗成常识）。
    #[test]
    fn staged_review_system_declares_the_blocks_only_contract_per_stage() {
        let table = staged_review_system(StagedReviewStage::Table, &["滤杯", "迭代器协议"]);
        assert!(
            table.contains("本轮只输出被索取的块") && table.contains("禁止输出其它键"),
            "表轮必须显式只索取被点名的块：{table}"
        );
        assert!(table.contains("逐块独立判定"), "表轮逐块独立判定：{table}");
        assert!(table.contains("【本轮索取的块】"), "索取块清单进 system：{table}");
        assert!(
            table.contains("滤杯") && table.contains("迭代器协议"),
            "块名逐字进清单：{table}"
        );
        assert!(
            table.contains("term_provenance") && table.contains("缺失"),
            "表轮带挂号表契约（含缺失自认通道）：{table}"
        );

        let fragments = staged_review_system(StagedReviewStage::Fragments, &["闷蒸"]);
        assert!(
            fragments.contains("本轮只输出被索取的块") && fragments.contains("禁止输出其它键"),
            "碎片轮必须显式只索取被点名的片段：{fragments}"
        );
        assert!(
            fragments.contains("逐块独立判定"),
            "碎片轮逐块独立判定：{fragments}"
        );
        assert!(
            fragments.contains("【本轮索取的块】") && fragments.contains("闷蒸"),
            "被点名片段进清单：{fragments}"
        );
        assert!(
            fragments.contains("problems"),
            "碎片轮带判名词配 problems 指名的契约：{fragments}"
        );

        let verdict = staged_review_system(StagedReviewStage::Verdict, &[]);
        assert!(
            verdict.contains("本轮只输出被索取的块") && verdict.contains("禁止输出其它键"),
            "聚合轮显式只索取 verdict 块：{verdict}"
        );
        assert!(
            verdict.contains("机器核过的事实") && verdict.contains("不得改写"),
            "聚合轮带冻结纪律：{verdict}"
        );
        assert!(
            verdict.contains("洗成常识"),
            "聚合轮禁洗常识（锚病历根因）：{verdict}"
        );
        assert!(
            verdict.contains("verdict") && verdict.contains("problems") && verdict.contains("reuse")
                && verdict.contains("findings"),
            "聚合轮索取四个输出键：{verdict}"
        );
        assert!(
            !verdict.contains("【本轮索取的块】"),
            "聚合轮 blocks=[] 不渲染块清单：{verdict}"
        );
    }

    /// rs10 R-a：分轮 system 是新增常量——与现行单回合提示词不同文
    /// （单回合臂 = `concept_review_system()` 原样，既有常量一字不动）。
    #[test]
    fn staged_review_system_is_a_new_text_not_the_single_round_prompt() {
        let single = concept_review_system();
        for (stage, blocks) in [
            (StagedReviewStage::Table, vec!["滤杯"]),
            (StagedReviewStage::Fragments, vec!["闷蒸"]),
            (StagedReviewStage::Verdict, vec![]),
        ] {
            let staged = staged_review_system(stage, &blocks);
            assert_ne!(
                staged, single,
                "分轮 system {stage:?} 不得与单回合提示词同文"
            );
        }
    }

    /// rs10 R-a：薄封装前后逐字段相等（干净表臂）——封装的 accepted/violations
    /// 与直接调 `validate_term_provenance_domain`（同源装配）逐字段一致。
    #[test]
    fn provenance_table_check_matches_the_direct_mechanical_check_field_for_field() {
        let batch = staged_probe_batch();
        let batch_json = serde_json::to_string(&batch).unwrap();
        let rows_json = r#"[
            {"concept":"滤杯","term":"器具","source":"常识"},
            {"concept":"滤杯","term":"水温","source":"已教","ref":"水温"}
        ]"#;
        let check = provenance_table_check(&batch_json, &staged_probe_known(), rows_json);
        assert!(check.violations.is_empty(), "干净表无死因：{check:?}");
        assert_eq!(check.accepted, vec![0, 1], "全部行被接受");

        // 直接调同款（封装文档所载的同源装配：known 小写折叠 → 兼容构造、
        // stage1 分档与 void 开关按进程现取）逐字段对照。
        let known: HashSet<String> = staged_probe_known()
            .iter()
            .map(|name| name.trim().to_lowercase())
            .collect();
        let domain = provenance::ProvenanceDomain::from_known_names(&known);
        let mut rows =
            serde_json::from_str::<Vec<provenance::TermProvenance>>(rows_json).unwrap();
        let direct = provenance::validate_term_provenance_domain(
            &mut rows,
            false,
            &batch,
            &domain,
            &[],
            review_provenance_stage1_mode(!domain.covered.is_empty()),
            crate::switches::provenance_void_circular_enabled(),
        );
        let outcome = direct.expect("直接调同判通过");
        assert_eq!(outcome.rows, 2, "行数读数一致");
        assert!(outcome.voided.is_empty(), "干净表无作废行");
        assert_eq!(
            check.accepted,
            (0..2).collect::<Vec<_>>(),
            "accepted = 存活行下标（与 outcome 的 voided 过滤一致）"
        );
    }

    /// rs10 R-a：薄封装前后逐字段相等（违规臂）——封装的 violations 死因与
    /// 直接调的 Err 逐字节相等，accepted 清空（机械核整表否决时无冻结行）。
    #[test]
    fn provenance_table_check_carries_the_direct_death_cause_verbatim() {
        let batch_json = serde_json::to_string(&staged_probe_batch()).unwrap();
        let rows_json = r#"[{"concept":"滤杯","term":"水温","source":"已教","ref":"不在册"}]"#;
        let check = provenance_table_check(&batch_json, &staged_probe_known(), rows_json);
        assert!(check.accepted.is_empty(), "整表否决 = 无冻结行：{check:?}");

        let known: HashSet<String> = staged_probe_known()
            .iter()
            .map(|name| name.trim().to_lowercase())
            .collect();
        let domain = provenance::ProvenanceDomain::from_known_names(&known);
        let mut rows =
            serde_json::from_str::<Vec<provenance::TermProvenance>>(rows_json).unwrap();
        let reason = provenance::validate_term_provenance_domain(
            &mut rows,
            false,
            &staged_probe_batch(),
            &domain,
            &[],
            review_provenance_stage1_mode(!domain.covered.is_empty()),
            crate::switches::provenance_void_circular_enabled(),
        )
        .expect_err("直接调同判否决");
        assert_eq!(
            check.violations,
            vec![format!("挂号表不可用:{reason}")],
            "死因逐字节对齐生产格式（挂号表不可用:…）"
        );
    }

    /// rs10 R-a：行级作废（sf13）——循环自证/自落行不连坐整表，封装的
    /// accepted 只收存活行（与 outcome.voided 过滤一致）。
    #[test]
    #[serial_test::serial]
    fn provenance_table_check_excludes_voided_rows_from_accepted() {
        let _guard = crate::switches::switch_env_guard(
            crate::switches::PROVENANCE_VOID_CIRCULAR_SWITCH_ENV,
            Some("on"),
        );
        let batch_json = serde_json::to_string(&staged_probe_batch()).unwrap();
        let rows_json = r#"[
            {"concept":"滤杯","term":"器具","source":"常识"},
            {"concept":"滤杯","term":"滤杯","source":"自教","ref":"滤杯"}
        ]"#;
        let check = provenance_table_check(&batch_json, &staged_probe_known(), rows_json);
        assert!(check.violations.is_empty(), "作废不连坐：{check:?}");
        assert_eq!(check.accepted, vec![0], "自落行作废，accepted 只收存活行");
    }

    /// rs10 R-a：表键解析失败（词表外 source）= 形状缺陷死因，与生产
    /// 「结论不可解析」同文；serde default 容旧（缺 ref 的常识行照常解析）。
    #[test]
    fn provenance_table_check_reports_shape_drift_and_tolerates_legacy_rows() {
        let batch_json = serde_json::to_string(&staged_probe_batch()).unwrap();
        let off_vocabulary = r#"[{"concept":"滤杯","term":"水温","source":"道听途说","ref":"水温"}]"#;
        let check = provenance_table_check(&batch_json, &staged_probe_known(), off_vocabulary);
        assert!(
            check
                .violations
                .iter()
                .any(|violation| violation.starts_with("挂号表不可用：结论不可解析（表形状缺陷）：")),
            "词表外 source = 形状缺陷死因：{check:?}"
        );
        assert!(check.accepted.is_empty(), "解析失败 = 无冻结行");

        // 容旧：常识行缺 ref（serde default）照常解析并接受。
        let legacy = r#"[{"concept":"滤杯","term":"器具","source":"常识"}]"#;
        let check = provenance_table_check(&batch_json, &staged_probe_known(), legacy);
        assert!(check.violations.is_empty(), "容旧行无死因：{check:?}");
        assert_eq!(check.accepted, vec![0]);
    }

    /// rs10 R-a：碎片薄封装前后逐字段相等——噪声全裁臂（封装 accepted = 全部
    /// 裁决行、unhandled 与直接调 `validate_fragments` 一致）。
    #[test]
    fn fragments_check_matches_the_direct_mechanical_check_field_for_field() {
        let batch = staged_probe_batch();
        let batch_json = serde_json::to_string(&batch).unwrap();
        let naming_json = r#"[
            {"term":"滤杯","source":"definition"},
            {"term":"闷蒸","source":"definition"}
        ]"#;
        let rows_json = r#"{"fragments":[
            {"term":"滤杯","verdict":"噪声","source":"definition","note":"铸名核心词"},
            {"term":"闷蒸","verdict":"噪声","source":"definition","note":"切词碎片"}
        ]}"#;
        let check = fragments_check(naming_json, rows_json, &batch_json);
        assert!(check.violations.is_empty(), "噪声全放行：{check:?}");
        assert_eq!(check.accepted, vec![0, 1], "裁决行全部被接受");
        assert!(check.unhandled.is_empty(), "无未处置片段");

        // 直接调同款（pass = problems 为空派生——碎片轮无 verdict 通道）。
        let naming: Vec<fragment_verdict::NameFragment> =
            serde_json::from_str::<Vec<StagedNamingRow>>(naming_json)
                .unwrap()
                .into_iter()
                .map(|row| fragment_verdict::NameFragment {
                    term: row.term,
                    source: row.source,
                })
                .collect();
        let verdicts =
            serde_json::from_str::<Vec<fragment_verdict::FragmentVerdict>>(r#"[
            {"term":"滤杯","verdict":"噪声","source":"definition","note":"铸名核心词"},
            {"term":"闷蒸","verdict":"噪声","source":"definition","note":"切词碎片"}
        ]"#)
            .unwrap();
        let direct = fragment_verdict::validate_fragments(
            &verdicts,
            true,
            &[],
            &naming,
            &batch,
        )
        .expect("直接调同判通过");
        assert!(
            direct.is_empty(),
            "直接调 unhandled 与封装一致：{:?} vs {:?}",
            direct,
            check.unhandled
        );
    }

    /// rs10 R-a：未处置片段如实进 unhandled（不洗）；「名词」裁决缺 problems
    /// 指名 = 自相矛盾死因（与直接调的 Err 逐字节相等）；配 problems 指名的
    /// 名词裁决过核。
    #[test]
    fn fragments_check_reports_unhandled_and_the_noun_contradiction_verbatim() {
        let batch_json = serde_json::to_string(&staged_probe_batch()).unwrap();
        let naming_json = r#"[
            {"term":"滤杯","source":"definition"},
            {"term":"闷蒸","source":"definition"}
        ]"#;

        // 未处置：闷蒸无裁决行 → unhandled（封装与直接调一致）。
        let unhandled_rows = r#"{"fragments":[{"term":"滤杯","verdict":"噪声","note":"铸名核心词"}]}"#;
        let check = fragments_check(naming_json, unhandled_rows, &batch_json);
        assert_eq!(check.unhandled, vec!["闷蒸".to_owned()], "未处置如实上报");
        assert_eq!(check.accepted, vec![0], "已有裁决行被接受");

        // 名词无指名 = 死因。
        let noun_bare = r#"{"fragments":[{"term":"闷蒸","verdict":"名词","source":"definition","note":"像样名词"}]}"#;
        let check = fragments_check(naming_json, noun_bare, &batch_json);
        assert!(check.accepted.is_empty(), "死因轮无冻结裁决：{check:?}");

        let naming: Vec<fragment_verdict::NameFragment> =
            serde_json::from_str::<Vec<StagedNamingRow>>(naming_json)
                .unwrap()
                .into_iter()
                .map(|row| fragment_verdict::NameFragment {
                    term: row.term,
                    source: row.source,
                })
                .collect();
        let verdicts = serde_json::from_str::<Vec<fragment_verdict::FragmentVerdict>>(r#"[
            {"term":"闷蒸","verdict":"名词","source":"definition","note":"像样名词"}
        ]"#)
        .unwrap();
        let reason = fragment_verdict::validate_fragments(&verdicts, true, &[], &naming, &staged_probe_batch())
            .expect_err("直接调同判否决");
        assert_eq!(
            check.violations,
            vec![format!("碎片裁决不可用:{reason}")],
            "死因逐字节对齐生产格式（碎片裁决不可用:…）"
        );

        // 名词 + problems 指名 = 过核（另一片段的噪声裁决照常在册）。
        let noun_named = r#"{"fragments":[
            {"term":"滤杯","verdict":"噪声","note":"铸名核心词"},
            {"term":"闷蒸","verdict":"名词","source":"definition","note":"像样名词"}
        ],"problems":[{"node":"","field":"mints","issue":"「闷蒸」是像样的领域名词却无出处","advice":"并入定义改写或自教"}]}"#;
        let check = fragments_check(naming_json, noun_named, &batch_json);
        assert!(check.violations.is_empty(), "指名后过核：{check:?}");
        assert_eq!(check.accepted, vec![0, 1]);
        assert!(check.unhandled.is_empty());
    }

    /// rs10 R-a：裁决词表外 = 形状缺陷死因；批材料/点名清单不可解析也如实报
    /// 死因（探针侧装配错误的可见面）。
    #[test]
    fn fragments_check_reports_shape_drift_and_unparseable_inputs() {
        let batch_json = serde_json::to_string(&staged_probe_batch()).unwrap();
        let naming_json = r#"[{"term":"滤杯","source":"definition"}]"#;
        let off_vocabulary = r#"{"fragments":[{"term":"滤杯","verdict":"不知道","note":"…"}]}"#;
        let check = fragments_check(naming_json, off_vocabulary, &batch_json);
        assert!(
            check
                .violations
                .iter()
                .any(|violation| violation.starts_with("碎片裁决不可用：结论不可解析（形状缺陷）：")),
            "词表外裁决 = 形状缺陷死因：{check:?}"
        );

        let check = fragments_check(naming_json, r#"{"fragments":[]}"#, "不是 JSON");
        assert!(
            check
                .violations
                .iter()
                .any(|violation| violation.starts_with("碎片裁决不可用:批材料不可解析")),
            "批材料不可解析如实报死因：{check:?}"
        );

        let bad_naming = r#"[{"term":"滤杯","source":"梦话"}]"#;
        let check = fragments_check(bad_naming, r#"{"fragments":[]}"#, &batch_json);
        assert!(
            check
                .violations
                .iter()
                .any(|violation| violation.starts_with("碎片裁决不可用:点名清单不可解析")),
            "点名清单不可解析如实报死因：{check:?}"
        );
    }
}
