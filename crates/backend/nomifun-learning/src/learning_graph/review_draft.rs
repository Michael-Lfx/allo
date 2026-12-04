//! 评审草稿内核（la1 R-a，纯探针）：同上下文评审循环里「模型经 draft 工具
//! 操作一台内存评审草稿、finish 门整份审计」的机器侧。设计谱系 = cg_* 两循
//! 环引擎的草稿图内核（草稿内核 + 工具词汇 + 每步机械校验 + finish 硬门）
//! 向评审面的平移；机械核复用 rs10 已真机验证的公开薄封装
//! （[`super::provenance_table_check`] / [`super::fragments_check`]）。
//!
//! 泄漏闸教训直接转化为内核设计规则：整份结论级不变量（缺失×pass）挂
//! `finish_audit` 门——提交时表与 verdict 同在一个产物里，检查点天然存在
//! （分块形态败因的镜像解，rs10 Resolution §D1）。
//!
//! 边界：纯内存、零 DB、零生产路径改动（`concept_review` / 既有 9 份提示词
//! 常量 / 机械核三件实现体一字不动）。草稿不持久化——生产化是 la1 达标后
//! 的独立数据闸票。
//!
//! 循环缝（`nomifun-ai-agent::replay_review_loop`）消费面：[`REVIEW_LOOP_SYSTEM`]
//! （system 单源）、[`DraftKernel`]（机械核输入装配 + 开场 user 渲染）、
//! [`ReviewDraft`]（内核）、[`DraftOp::from_instruction`]（wire 指令 → 内核
//! op 的唯一解析面）。

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{CoachContext, ProposedBatch, provenance};

/// 评审循环 system（la1 R-b 新常量，独立于既有 9 份）：语义从
/// [`super::CONCEPT_REVIEW_HEAD`] / [`super::CRITERION_ONE_V2`] /
/// [`super::TABLE_OUTPUT_CONTRACT`] / [`super::FRAGMENT_OUTPUT_CONTRACT`] /
/// [`super::CONCEPT_REVIEW_TAIL`] 相应段收窄 + draft 工具协议（op 词汇表、
/// 每 op 只动草稿、违规行标 violated 不炸轮、finish 门规则含缺失×pass、
/// 禁止空手结束）+「每次回包必须是单个 JSON 指令对象」。风格与既有提示词
/// 一致；单回合提示词一字不动（严格加法）。
pub const REVIEW_LOOP_SYSTEM: &str = r#"你是一名概念评审员：本批评审改为同上下文的多轮工具循环进行——你经 draft 工具逐字操作一台内存评审草稿（挂号表行集、碎片裁决、整份结论），机器对每次操作做机械校验，最后 draft_finish 时对整份草稿过门审计。结构门（机器，已通过）保证过：名字都能解析、每条 assumes 都被既往批次的已教账覆盖（同批兄弟的 teaches 与本批铸名不算供给）、批量与标题合法。你只查结构门查不了的概念面问题。

【材料纪律（与单回合评审一致）】
- 口径分层：【已教概念账】是跨课程全局账——学习者在其他课程学会的概念也在里面；【花名册】与【覆盖读数】是本课程口径。账非空而花名册为空是常态（老学习者开新课），不是材料矛盾，不要报。
- 事实以材料为准：【已教概念账】【花名册】与待批 JSON 里的 mints 是全部事实源——名单里有的就是有，没有的才是没有；不要凭印象断言「某概念没人教过」。
- 「简单」不等于常识——课程内的基础概念也要挂号；既像常识又像本课概念的两可词，按概念处理（要求挂号）。

【draft 工具协议——你的每次回包必须是单个 JSON 指令对象，不要任何解释、不要代码围栏】
四个操作（op），每次回包恰一个：
- { "op": "draft_patch_provenance", "term_provenance": [ 行… ] }：起草或更新挂号表行。每行形状：{ "concept": "提名名", "term": "该提名定义里引用或预设的领域名词", "source": "已教|已会声明|自教|常识|缺失", "ref": "出处概念名" }（常识/缺失行不写 ref）。同键（concept+term）重发 = 改写该行。行出处契约同单回合评审：自查首项自教行 ref ≠ 本行 concept（循环自证恒无效）；报已教/已会声明 ref 逐字照抄已教账正名或别名（登记表在册不等于已教，本批产出不是已教出处）；直接出处行 term 必须等于 ref 本身或其活跃别名；报自教 ref 逐字照抄教本行 concept 的节点自己的 teaches（批内兄弟不供给）；报常识不写 ref、term 逐字取自定义原文；查无出处如实报缺失——缺失是合法自认通道，绝不把缺口洗成常识。
- { "op": "draft_patch_fragments", "fragments": [ 行… ], "problems": [ 仅当裁了名词 ] }：逐条裁决机械点名清单的片段。每行形状：{ "term": "片段原文", "verdict": "噪声|名词|范围外", "source": "definition|node_title|intent|scope", "note": "一句话依据" }。裁名词必须同时在 problems 里指名该片段（issue 写清缺的是什么），否则该行机械核无效；problems 数组随本指令整体替换。范围外行必须引 [intent] 或 [scope] 来源且 term 逐字命中对应字段原文。
- { "op": "draft_set_verdict", "verdict": "pass|reject", "problems": […], "reuse": […], "findings": […] }：落整份结论（可多轮重落，最后落的一份算数）。判据同单回合评审：前提足够（内容真实依赖却无出处未声明 = 跳步，打回并指名缺的是哪一个；批内兄弟不算已教）；命名与内涵一致（应复用既有名写进 reuse 数组、不打回，concept_id 必须是评审材料里出现过的真实 id）；难度诚实；已挂号表里报「缺失」的行构成硬伤时必须在 problems 里指名该名词，不要当无缺口放行。problems 行形状：{ "node": "…", "field": "teaches|assumes|mints|title|difficulty", "issue": "…", "advice": "…" }；按严重度降序至多 8 条；一条硬伤都没有就 pass，绝不凑问题。
- { "op": "draft_finish" }：请求过门。机器对整份草稿重跑全部机械核：挂号表整表核对（提名全覆盖、行出处、作废行）、缺失×pass 整份不变量（草稿含缺失行而 verdict=pass → 拒门「缺口未打回」）、碎片裁决全覆盖、契约形状核。拒门回灌死因——逐条修复后重新 draft_finish。

【循环纪律】
- 每次操作后机器回灌【draft 工具结果】（op 名、版本号、已接受行数、违规死因清单）。违规行留在草稿里标 violated——违规不炸轮，但你必须在后续轮次重发同键改正；finish 时仍有违规行 = 拒门。
- **轮次预算收敛**：轮次预算有限（默认 12，最多 20），打满未 finish 的草稿按未完成处置。收敛手法：每个提名一次性提交它需要的**全部**挂号行（不要逐行多轮试探）；违规行的改正合并进下一轮同键重发；挂号表全部落行、缺失行已定处置后，尽快落 verdict 并 draft_finish。
- 禁止空手结束：draft_finish 前必须至少有过一次 patch 操作；只输出文字、不下指令，等于拒绝评审。
- 非法 op / 非法 JSON 记一次协议违规并回灌死因；两次协议违规评审终止（degraded）。
"#;

/// draft 工具词汇的 wire 名（la1 R-b 协议；与 [`REVIEW_LOOP_SYSTEM`] 的 op
/// 词汇表互钉——改一处须同步，互钉由测试守护）。
pub const DRAFT_OP_PATCH_PROVENANCE: &str = "draft_patch_provenance";
pub const DRAFT_OP_PATCH_FRAGMENTS: &str = "draft_patch_fragments";
pub const DRAFT_OP_SET_VERDICT: &str = "draft_set_verdict";
pub const DRAFT_OP_FINISH: &str = "draft_finish";

/// 机械核的输入包（la1 R-a）：批 + 已知域 + 点名清单——[`ReviewDraft::apply`]
/// 与 [`ReviewDraft::finish_audit`] 每次机械校验的同一事实面。装配单源：
/// 已知域与点名清单的推导与 [`super::replay_concept_review`] 同缝（known
/// 小写折叠 ∪ lexicon 接地词 ∪ 课程语境词；点名清单 `derive_naming_list`
/// 生产同源），开场 user 渲染与生产评审 user 同形状。
pub struct DraftKernel {
    /// 完整批（整表核对/提名全覆盖的事实面）。
    pub(crate) batch: ProposedBatch,
    pub(crate) batch_json: String,
    /// 已知域（`provenance_table_check` 的 `domain_known`，装配已折叠小写）。
    pub(crate) domain_known: Vec<String>,
    /// 机械点名清单（`fragments_check` 的 `naming_json` + 读数分源）。
    pub(crate) naming: Vec<super::fragment_verdict::NameFragment>,
    pub(crate) naming_json: String,
    /// 点名词（合并渲染口径去重保序——读数面）。
    naming_terms: Vec<String>,
    /// 开场 user（生产评审 user 同形状：render_for_review + 【待审批次】 +
    /// 批 JSON + 候选词块 + 点名清单块）。
    opening_user: String,
}

impl DraftKernel {
    /// 装配（la1 R-b 循环缝与测试共用的单源）：lexicon 解析失败 = fail loud
    /// （资产坏了不能悄悄放行，[`super::lexicon::parse_base`] 同律）。
    pub fn assemble(
        batch: &ProposedBatch,
        context: &CoachContext,
        known_names: &[String],
    ) -> Result<Self, nomifun_common::AppError> {
        let base = super::lexicon::parse_base().map_err(nomifun_common::AppError::Internal)?;
        let course_lexicon = super::lexicon::course_lexicon_from_snapshot(None)
            .map_err(nomifun_common::AppError::Internal)?;
        let mut known: Vec<String> = known_names.to_vec();
        known.extend(super::lexicon::grounded_words(&base, &course_lexicon));
        // 课程语境词（u04 on 臂同缝）：目标文本切片进已知面——生产评审的已知
        // 面同款（replay_concept_review 原样复用；off 臂函数自回空表）。
        known.extend(crate::service::course_context_terms(&context.goal, &context.goal));
        let naming = super::fragment_verdict::derive_naming_list(batch, &known, &course_lexicon);
        let naming_json = serde_json::to_string(
            &naming
                .iter()
                .map(|frag| json!({"term": frag.term, "source": frag.source.as_str()}))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default();
        let naming_terms: Vec<String> = super::fragment_verdict::merged_unique_terms(&naming)
            .into_iter()
            .map(str::to_owned)
            .collect();
        // 开场 user（la1 R-b：render_for_review + 批 JSON，照生产形状）——
        // 与 [`super::concept_review`] 的 user 装配同缝（候选词块按进程开关、
        // 点名清单块随碎片面；循环探针恒走当前进程开关，无覆盖面）。
        let batch_json = serde_json::to_string(batch).unwrap_or_default();
        let words_block = super::provenance_candidates_block(batch);
        let mut opening_user =
            format!("{}\n\n【待审批次】\n{batch_json}{words_block}", context.render_for_review());
        opening_user
            .push_str(&super::fragment_verdict::naming_list_block(&naming));
        Ok(Self {
            batch: batch.clone(),
            batch_json,
            domain_known: known,
            naming,
            naming_json,
            naming_terms,
            opening_user,
        })
    }

    /// 开场 user（循环第 0 轮的 user 消息；装配期渲染一次，逐轮复用）。
    pub fn opening_user(&self) -> &str {
        &self.opening_user
    }

    /// 点名词（合并渲染口径去重保序；读数面）。
    pub fn naming_terms(&self) -> &[String] {
        &self.naming_terms
    }

    /// 块作用域批 JSON（rs10 同款）：mints / new_aliases 过滤到单条提名——
    /// 逐块机械核的提名覆盖面随块收窄（整批核对会让逐块 patch 恒死
    /// 「提名缺挂号表行：其它块」）。
    pub(crate) fn scoped_batch_json(&self, concept_key: &str) -> String {
        let mut scoped = self.batch.clone();
        scoped
            .mints
            .retain(|mint| mint.canonical.trim().to_lowercase() == concept_key);
        scoped
            .new_aliases
            .retain(|alias| alias.name.trim().to_lowercase() == concept_key);
        serde_json::to_string(&scoped).unwrap_or_else(|_| self.batch_json.clone())
    }
}

/// 一条 draft 指令（la1 R-a）：wire JSON → 内核 op 的载荷（[`DraftOp::from_instruction`]
/// 解析；行载荷保持模型发来的原样 Value——机械核薄封装自己再解析，解析
/// 失败如实记账为违规，机器不替模型补结论）。
#[derive(Debug, Clone, PartialEq)]
pub enum DraftOp {
    /// 挂号表行起草/更新（载荷键 `term_provenance`）。
    PatchProvenance { rows: Vec<Value> },
    /// 碎片裁决起草/更新（载荷键 `fragments` + `problems` 整体替换）。
    PatchFragments { fragments: Vec<Value>, problems: Vec<Value> },
    /// 整份结论（整体替换；最后落的一份算数）。
    SetVerdict { verdict: Value },
}

impl DraftOp {
    /// wire 指令对象 → 内核 op（la1 R-b 协议的唯一解析面）。返回 Err =
    /// 非法 op / 载荷形状缺陷（死因原文，循环缝原样回灌）。
    pub fn from_instruction(value: &Value) -> Result<Self, String> {
        let Some(map) = value.as_object() else {
            return Err("指令必须是单个 JSON 对象".into());
        };
        let op = map
            .get("op")
            .and_then(Value::as_str)
            .ok_or("缺 op 字段（必须是四个 draft op 之一）")?;
        match op {
            DRAFT_OP_PATCH_PROVENANCE => {
                let rows = match map.get("term_provenance") {
                    Some(Value::Array(rows)) => rows.clone(),
                    _ => return Err("draft_patch_provenance 缺 term_provenance 数组".into()),
                };
                Ok(DraftOp::PatchProvenance { rows })
            }
            DRAFT_OP_PATCH_FRAGMENTS => {
                let fragments = match map.get("fragments") {
                    Some(Value::Array(rows)) => rows.clone(),
                    _ => return Err("draft_patch_fragments 缺 fragments 数组".into()),
                };
                let problems = match map.get("problems") {
                    Some(Value::Array(rows)) => rows.clone(),
                    Some(_) => return Err("problems 不是数组".into()),
                    // 缺席 = 空表（容旧形状；裁名词必须配 problems 由机械核执法）。
                    None => Vec::new(),
                };
                Ok(DraftOp::PatchFragments { fragments, problems })
            }
            DRAFT_OP_SET_VERDICT => {
                // 整份结论面 = 整个指令对象（verdict/problems/reuse/findings
                // 同在其上；op 键无害——validate_review 按名读字段）。
                Ok(DraftOp::SetVerdict { verdict: value.clone() })
            }
            other => Err(format!(
                "非法 op「{other}」（必须是 {DRAFT_OP_PATCH_PROVENANCE} / \
                 {DRAFT_OP_PATCH_FRAGMENTS} / {DRAFT_OP_SET_VERDICT} / {DRAFT_OP_FINISH}）"
            )),
        }
    }

    /// op 的 wire 名（读数面：TurnStat.op）。
    pub fn wire_name(&self) -> &'static str {
        match self {
            DraftOp::PatchProvenance { .. } => DRAFT_OP_PATCH_PROVENANCE,
            DraftOp::PatchFragments { .. } => DRAFT_OP_PATCH_FRAGMENTS,
            DraftOp::SetVerdict { .. } => DRAFT_OP_SET_VERDICT,
        }
    }
}

/// 一次 draft 操作的探针读数（la1 R-b 工具结果行「【draft 工具结果】op=…
/// 版本=N 已接受=x 违规=[逐条死因]」的数据源；违规只记账不炸轮）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftOpResult {
    /// op 名（wire 词汇）。
    pub op: &'static str,
    /// 本次操作被机械核接受进草稿的行数（挂号表行 / 碎片裁决行 / 0）。
    pub accepted: usize,
    /// 逐条死因（违规行记账 + 未处置片段清单；空 = 全部接受）。
    pub violations: Vec<String>,
}

impl Default for DraftOpResult {
    fn default() -> Self {
        Self { op: "", accepted: 0, violations: Vec::new() }
    }
}

/// 草稿行状态（la1 R-a）：违规行留在草稿标 violated，finish 门拦截。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftRowStatus {
    Accepted,
    Violated,
}

/// 评审草稿内核（la1 R-a 票面形态）：提名名（小写键）→ 挂号行集 + 行状态、
/// 逐词裁决行集、整份结论、版本计数。纯内存、零 DB。
#[derive(Debug, Clone, Default)]
pub struct ReviewDraft {
    pub(crate) provenance: BTreeMap<String, Vec<DraftRow>>,
    pub(crate) fragments: Vec<DraftFragmentRow>,
    /// 碎片裁决配套的 problems 面（draft_patch_fragments 整体替换）。
    pub(crate) fragment_problems: Vec<Value>,
    pub(crate) verdict: Option<DraftVerdict>,
    /// 每 op +1（读数面：smoke 臂 versions=<内核版本数>）。
    pub(crate) version: u64,
    /// patch op 计数（禁止空手结束的判据；SetVerdict 不算 patch）。
    pub(crate) patch_ops: usize,
    /// 守恒账（rs10 R-d 平移）：键 → 首次被接受时的四元组；成功 patch 改写
    /// 已接受键的四元组 = 一次改写（守恒率读数）。
    pub(crate) first_accepted: BTreeMap<(String, String), (String, String, String, String)>,
    pub(crate) rewrites: usize,
}

/// 挂号草稿一行：模型原样载荷 + 状态 + 违规死因。
#[derive(Debug, Clone, PartialEq)]
pub struct DraftRow {
    /// 行键（concept+term，trim + 小写折叠；载荷非对象或缺键 = 空串键——
    /// 机械核会报形状缺陷，行按 violated 记账）。
    pub(crate) key: (String, String),
    pub(crate) concept_key: String,
    /// 模型发来的行原文（finish 序列化保真；机器不重排行内字段）。
    pub(crate) raw: Value,
    pub(crate) status: DraftRowStatus,
    pub(crate) death: Option<String>,
}

/// 碎片裁决草稿一行（同形状）：term 键。
#[derive(Debug, Clone, PartialEq)]
pub struct DraftFragmentRow {
    pub(crate) term_key: String,
    pub(crate) raw: Value,
    pub(crate) status: DraftRowStatus,
    pub(crate) death: Option<String>,
}

/// 整份结论（draft_set_verdict 落下的原样对象）。
#[derive(Debug, Clone, PartialEq)]
pub struct DraftVerdict {
    pub(crate) value: Value,
}

/// 过门产物（la1 R-a）：形状对齐 [`super::ReviewOutcome`] 六字段——problems/
/// reuse/findings/degraded + 两机械读数；调用方（循环缝 / smoke 臂）无感
/// （rs10 已证形状不变则外层零触碰）。reuse/findings 用 serde 同形公开镜像
/// （正主 `ReuseRuling`/`ReviewFinding` 为 pub(crate)），字段名逐字一致。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftFinal {
    pub problems: Vec<super::ReviewProblem>,
    pub reuse: Vec<DraftReuse>,
    pub findings: Vec<DraftFinding>,
    pub degraded: bool,
    pub provenance_readout: super::ReplayProvenanceReadout,
    pub fragments_readout: super::ReplayFragmentReadout,
}

/// 复用裁决的公开镜像（`ReuseRuling` serde 同形：name + concept_id）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DraftReuse {
    pub name: String,
    pub concept_id: String,
}

/// findings 观察的公开镜像（`ReviewFinding` serde 同形）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DraftFinding {
    pub node: String,
    pub field: String,
    pub issue: String,
    #[serde(default)]
    pub advice: String,
}

/// 缺失×pass 整份不变量的死因措辞（la1 R-a：逐字对齐
/// `provenance::validate_term_provenance_domain` 的 :793 文案——同一不变量在
/// 单回合机械核与草稿 finish 门两处同词）。
fn missing_but_pass_death(concept: &str, term: &str) -> String {
    format!("挂号表自认「{concept}/{term}」无出处，结论却放行（缺口未打回）")
}

fn row_key_of(raw: &Value) -> ((String, String), String) {
    let field = |name: &str| {
        raw.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
    };
    let concept_key = field("concept");
    let key = (concept_key.clone(), field("term"));
    (key, concept_key)
}

fn fragment_key_of(raw: &Value) -> String {
    raw.get("term")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

impl ReviewDraft {
    /// 起草：提名全裸、无行（la1 R-a）。
    pub fn new(_batch: &ProposedBatch) -> Self {
        Self::default()
    }

    /// 内核版本（读数面）。
    pub fn version(&self) -> u64 {
        self.version
    }

    /// 已落结论的 verdict 词（读数面：LoopReplayReadout.final_verdict 的源）；
    /// 未落 = 空串。
    pub fn verdict_word(&self) -> &str {
        self.verdict
            .as_ref()
            .and_then(|verdict| verdict.value.get("verdict"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    }

    /// 守恒账读数（rs10 R-d 平移）：(已接受过的行键数, 被成功 patch 改写的
    /// 次数)。期望改写 = 0——已核行不回模型手里。
    pub fn conservation(&self) -> (usize, usize) {
        (self.first_accepted.len(), self.rewrites)
    }

    /// 落一条 draft 指令（la1 R-a）：每 op 过机械核（违规只记账不炸轮——
    /// 违规行留草稿标 violated，finish 门才拦截），版本 +1。
    pub fn apply(&mut self, op: DraftOp, kernel: &DraftKernel) -> DraftOpResult {
        self.version += 1;
        match op {
            DraftOp::PatchProvenance { rows } => self.apply_patch_provenance(rows, kernel),
            DraftOp::PatchFragments { fragments, problems } => {
                self.patch_ops += 1;
                self.apply_patch_fragments(fragments, problems, kernel)
            }
            DraftOp::SetVerdict { verdict } => {
                self.verdict = Some(DraftVerdict { value: verdict });
                DraftOpResult { op: DRAFT_OP_SET_VERDICT, accepted: 0, violations: Vec::new() }
            }
        }
    }

    fn apply_patch_provenance(&mut self, rows: Vec<Value>, kernel: &DraftKernel) -> DraftOpResult {
        self.patch_ops += 1;
        // 逐块（提名）分组核对：每块把「草稿既有的本块行 + 本 op 的本块行」
        // 按 term 键合并后过 `provenance_table_check`（rs10 薄封装，块作用域
        // 批）——死因块，本 op 行记 violated；干净块，行按键落位 accepted。
        let mut grouped: BTreeMap<String, Vec<((String, String), Value)>> = BTreeMap::new();
        for raw in rows {
            let (key, concept_key) = row_key_of(&raw);
            grouped.entry(concept_key).or_default().push((key, raw));
        }
        let mut accepted_total = 0usize;
        let mut violations: Vec<String> = Vec::new();
        for (concept_key, block_rows) in grouped {
            // 合并本块既有行（保留原状态原文）与本 op 行（按 term 键覆盖）。
            let mut merged: Vec<((String, String), Value)> = self
                .provenance
                .get(&concept_key)
                .map(|existing| {
                    existing.iter().map(|row| (row.key.clone(), row.raw.clone())).collect()
                })
                .unwrap_or_default();
            for (key, raw) in &block_rows {
                merged.retain(|(existing, _)| existing != key);
                merged.push((key.clone(), raw.clone()));
            }
            let rows_json =
                serde_json::to_string(&merged.iter().map(|(_, raw)| raw).collect::<Vec<_>>())
                    .unwrap_or_default();
            let scoped = kernel.scoped_batch_json(&concept_key);
            let check = super::provenance_table_check(&scoped, &kernel.domain_known, &rows_json);
            if check.violations.is_empty() {
                for (key, raw) in block_rows {
                    self.record_accepted_provenance_row(&concept_key, key, raw);
                    accepted_total += 1;
                }
            } else {
                let death = check.violations.join("；");
                for (key, raw) in block_rows {
                    self.record_violated_provenance_row(&concept_key, key, raw, &death);
                }
                violations.push(death);
            }
        }
        DraftOpResult { op: DRAFT_OP_PATCH_PROVENANCE, accepted: accepted_total, violations }
    }

    fn apply_patch_fragments(
        &mut self,
        fragments: Vec<Value>,
        problems: Vec<Value>,
        kernel: &DraftKernel,
    ) -> DraftOpResult {
        // problems 整体替换（系统提示词同款纪律）。
        self.fragment_problems = problems;
        // 合并本 op 行（按 term 键覆盖）后整清单过 `fragments_check`。
        let mut merged: Vec<(String, Value)> = self
            .fragments
            .iter()
            .map(|row| (row.term_key.clone(), row.raw.clone()))
            .collect();
        for raw in &fragments {
            let term_key = fragment_key_of(raw);
            merged.retain(|(existing, _)| *existing != term_key);
            merged.push((term_key, raw.clone()));
        }
        let payload = json!({
            "fragments": merged.iter().map(|(_, raw)| raw).collect::<Vec<_>>(),
            "problems": self.fragment_problems.clone(),
        });
        let check = super::fragments_check(
            &kernel.naming_json,
            &payload.to_string(),
            &kernel.batch_json,
        );
        let mut accepted_total = 0usize;
        let mut violations: Vec<String> = Vec::new();
        if check.violations.is_empty() {
            for raw in fragments {
                let term_key = fragment_key_of(&raw);
                self.record_accepted_fragment_row(term_key, raw);
                accepted_total += 1;
            }
            // 未处置片段如实记账（不炸轮；finish 门拦截）。
            for term in check.unhandled {
                violations.push(format!("点名片段「{term}」未处置（无裁决行）"));
            }
        } else {
            let death = check.violations.join("；");
            for raw in fragments {
                let term_key = fragment_key_of(&raw);
                self.record_violated_fragment_row(term_key, raw, &death);
            }
            violations.push(death);
        }
        DraftOpResult { op: DRAFT_OP_PATCH_FRAGMENTS, accepted: accepted_total, violations }
    }

    fn record_accepted_provenance_row(
        &mut self,
        concept_key: &str,
        key: (String, String),
        raw: Value,
    ) {
        // 守恒账：成功 patch 改写已接受键的四元组 = 一次改写（违规重发与
        // 同值重发不计——读数面）。
        let was_accepted =
            self.provenance.get(concept_key).is_some_and(|rows| {
                rows.iter().any(|row| row.key == key && row.status == DraftRowStatus::Accepted)
            });
        let new_tuple = tuple_of(&raw);
        if was_accepted {
            if let (Some(old), Some(new)) = (self.first_accepted.get(&key), new_tuple) {
                if *old != new {
                    self.rewrites += 1;
                }
            }
        } else if let Some(tuple) = new_tuple {
            self.first_accepted.entry(key.clone()).or_insert(tuple);
        }
        let rows = self.provenance.entry(concept_key.to_owned()).or_default();
        if let Some(existing) = rows.iter_mut().find(|row| row.key == key) {
            existing.raw = raw;
            existing.status = DraftRowStatus::Accepted;
            existing.death = None;
        } else {
            rows.push(DraftRow {
                key,
                concept_key: concept_key.to_owned(),
                raw,
                status: DraftRowStatus::Accepted,
                death: None,
            });
        }
    }

    fn record_violated_provenance_row(
        &mut self,
        concept_key: &str,
        key: (String, String),
        raw: Value,
        death: &str,
    ) {
        let rows = self.provenance.entry(concept_key.to_owned()).or_default();
        if let Some(existing) = rows.iter_mut().find(|row| row.key == key) {
            existing.raw = raw;
            existing.status = DraftRowStatus::Violated;
            existing.death = Some(death.to_owned());
        } else {
            rows.push(DraftRow {
                key,
                concept_key: concept_key.to_owned(),
                raw,
                status: DraftRowStatus::Violated,
                death: Some(death.to_owned()),
            });
        }
    }

    fn record_accepted_fragment_row(&mut self, term_key: String, raw: Value) {
        if let Some(existing) = self.fragments.iter_mut().find(|row| row.term_key == term_key) {
            existing.raw = raw;
            existing.status = DraftRowStatus::Accepted;
            existing.death = None;
        } else {
            self.fragments.push(DraftFragmentRow {
                term_key,
                raw,
                status: DraftRowStatus::Accepted,
                death: None,
            });
        }
    }

    fn record_violated_fragment_row(&mut self, term_key: String, raw: Value, death: &str) {
        if let Some(existing) = self.fragments.iter_mut().find(|row| row.term_key == term_key) {
            existing.raw = raw;
            existing.status = DraftRowStatus::Violated;
            existing.death = Some(death.to_owned());
        } else {
            self.fragments.push(DraftFragmentRow {
                term_key,
                raw,
                status: DraftRowStatus::Violated,
                death: Some(death.to_owned()),
            });
        }
    }

    /// finish 门（la1 R-a，泄漏闸挂点）：整份审计——禁止空手结束 → 缺
    /// verdict → 违规未清 → 挂号表整表核对（rs2 归一 / sf13 作废 / 提名全
    /// 覆盖语义由机械核薄封装原样执法）→ 缺失×pass 整份不变量（措辞逐字
    /// 对齐 provenance.rs:793）→ 碎片裁决全覆盖 → `validate_review` 形状核
    /// → [`DraftFinal`]。Err = 死因原文（循环缝原样回灌，预算内继续轮）。
    pub fn finish_audit(&self, kernel: &DraftKernel) -> Result<DraftFinal, String> {
        // 禁止空手结束：finish 前无任何 patch op → 门直接 Err。
        if self.patch_ops == 0 {
            return Err(
                "禁止空手结束：draft_finish 前没有任何草稿操作——先经 \
                 draft_patch_provenance / draft_patch_fragments 起草，再 draft_finish"
                    .into(),
            );
        }
        // 缺 verdict：无结论不可过门。
        let Some(verdict) = &self.verdict else {
            return Err("缺整份结论：draft_finish 前必须先 draft_set_verdict".into());
        };
        // 违规未清：违规行留在草稿，逐条点名。
        let uncleared: Vec<String> = self
            .provenance
            .values()
            .flatten()
            .filter(|row| row.status == DraftRowStatus::Violated)
            .filter_map(|row| {
                row.death
                    .as_ref()
                    .map(|death| format!("{}|{}：{death}", row.key.0, row.key.1))
            })
            .chain(
                self.fragments
                    .iter()
                    .filter(|row| row.status == DraftRowStatus::Violated)
                    .filter_map(|row| {
                        row.death.as_ref().map(|death| format!("{}：{death}", row.term_key))
                    }),
            )
            .collect();
        if !uncleared.is_empty() {
            return Err(format!("草稿存在违规行未修复（{} 条）：{}", uncleared.len(), uncleared.join("；")));
        }
        // 挂号表整表核对（全草稿行，含 violated 行——它们仍是草稿的事实面）。
        let all_rows: Vec<&Value> = self
            .provenance
            .values()
            .flatten()
            .map(|row| &row.raw)
            .collect();
        let rows_json = serde_json::to_string(&all_rows).unwrap_or_default();
        let table = super::provenance_table_check(&kernel.batch_json, &kernel.domain_known, &rows_json);
        if !table.violations.is_empty() {
            return Err(table.violations.join("；"));
        }
        // 缺失×pass 整份不变量（薄封装固定 pass=false 集料脚位，本门在此补
        // 执法——表与 verdict 同产物，检查点天然存在）。
        if let Some((concept, term)) = self.first_missing_row() {
            let pass = verdict
                .value
                .get("verdict")
                .and_then(Value::as_str)
                .map(str::trim)
                .eq(&Some("pass"));
            if pass {
                return Err(missing_but_pass_death(&concept, &term));
            }
        }
        // 碎片裁决全覆盖（未处置 = 评审不完整，不得过门——生产 enforce 语义）。
        let fragment_payload = json!({
            "fragments": self.fragments.iter().map(|row| &row.raw).collect::<Vec<_>>(),
            "problems": self.fragment_problems.clone(),
        });
        let fragments = super::fragments_check(
            &kernel.naming_json,
            &fragment_payload.to_string(),
            &kernel.batch_json,
        );
        let fragments_readout = if !fragments.violations.is_empty() {
            return Err(fragments.violations.join("；"));
        } else if !fragments.unhandled.is_empty() {
            let shown: Vec<String> = fragments.unhandled.iter().take(8).cloned().collect();
            return Err(format!(
                "点名片段未处置完（{} 条）：{}",
                fragments.unhandled.len(),
                shown.join("、")
            ));
        } else {
            self.fragments_readout_accepted(kernel)
        };
        // 契约形状核（与生产评审主路同款 validate_review）。
        let mut final_value = verdict.value.clone();
        if let Some(map) = final_value.as_object_mut() {
            map.insert("term_provenance".into(), Value::Array(all_rows.into_iter().cloned().collect()));
            map.insert("fragments".into(), Value::Array(self.fragments.iter().map(|row| row.raw.clone()).collect()));
        }
        let shape = super::growth_contract::validate_review(&final_value);
        let shape_deaths: Vec<String> = shape
            .iter()
            .filter(|violation| !violation.warning)
            .map(|violation| format!("[{}] {}", violation.code, violation.message))
            .collect();
        if !shape_deaths.is_empty() {
            return Err(format!("评审契约形状缺陷：{}", shape_deaths.join("；")));
        }
        // 过门：DraftFinal（形状对齐 ReviewOutcome 六字段）。
        Ok(DraftFinal {
            problems: parse_problems(&verdict.value),
            reuse: parse_reuse(&verdict.value),
            findings: parse_findings(&verdict.value),
            degraded: false,
            provenance_readout: self.provenance_readout_accepted(),
            fragments_readout,
        })
    }

    /// 首条缺失行（concept 原文, term 原文 trim）——缺失×pass 门的措辞面。
    fn first_missing_row(&self) -> Option<(String, String)> {
        for rows in self.provenance.values() {
            for row in rows {
                let Ok(parsed) =
                    serde_json::from_value::<provenance::TermProvenance>(row.raw.clone())
                else {
                    continue;
                };
                if parsed.source == provenance::TermSource::Missing {
                    return Some((parsed.concept, parsed.term.trim().to_owned()));
                }
            }
        }
        None
    }

    fn provenance_readout_accepted(&self) -> super::ReplayProvenanceReadout {
        super::ReplayProvenanceReadout {
            rows: self
                .provenance
                .values()
                .flatten()
                .filter(|row| row.status == DraftRowStatus::Accepted)
                .count(),
            ..super::ReplayProvenanceReadout::default()
        }
    }

    fn fragments_readout_accepted(
        &self,
        kernel: &DraftKernel,
    ) -> super::ReplayFragmentReadout {
        let mut readout = super::ReplayFragmentReadout {
            fragments: kernel.naming.len(),
            rows: self.fragments.len(),
            ..super::ReplayFragmentReadout::default()
        };
        for row in &self.fragments {
            let Ok(parsed) = serde_json::from_value::<super::fragment_verdict::FragmentVerdict>(
                row.raw.clone(),
            ) else {
                continue;
            };
            match parsed.verdict {
                super::fragment_verdict::FragmentRuling::Noise => readout.noise += 1,
                super::fragment_verdict::FragmentRuling::Noun => readout.noun += 1,
                super::fragment_verdict::FragmentRuling::OutOfScope => readout.out_of_scope += 1,
            }
        }
        for frag in &kernel.naming {
            match frag.source {
                super::fragment_verdict::FragmentSource::Definition => readout.by_definition += 1,
                super::fragment_verdict::FragmentSource::NodeTitle => readout.by_node_title += 1,
                super::fragment_verdict::FragmentSource::Intent => readout.by_intent += 1,
                super::fragment_verdict::FragmentSource::Scope => readout.by_scope += 1,
            }
        }
        readout
    }
}

/// 行原文 → 四元组（concept|term|source|ref；rs10 探针同键口径）。
fn tuple_of(raw: &Value) -> Option<(String, String, String, String)> {
    let map = raw.as_object()?;
    let field = |name: &str| {
        map.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    Some((field("concept"), field("term"), field("source"), field("ref")))
}

/// verdict 对象的 problems 面（宽容解析：形状缺陷已由 validate_review 在门
/// 上拦截，此处读不出形状的行跳过——读数面不造数）。
fn parse_problems(verdict: &Value) -> Vec<super::ReviewProblem> {
    verdict
        .get("problems")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| serde_json::from_value::<super::ReviewProblem>(row.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_reuse(verdict: &Value) -> Vec<DraftReuse> {
    verdict
        .get("reuse")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| serde_json::from_value::<DraftReuse>(row.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_findings(verdict: &Value) -> Vec<DraftFinding> {
    verdict
        .get("findings")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| serde_json::from_value::<DraftFinding>(row.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learning_graph::{ConceptMint, ConceptRefInput, ConceptTier, ProposedNode};

    /// la1 探针夹具批（rs10 同款）：一节点（teaches 水温）+ 一铸名「滤杯」
    /// （定义含「器具」）；known 面 = 手冲入门 ∪ 滤杯 ∪ 水温。
    fn probe_batch() -> ProposedBatch {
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

    fn probe_known() -> Vec<String> {
        vec!["手冲入门".into(), "滤杯".into(), "水温".into()]
    }

    fn probe_context() -> CoachContext {
        CoachContext { goal: "系统学习「手冲咖啡」".into(), ..CoachContext::default() }
    }

    fn probe_kernel() -> DraftKernel {
        DraftKernel::assemble(&probe_batch(), &probe_context(), &probe_known()).unwrap()
    }

    fn reference(name: &str, tier: ConceptTier) -> ConceptRefInput {
        // 与 learning_graph 测试模块同款装配（name@tier）。
        ConceptRefInput { name: name.to_owned(), tier }
    }

    fn clean_rows() -> Vec<Value> {
        serde_json::from_value(json!([
            {"concept": "滤杯", "term": "器具", "source": "常识"},
            {"concept": "滤杯", "term": "水温", "source": "已教", "ref": "水温"},
        ]))
        .unwrap()
    }

    fn noise_fragments(kernel: &DraftKernel) -> Vec<Value> {
        kernel
            .naming_terms()
            .iter()
            .map(|term| {
                json!({"term": term, "verdict": "噪声", "source": "definition", "note": "铸名核心词"})
            })
            .collect()
    }

    /// la1 R-a：起草态全裸——无行、无裁决、无结论、版本 0；kernel 装配面
    /// 与回放缝同源（known ⊇ 调用面、点名清单派生同源、开场 user 生产形状）。
    /// env 全局态：ac6-2 起 kernel 的 derive_naming_list 读
    /// NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT——与设 env 的 serial 测试互斥。
    #[test]
    #[serial_test::serial]
    fn draft_starts_bare_and_kernel_assembles_the_replay_seam_inputs() {
        let kernel = probe_kernel();
        let draft = ReviewDraft::new(&probe_batch());
        assert_eq!(draft.version(), 0);
        assert_eq!(draft.conservation(), (0, 0));
        assert!(draft.provenance.is_empty() && draft.fragments.is_empty());
        assert!(draft.verdict.is_none());

        for name in ["手冲入门", "滤杯", "水温"] {
            assert!(
                kernel.domain_known.iter().any(|known| known == name),
                "已知域含调用面名字 {name}：{:?}",
                kernel.domain_known
            );
        }
        // 点名清单派生与生产同源（derive_naming_list 同缝装配逐字段相等）。
        let expected = crate::learning_graph::fragment_verdict::merged_unique_terms(
            &crate::learning_graph::fragment_verdict::derive_naming_list(
                &probe_batch(),
                &kernel.domain_known,
                &crate::learning_graph::lexicon::course_lexicon_from_snapshot(None).unwrap(),
            ),
        )
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        assert_eq!(kernel.naming_terms(), expected.as_slice());

        // 开场 user：生产评审 user 形状（render_for_review + 待审批次 + JSON
        // + 点名清单块），提名与定义逐字在内。
        let user = kernel.opening_user();
        assert!(user.contains("【学习目标】") && user.contains("系统学习「手冲咖啡」"), "{user}");
        assert!(user.contains("【待审批次】"), "{user}");
        assert!(user.contains("\"canonical\":\"滤杯\""), "{user}");
        assert!(user.contains("【机械点名清单"), "{user}");
        assert!(!user.contains("【地形清单"), "评审面不渲染地形清单（ADR-0018）：{user}");
    }

    /// la1 R-a：干净 patch 全部接受进草稿，版本 +1，行状态 accepted；工具
    /// 结果读数 accepted=2 violations 空。
    #[test]
    fn patch_provenance_accepts_clean_rows_into_the_draft() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        let result = draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        assert_eq!(result.op, "draft_patch_provenance");
        assert_eq!(result.accepted, 2, "干净行全部接受：{result:?}");
        assert!(result.violations.is_empty(), "无死因：{result:?}");
        assert_eq!(draft.version(), 1, "每 op +1");
        let rows = &draft.provenance["滤杯"];
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.status == DraftRowStatus::Accepted));
        // wire 指令解析面：合法指令 → 同款 op。
        let instruction = serde_json::from_value::<Value>(json!({
            "op": "draft_patch_provenance",
            "term_provenance": clean_rows(),
        }))
        .unwrap();
        assert_eq!(DraftOp::from_instruction(&instruction).unwrap(), DraftOp::PatchProvenance { rows: clean_rows() });
    }

    /// la1 R-a：违规行记账不炸轮——坏出处行标 violated 带死因（机械核死因
    /// 原文），草稿留行，版本照 +1；重发同键改正翻回 accepted。
    #[test]
    fn patch_provenance_records_violations_without_breaking_the_round() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        let bad = vec![json!({"concept": "滤杯", "term": "水", "source": "已教", "ref": "不在册"})];
        let result = draft.apply(DraftOp::PatchProvenance { rows: bad.clone() }, &kernel);
        assert_eq!(result.accepted, 0, "违规行不接受");
        assert_eq!(result.violations.len(), 1, "逐条死因：{result:?}");
        assert!(result.violations[0].starts_with("挂号表不可用:"), "{result:?}");
        assert_eq!(draft.version(), 1, "违规轮版本照 +1（读数面）");
        let rows = &draft.provenance["滤杯"];
        assert_eq!(rows.len(), 1, "违规行留在草稿");
        assert_eq!(rows[0].status, DraftRowStatus::Violated);
        assert!(rows[0].death.as_deref().unwrap_or_default().contains("不在册"));

        // 死因修复：重发同键（合法出处）翻回 accepted。
        let fixed = vec![json!({"concept": "滤杯", "term": "水", "source": "常识"})];
        let repair = draft.apply(DraftOp::PatchProvenance { rows: fixed }, &kernel);
        assert_eq!(repair.accepted, 1, "改正行接受：{repair:?}");
        assert_eq!(draft.version(), 2);
        let rows = &draft.provenance["滤杯"];
        assert_eq!(rows.len(), 1, "同键覆盖不叠行");
        assert_eq!(rows[0].status, DraftRowStatus::Accepted);
    }

    /// la1 R-a：碎片 patch——部分覆盖时未处置词如实进违规清单（不炸轮）；
    /// 补齐后清账；裁名词未配 problems = 机械核死因、行标 violated。
    #[test]
    fn patch_fragments_records_unhandled_and_enforces_the_noun_problems_pairing() {
        let kernel = probe_kernel();
        assert!(kernel.naming_terms().len() >= 1, "夹具点名清单非空");
        let mut draft = ReviewDraft::new(&probe_batch());

        // 部分覆盖（只裁第一个词）→ 接受该词、未处置词逐词进死因清单。
        let first = kernel.naming_terms()[0].clone();
        let partial =
            vec![json!({"term": first, "verdict": "噪声", "source": "definition", "note": "铸名"})];
        let result =
            draft.apply(DraftOp::PatchFragments { fragments: partial, problems: vec![] }, &kernel);
        assert_eq!(result.accepted, 1, "{result:?}");
        let others: Vec<String> = kernel.naming_terms()[1..].to_vec();
        assert_eq!(result.violations.len(), others.len(), "未处置逐词记账：{result:?}");
        for term in &others {
            assert!(
                result.violations.iter().any(|death| death.contains(term)),
                "未处置词 {term} 在死因清单：{result:?}"
            );
        }

        // 补齐覆盖 → 未处置清账。
        let full = noise_fragments(&kernel);
        let result = draft.apply(DraftOp::PatchFragments { fragments: full, problems: vec![] }, &kernel);
        assert_eq!(result.accepted, kernel.naming_terms().len(), "{result:?}");
        assert!(result.violations.is_empty(), "全覆盖无未处置：{result:?}");

        // 裁名词未配 problems → 机械核死因、行标 violated（同键行翻 violated）。
        let noun = vec![json!({"term": first, "verdict": "名词", "source": "definition", "note": "像领域名词"})];
        let result = draft.apply(DraftOp::PatchFragments { fragments: noun, problems: vec![] }, &kernel);
        assert!(!result.violations.is_empty(), "判名词必配 problems：{result:?}");
        let row = draft.fragments.iter().find(|row| row.term_key == first).unwrap();
        assert_eq!(row.status, DraftRowStatus::Violated);
    }

    /// la1 R-a：finish 四类拒绝之一——禁止空手结束（无任何 patch op）。
    #[test]
    fn finish_rejects_an_empty_handed_draft() {
        let kernel = probe_kernel();
        let draft = ReviewDraft::new(&probe_batch());
        let death = draft.finish_audit(&kernel).unwrap_err();
        assert!(death.contains("禁止空手结束"), "{death}");
    }

    /// la1 R-a：finish 拒绝缺 verdict 的草稿（patch 过但没落结论）。
    #[test]
    fn finish_rejects_a_draft_without_a_verdict() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        let death = draft.finish_audit(&kernel).unwrap_err();
        assert!(death.contains("draft_set_verdict"), "{death}");
    }

    /// la1 R-a：finish 四类拒绝之二——违规行未清（即使 verdict 已落）。
    #[test]
    fn finish_rejects_uncleared_violated_rows() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        let bad = vec![json!({"concept": "滤杯", "term": "水", "source": "已教", "ref": "不在册"})];
        draft.apply(DraftOp::PatchProvenance { rows: bad }, &kernel);
        draft.apply(
            DraftOp::SetVerdict {
                verdict: json!({"verdict": "reject", "problems": [
                    {"node": "", "field": "mints", "issue": "水无出处", "advice": "改挂常识或缺失"}
                ]}),
            },
            &kernel,
        );
        let death = draft.finish_audit(&kernel).unwrap_err();
        assert!(death.contains("违规行未修复"), "{death}");
        assert!(death.contains("不在册"), "死因逐条点名：{death}");
    }

    /// la1 R-a：finish 四类拒绝之三——提名缺挂号表行（818 同款，双提名只
    /// 起草其一，整表核对拒绝并逐字点名缺行提名）。
    #[test]
    fn finish_rejects_a_nomination_without_provenance_rows() {
        let mut batch = probe_batch();
        batch.mints.push(ConceptMint {
            canonical: "滤纸".into(),
            aliases: Vec::new(),
            definition: "挡住咖啡粉、让水通过的纸。".into(),
            source: None,
        });
        let kernel = DraftKernel::assemble(&batch, &probe_context(), &probe_known()).unwrap();
        let mut draft = ReviewDraft::new(&batch);
        // 只给滤杯起草行（逐块核对各自过）；滤纸零行。
        draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        draft.apply(
            DraftOp::SetVerdict { verdict: json!({"verdict": "reject", "problems": [
                {"node": "", "field": "mints", "issue": "滤纸定义词无着落", "advice": "补挂号"}
            ]}) },
            &kernel,
        );
        let death = draft.finish_audit(&kernel).unwrap_err();
        assert!(death.contains("提名缺挂号表行"), "{death}");
        assert!(death.contains("滤纸"), "逐字点名缺行提名：{death}");
    }

    /// la1 R-a：finish 四类拒绝之四——缺失×pass 整份不变量（泄漏闸挂点；
    /// 死因措辞逐字对齐 provenance.rs:793）。同草稿 verdict=reject 时过门
    /// ——拒绝方向合法。
    #[test]
    fn finish_rejects_missing_rows_under_a_pass_verdict_with_the_verbatim_wording() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        let with_missing = vec![
            json!({"concept": "滤杯", "term": "器具", "source": "常识"}),
            // 缺失行 term 逐字取自定义原文（机械核执法面）——「萃取」在定义里。
            json!({"concept": "滤杯", "term": "萃取", "source": "缺失"}),
        ];
        draft.apply(DraftOp::PatchProvenance { rows: with_missing }, &kernel);
        draft.apply(DraftOp::PatchFragments {
            fragments: noise_fragments(&kernel),
            problems: vec![],
        }, &kernel);
        draft.apply(
            DraftOp::SetVerdict { verdict: json!({"verdict": "pass"}) },
            &kernel,
        );
        let death = draft.finish_audit(&kernel).unwrap_err();
        assert_eq!(
            death,
            "挂号表自认「滤杯/萃取」无出处，结论却放行（缺口未打回）",
            "措辞逐字对齐 provenance.rs:793"
        );

        // 同草稿、verdict=reject + problems 指名 → 缺失行合法，其余门照走。
        draft.apply(
            DraftOp::SetVerdict { verdict: json!({"verdict": "reject", "problems": [
                {"node": "", "field": "mints", "issue": "萃取无出处", "advice": "补挂 assumes 或改自教"}
            ]}) },
            &kernel,
        );
        let outcome = draft.finish_audit(&kernel).expect("reject 方向缺失行合法");
        assert_eq!(outcome.problems.len(), 1);
        assert!(!outcome.degraded);
        assert_eq!(draft.verdict_word(), "reject", "verdict 词读数面");
    }

    /// la1 R-a：碎片未处置完 / 碎片机械死因同样拦 finish 门（整份审计的
    /// 碎片面）。
    #[test]
    fn finish_rejects_unhandled_fragments() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        // 只裁第一个词。
        let first = kernel.naming_terms()[0].clone();
        draft.apply(
            DraftOp::PatchFragments {
                fragments: vec![json!({"term": first, "verdict": "噪声", "source": "definition", "note": "铸名"})],
                problems: vec![],
            },
            &kernel,
        );
        draft.apply(
            DraftOp::SetVerdict { verdict: json!({"verdict": "pass"}) },
            &kernel,
        );
        let death = draft.finish_audit(&kernel).unwrap_err();
        assert!(death.contains("未处置"), "{death}");
    }

    /// la1 R-a：过门形状——全绿草稿产出 DraftFinal，problems/reuse/findings
    /// 解析进位、两机械读数在列、degraded=false；形状对齐 ReviewOutcome 六
    /// 字段（同键段与生产评审读数可互换消费）。
    #[test]
    fn finish_passes_a_clean_draft_into_the_review_outcome_shape() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        draft.apply(DraftOp::PatchFragments {
            fragments: noise_fragments(&kernel),
            problems: vec![],
        }, &kernel);
        draft.apply(
            DraftOp::SetVerdict {
                verdict: json!({
                    "verdict": "reject",
                    "problems": [
                        {"node": "手冲入门", "field": "teaches", "issue": "水温档位过低", "advice": "升到 apply 档"}
                    ],
                    "reuse": [{"name": "滤杯", "concept_id": "concept-1"}],
                    "findings": [{"node": "", "field": "", "issue": "定义含泛用词", "advice": "可收敛"}],
                }),
            },
            &kernel,
        );
        assert_eq!(draft.version(), 3, "三次 op 三版本");
        let outcome = draft.finish_audit(&kernel).expect("全绿草稿过门");
        assert!(!outcome.degraded);
        assert_eq!(outcome.problems.len(), 1);
        assert_eq!(outcome.problems[0].field, "teaches");
        assert_eq!(outcome.reuse.len(), 1);
        assert_eq!(outcome.reuse[0].concept_id, "concept-1");
        assert_eq!(outcome.findings.len(), 1);
        assert_eq!(outcome.provenance_readout.rows, 2, "挂号表接受行数进读数");
        assert_eq!(
            outcome.fragments_readout.fragments,
            kernel.naming_terms().len(),
            "碎片读数 = 点名清单词数"
        );
        assert_eq!(outcome.fragments_readout.rows, kernel.naming_terms().len());
        // 过门等价于整份结论过生产形状核（同款 validate_review 零违约）。
        let mut whole = json!({
            "verdict": "reject",
            "problems": outcome.problems,
            "reuse": outcome.reuse,
            "findings": outcome.findings,
        });
        let rows: Vec<Value> = draft
            .provenance
            .values()
            .flatten()
            .map(|row| row.raw.clone())
            .collect();
        whole["term_provenance"] = Value::Array(rows);
        let violations = crate::learning_graph::growth_contract::validate_review(&whole);
        assert!(
            violations.iter().all(|violation| violation.warning),
            "过门草稿的整份结论过生产形状核：{violations:?}"
        );
    }

    /// la1 R-a：守恒账（rs10 R-d 平移）——成功 patch 改写已接受键的四元组
    /// 记一次改写；同键同值重发与违规重发都不计。
    #[test]
    fn conservation_counts_only_successful_rewrites_of_accepted_keys() {
        let kernel = probe_kernel();
        let mut draft = ReviewDraft::new(&probe_batch());
        draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        assert_eq!(draft.conservation(), (2, 0), "两键入账、零改写");

        // 同键同值重发：不改写。
        draft.apply(DraftOp::PatchProvenance { rows: clean_rows() }, &kernel);
        assert_eq!(draft.conservation(), (2, 0));

        // 同键改值（常识 → 缺失，机械核合法）：一次改写。
        let rewritten = vec![json!({"concept": "滤杯", "term": "器具", "source": "缺失"})];
        let result = draft.apply(DraftOp::PatchProvenance { rows: rewritten }, &kernel);
        assert_eq!(result.accepted, 1, "改写 patch 本身合法接受：{result:?}");
        assert_eq!(draft.conservation(), (2, 1), "成功改写记账");
    }

    /// la1 R-b 协议解析面：非法 op / 缺载荷 / 非对象如实死因（恰一次宽恕
    /// 的死因原文源）。
    #[test]
    fn from_instruction_reports_protocol_deaths_verbatim() {
        let deaths = [
            (json!("不是对象"), "指令必须是单个 JSON 对象"),
            (json!({"op": "draft_wave"}), "非法 op"),
            (json!({"op": "draft_patch_provenance"}), "缺 term_provenance 数组"),
            (json!({"op": "draft_patch_fragments"}), "缺 fragments 数组"),
            (json!({}), "缺 op 字段"),
        ];
        for (instruction, expected) in deaths {
            let death = DraftOp::from_instruction(&instruction).unwrap_err();
            assert!(death.contains(expected), "{instruction}: {death}");
        }
        // draft_set_verdict 的载荷 = 整个指令对象（缺 verdict 字段在解析面
        // 合法——形状缺陷由 finish 门的 validate_review 拦）。
        let bare = serde_json::from_value::<Value>(json!({"op": "draft_set_verdict"})).unwrap();
        assert!(
            matches!(DraftOp::from_instruction(&bare), Ok(DraftOp::SetVerdict { .. })),
            "缺 verdict 字段的 set_verdict 解析面放行（形状门在后）"
        );
        // 合法 finish 无载荷（draft_finish 不经 from_instruction——它是循环
        // 缝的控制流，不是内核 op）。
        let finish = serde_json::from_value::<Value>(json!({"op": "draft_finish"})).unwrap();
        let death = DraftOp::from_instruction(&finish).unwrap_err();
        assert!(death.contains("非法 op"), "draft_finish 不是内核 op：{death}");
    }

    /// la1 R-b：REVIEW_LOOP_SYSTEM 是新增常量——带四 op 词汇表 + 单 JSON 指
    /// 令对象纪律 + 违规不炸轮 + finish 门（含缺失×pass）+ 禁止空手结束；
    /// 与单回合正式提示词不同文（既有 9 份一字不动）。
    #[test]
    fn review_loop_system_declares_the_tool_protocol_and_is_a_new_text() {
        let system = REVIEW_LOOP_SYSTEM;
        for fragment in [
            "draft_patch_provenance",
            "draft_patch_fragments",
            "draft_set_verdict",
            "draft_finish",
            "单个 JSON 指令对象",
            "违规不炸轮",
            "缺失×pass",
            "缺口未打回",
            "禁止空手结束",
            "两次协议违规",
            "term_provenance",
            "常识",
            "缺失",
        ] {
            assert!(system.contains(fragment), "system 缺「{fragment}」段");
        }
        let single = crate::learning_graph::concept_review_system();
        assert_ne!(system, single, "循环 system 是新文本，不是单回合提示词");
    }

    /// la1 R-b：system 的 op 词汇表与解析面词表互钉——system 里出现的 op 名
    /// 必须恰为四个 wire 常量（脱钩即模型照提示词发的指令会被解析面打死）。
    #[test]
    fn review_loop_system_op_vocabulary_is_pinned_to_the_parser() {
        let system = REVIEW_LOOP_SYSTEM;
        for op in [
            DRAFT_OP_PATCH_PROVENANCE,
            DRAFT_OP_PATCH_FRAGMENTS,
            DRAFT_OP_SET_VERDICT,
            DRAFT_OP_FINISH,
        ] {
            assert!(system.contains(op), "system 缺 op 词汇 {op}");
        }
        for op in [
            DRAFT_OP_PATCH_PROVENANCE,
            DRAFT_OP_PATCH_FRAGMENTS,
            DRAFT_OP_SET_VERDICT,
            DRAFT_OP_FINISH,
        ] {
            let instruction = json!({"op": op, "term_provenance": []});
            match DraftOp::from_instruction(&instruction) {
                Err(death) => {
                    if op == DRAFT_OP_FINISH {
                        assert!(death.contains("非法 op"), "draft_finish 走循环缝控制流：{death}");
                    } else {
                        // 载荷缺失按死因拒——但 op 名本身必须被识别（死因不
                        // 是「非法 op」）。
                        assert!(!death.contains("非法 op"), "{op} 必须在解析词表内：{death}");
                    }
                }
                Ok(_) => assert_ne!(op, DRAFT_OP_FINISH, "draft_finish 不是内核 op"),
            }
        }
    }
}
