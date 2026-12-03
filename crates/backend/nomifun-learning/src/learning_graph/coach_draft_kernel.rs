//! 批草稿内核（la2 R-a）：教练面的草稿产物——模型经 draft 工具词汇逐节点
//! 起草（增/改/删节点与字段、铸名、别名提名、批注），每次操作过「投影式
//! 机械核」（现行 [`super::validate_batch`] + [`super::growth_contract::validate_proposal`]
//! 跑在当前草稿投影出的 [`ProposedBatch`] 上，只拆用不改本体），`draft_finish`
//! 门把草稿投影成完整批次过整批 `validate_batch` + [`GateOutcome`] 装配面。
//!
//! cg_* 形态纪律的教练面平移（map §一）：
//! - **违规记账不炸轮**：每 op 的红条留在草稿记账里、继续起草——批量/引用
//!   可解析这类条款在起草中途必然先红（节点先于铸名），整份结论级复核挂
//!   finish 门（rs 泄漏闸教训的镜像解）；
//! - **禁止空手结束**：finish 前没有任何 op = 门直接拒；
//! - **纯内存零 DB、零生产路径改动**：`coach_draft`/`coach_redraft`/
//!   `coach_system`/`validate_batch` 一字不动；本模块只做加法（含两处
//!   pub(crate) 可见性放宽：`service::learning_graph` 模块与
//!   `assemble_nominations`——finish 门的提名候选装配与生产同源，不另抄）。
//!
//! 探针消费面：`nomifun-ai-agent` 的 `replay_coach_loop`（R-b 循环缝）经
//! crate 根再导出使用；单发基线臂经 [`replay_coach_draft_one_shot`]（薄封装，
//! rs10 R-a 公开缝纪律）与 [`render_coach_context`]（教练面渲染公开缝）。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{
    defnear, format_gate_report, growth_contract, validate_batch, CoachContext, ConceptCoverage,
    ConceptMint, ConceptNewAlias, ConceptRefInput, GateOutcome, ProposedBatch, ProposedNode,
};
use super::growth_retry::mint_completion_feedback;
use crate::completer::LearningCompleter;

// ── 门事实（调用方装配；探针零 DB 缺省 = 空事实）─────────────────────────

/// 结构门所需的调用方事实（[`super::validate_batch`] 三参 + 提名装配的登记表
/// 条目）。生产里这些事实由 `gate_batch` 从 DB 装配；探针（零 DB 缺省 = 纯
/// 零基础首批场景）与单测手工装配。`coverage` 名键 = 登记表正名小写折叠
/// （生产口径：已教账按 canonical 折叠 + 已会声明满档）。
#[derive(Debug, Clone, Default)]
pub struct CoachGateFacts {
    /// 已教账：概念名（canonical 小写）→ 已教最高档位。
    pub coverage: ConceptCoverage,
    /// 课程已有节点标题（小写；批内标题与课程内唯一）。
    pub existing_titles: HashSet<String>,
    /// 登记表活跃条目（deprecated = 0； nominations 候选装配 + 名字宿主表
    /// 的单源事实）。
    pub registry_entries: Vec<defnear::RegistryEntry>,
}

impl CoachGateFacts {
    /// 登记表活跃名（小写）→ 正名宿主（gate_batch 同源投影）。
    fn registry_tables(&self) -> (HashSet<String>, HashMap<String, String>) {
        let mut registry_names = HashSet::new();
        let mut name_owner = HashMap::new();
        for entry in &self.registry_entries {
            registry_names.insert(entry.canonical.trim().to_lowercase());
            name_owner.insert(entry.canonical.trim().to_lowercase(), entry.canonical.trim().to_owned());
            for alias in &entry.active_aliases {
                registry_names.insert(alias.trim().to_lowercase());
                name_owner.insert(alias.trim().to_lowercase(), entry.canonical.trim().to_owned());
            }
        }
        (registry_names, name_owner)
    }

    /// 活跃名 → (concept_id, canonical)；歧义名（多名撞库）移除——gate_batch
    /// 同源投影。
    fn registry_name_hosts(&self) -> HashMap<String, (String, String)> {
        let mut ambiguous: HashSet<String> = HashSet::new();
        let mut hosts: HashMap<String, (String, String)> = HashMap::new();
        for entry in &self.registry_entries {
            let canonical = entry.canonical.trim().to_owned();
            let mut names: Vec<&str> = vec![entry.canonical.as_str()];
            names.extend(entry.active_aliases.iter().map(String::as_str));
            for name in names {
                let key = name.trim().to_lowercase();
                match hosts.get(&key) {
                    Some((existing_id, _)) if existing_id != &entry.concept_id => {
                        ambiguous.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        hosts.insert(key, (entry.concept_id.clone(), canonical.clone()));
                    }
                }
            }
        }
        for key in &ambiguous {
            hosts.remove(key);
        }
        hosts
    }
}

// ── 草稿操作面 ────────────────────────────────────────────────────────────

/// 点改一个节点的任意字段（wire 协议 `draft_patch_node` 的 patch 体；缺席键
/// = 不改）。`est`/`difficulty` 双层 Option：外层缺席 = 不改，内层 None =
/// 清空（null），Some = 设置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoachNodePatch {
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub intent: Option<String>,
    pub scope: Option<String>,
    pub est: Option<Option<u16>>,
    pub difficulty: Option<Option<u8>>,
    pub teaches: Option<Vec<ConceptRefInput>>,
    pub assumes: Option<Vec<ConceptRefInput>>,
}

/// 一次草稿操作（内核面；wire 协议在 R-b 循环缝按 `{"op": ...}` 标签反序列
/// 化后映射到这里的变体）。
#[derive(Debug, Clone)]
pub enum CoachDraftOp {
    /// 新增节点（追加到草稿末尾；标题即草稿内地址）。
    AddNode { node: ProposedNode },
    /// 点改节点字段（按标题寻址；点修不是重写）。
    PatchNode { title: String, patch: CoachNodePatch },
    /// 从草稿移除节点（按标题寻址）。
    RemoveNode { title: String },
    /// 随批铸名（铸名≠教）。
    AddMint { mint: ConceptMint },
    /// 给既有概念提名新名。
    AddAlias { alias: ConceptNewAlias },
    /// 批注本批为什么长这些节点。
    SetNote { note: String },
}

/// 一次操作的结果面：`accepted = false` = 无法应用（寻址失败等协议违约，
/// 版本不进）——违规记账（`violations` 非空）不回滚操作，finish 门整批复核。
#[derive(Debug, Clone)]
pub struct CoachDraftOpOutcome {
    pub accepted: bool,
    /// 拒绝时的死因（accepted = false 时非空）。
    pub reason: String,
    /// 操作后的草稿版本（每应用一个 op +1）。
    pub version: u64,
    /// 操作后投影的红条记账（"- [kind] message" 行，形状 + 语义两源合并）。
    pub violations: Vec<String>,
    /// 操作后投影的 warn 条数（名字提示等，非阻断）。
    pub warn_count: usize,
}

/// finish 门产出：门后批次（`validate_batch` 的摘重/近形归一已就地生效，与
/// 生产门后批次同形）+ 装配面。
#[derive(Debug)]
pub struct CoachDraftFinal {
    pub batch: ProposedBatch,
    pub gate: GateOutcome,
    /// L1 名字形态提示数（y01 读数面）。
    pub name_hints: usize,
}

/// 批草稿内核（纯内存；每 run 一份）。
#[derive(Debug, Clone, Default)]
pub struct CoachBatchDraft {
    nodes: Vec<ProposedNode>,
    mints: Vec<ConceptMint>,
    new_aliases: Vec<ConceptNewAlias>,
    note: String,
    version: u64,
    ops_applied: usize,
    /// 全程红条记账（追加式；读数面）。
    violation_log: Vec<String>,
}

impl CoachBatchDraft {
    pub fn new() -> Self {
        Self::default()
    }

    /// 单发基线臂的种子面：整批一次性入稿（`ops_applied = 1` 过空手守卫——
    /// 语义 =「单发回包本身就是一份草稿」），finish 门与循环臂同缝复核。
    pub fn from_batch(batch: &ProposedBatch) -> Self {
        Self {
            nodes: batch.nodes.clone(),
            mints: batch.mints.clone(),
            new_aliases: batch.new_aliases.clone(),
            note: batch.note.clone(),
            version: 1,
            ops_applied: 1,
            violation_log: Vec::new(),
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// 已应用的 op 数（禁止空手守卫的判据）。
    pub fn ops_applied(&self) -> usize {
        self.ops_applied
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// 全程红条记账快照（读数面）。
    pub fn violations(&self) -> &[String] {
        &self.violation_log
    }

    /// 当前草稿投影成完整批次（finish 门与读数共用）。
    pub fn project(&self) -> ProposedBatch {
        ProposedBatch {
            nodes: self.nodes.clone(),
            mints: self.mints.clone(),
            new_aliases: self.new_aliases.clone(),
            note: self.note.clone(),
        }
    }

    /// 应用一次操作：先改内存草稿，再跑投影式机械核（形状契约 + 语义门的
    /// 现行函数跑在投影批上），红条记账不回滚。寻址失败（patch/remove 点名
    /// 不存在的标题）= 拒绝，版本不进。
    pub fn apply(&mut self, op: CoachDraftOp, facts: &CoachGateFacts) -> CoachDraftOpOutcome {
        let reject = |draft: &Self, reason: String| CoachDraftOpOutcome {
            accepted: false,
            reason,
            version: draft.version,
            violations: Vec::new(),
            warn_count: 0,
        };
        match op {
            CoachDraftOp::AddNode { node } => {
                self.nodes.push(node);
            }
            CoachDraftOp::PatchNode { title, patch } => {
                let Some(node) = self.nodes.iter_mut().find(|node| node.title == title) else {
                    return reject(
                        self,
                        format!(
                            "draft_patch_node 点名的节点「{title}」不在草稿——先 draft_add_node，或照抄草稿里已有的标题"
                        ),
                    );
                };
                apply_node_patch(node, patch);
            }
            CoachDraftOp::RemoveNode { title } => {
                let Some(index) = self.nodes.iter().position(|node| node.title == title) else {
                    return reject(
                        self,
                        format!(
                            "draft_remove_node 点名的节点「{title}」不在草稿——照抄草稿里已有的标题"
                        ),
                    );
                };
                self.nodes.remove(index);
            }
            CoachDraftOp::AddMint { mint } => {
                self.mints.push(mint);
            }
            CoachDraftOp::AddAlias { alias } => {
                self.new_aliases.push(alias);
            }
            CoachDraftOp::SetNote { note } => {
                self.note = note;
            }
        }
        self.version += 1;
        self.ops_applied += 1;
        let (violations, warn_count) = self.project_check(facts);
        self.violation_log.extend(violations.iter().cloned());
        CoachDraftOpOutcome {
            accepted: true,
            reason: String::new(),
            version: self.version,
            violations,
            warn_count,
        }
    }

    /// 投影式机械核：现行 [`growth_contract::validate_proposal`]（形状）与
    /// [`validate_batch`]（语义）跑在当前草稿投影上，红条合并返回。只拆用
    /// 既有函数，不改本体；投影批是抛弃式克隆（摘重/近形归一不回写草稿）。
    fn project_check(&self, facts: &CoachGateFacts) -> (Vec<String>, usize) {
        let mut batch = self.project();
        let mut value = serde_json::to_value(&batch).unwrap_or(serde_json::Value::Null);
        strip_null_optionals(&mut value);
        let mut violations: Vec<String> = growth_contract::validate_proposal(&value)
            .into_iter()
            .filter(|violation| !violation.warning)
            .map(|violation| format!("- [{}] {}", violation.code, violation.message))
            .collect();
        let (registry_names, name_owner) = facts.registry_tables();
        let (errors, warns) = validate_batch(
            &mut batch,
            &facts.coverage,
            &registry_names,
            &name_owner,
            &facts.existing_titles,
        );
        for error in &errors {
            violations.push(format!("- [{}] {}", error.kind, error.message));
        }
        (violations, warns.len())
    }

    /// finish 门：禁止空手守卫 → 草稿投影完整批次 → 现行 [`validate_batch`]
    /// 整批 + 提名候选装配（gate_batch 同源）→ 红条非空 = 拒门（死因全文
    /// 回灌，附铸名缺漏机械补全指引）；过门 = [`GateOutcome`] 装配面产出。
    pub fn finish_audit(&self, facts: &CoachGateFacts) -> Result<CoachDraftFinal, String> {
        if self.ops_applied == 0 {
            return Err(
                "禁止空手结束：finish 前没有任何 draft 操作——逐节点起草（draft_add_node / \
                 draft_add_mint…）后再 draft_finish。"
                    .to_owned(),
            );
        }
        let (registry_names, name_owner) = facts.registry_tables();
        let mut batch = self.project();
        let (mut errors, warns) = validate_batch(
            &mut batch,
            &facts.coverage,
            &registry_names,
            &name_owner,
            &facts.existing_titles,
        );
        // 铸名撞登记表现有名处理（t4 + ac2 Q6，与 gate_batch 同一单源）：
        // 在整批红条拦断前先跑：定义兼容则机械复用并吸收 ng.mints.collision；
        // 跨学科低相似定义则拒绝静默复用并在红条里附既有原定义指引改名。
        let registry_name_hosts = facts.registry_name_hosts();
        let auto_reusals = super::resolve_exact_name_collisions(
            "coach_draft_kernel",
            &batch.mints,
            &facts.registry_entries,
            &registry_name_hosts,
            &mut errors,
        );
        // 提名候选装配（j04 复用通道；与生产 gate_batch 同一单源——本模块只
        // 放宽可见性，不另抄装配体）。
        let (nominations, nomination_errors) =
            crate::service::learning_graph::assemble_nominations(&batch, &facts.registry_entries);
        errors.extend(nomination_errors);
        let name_hints = warns
            .iter()
            .filter(|warn| warn.kind == "ng.mints.name_hint")
            .count();
        if !errors.is_empty() {
            let mut death = format!(
                "结构门整批复核未过（{} 条红条），修复后重新 draft_finish：\n{}",
                errors.len(),
                format_gate_report(&errors)
            );
            death.push_str(&mint_completion_feedback(&errors));
            return Err(death);
        }
        // GateOutcome 装配（gate_batch 顺序镜像；DB 三面 declared/course_taught
        // 探针缺省 = 空——纯零基础首批场景不依赖它们）。
        let registry_concept_ids: HashSet<String> = facts
            .registry_entries
            .iter()
            .map(|entry| entry.concept_id.clone())
            .collect();
        let mut provenance_pool: HashSet<String> = facts.coverage.keys().cloned().collect();
        provenance_pool.extend(registry_names.iter().cloned());
        for mint in &batch.mints {
            provenance_pool.insert(mint.canonical.trim().to_lowercase());
            for alias in &mint.aliases {
                let alias = alias.trim();
                if !alias.is_empty() {
                    provenance_pool.insert(alias.to_lowercase());
                }
            }
        }
        for nomination in &batch.new_aliases {
            let name = nomination.name.trim();
            if !name.is_empty() {
                provenance_pool.insert(name.to_lowercase());
            }
        }
        let domain_pool: HashSet<String> = provenance_pool
            .iter()
            .filter(|name| !facts.coverage.contains_key(*name) || registry_names.contains(*name))
            .cloned()
            .collect();
        let mut provenance_domain = super::provenance::ProvenanceDomain {
            covered: facts.coverage.keys().cloned().collect(),
            declared: HashSet::new(),
            pool: domain_pool,
            ..Default::default()
        };
        for entry in &facts.registry_entries {
            provenance_domain.ensure_name(&entry.canonical);
            for alias in &entry.active_aliases {
                provenance_domain.register_name(alias, &entry.canonical);
            }
        }
        for mint in &batch.mints {
            provenance_domain.ensure_name(&mint.canonical);
            for alias in &mint.aliases {
                provenance_domain.register_name(alias, &mint.canonical);
            }
        }
        for nomination in &batch.new_aliases {
            provenance_domain.ensure_name(&nomination.name);
        }
        for node in &batch.nodes {
            for teaches in &node.teaches {
                provenance_domain.ensure_name(&teaches.name);
            }
        }
        for name in facts.coverage.keys() {
            provenance_domain.ensure_name(name);
        }
        let external_anchors_mech = super::assemble_external_anchors(
            &batch,
            &auto_reusals,
            &nominations,
            &facts.registry_entries,
        );
        Ok(CoachDraftFinal {
            batch,
            gate: GateOutcome {
                errors: Vec::new(),
                nominations,
                mint_registry: facts.registry_entries.clone(),
                registry_concept_ids,
                registry_name_hosts,
                auto_reusals,
                provenance_pool,
                provenance_domain,
                external_anchors_mech,
                name_hints,
            },
            name_hints,
        })
    }
}

/// 点改落位（CoachNodePatch → 节点字段；只写要改的键）。
fn apply_node_patch(node: &mut ProposedNode, patch: CoachNodePatch) {
    if let Some(title) = patch.title {
        node.title = title;
    }
    if let Some(purpose) = patch.purpose {
        node.purpose = purpose;
    }
    if let Some(intent) = patch.intent {
        node.intent = intent;
    }
    if let Some(scope) = patch.scope {
        node.scope = scope;
    }
    if let Some(est) = patch.est {
        node.est = est;
    }
    if let Some(difficulty) = patch.difficulty {
        node.difficulty = difficulty;
    }
    if let Some(teaches) = patch.teaches {
        node.teaches = teaches;
    }
    if let Some(assumes) = patch.assumes {
        node.assumes = assumes;
    }
}

/// 投影 Value 的可选键归一（投影式核的保真面）：`ProposedNode` 的
/// `est`/`difficulty` 是 `Option`，serde 序列化 `None` 落 `"key": null`——
/// 生产单发路径里模型缺席该键 = 无键（`validate_proposal` 不查）；投影侧
/// 把 null 键摘除，缺席语义与生产一致（范围违规照旧核）。
fn strip_null_optionals(value: &mut serde_json::Value) {
    let Some(nodes) = value.get_mut("nodes").and_then(serde_json::Value::as_array_mut) else {
        return;
    };
    for node in nodes {
        if let Some(map) = node.as_object_mut() {
            for key in ["est", "difficulty"] {
                if map.get(key).is_some_and(serde_json::Value::is_null) {
                    map.remove(key);
                }
            }
        }
    }
}

// ── 公开缝（rs10 R-a 纪律：薄封装，零行为变化）───────────────────────────

/// 单发基线臂的公开缝：现行 [`super::coach_draft`]（pub(crate)）的逐参数薄
/// 封装——同函数/同开关/同超时/同解析，零语义分叉（replay_concept_review
/// 同款纪律）。循环臂的对照基线 = 本缝一次调用 + [`CoachBatchDraft::from_batch`]
/// 过同一 finish 门。
pub async fn replay_coach_draft_one_shot(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    context: &CoachContext,
    feedback: &str,
) -> Result<ProposedBatch, nomifun_common::AppError> {
    super::coach_draft(completer, model_override, context, feedback).await
}

/// 教练面渲染的公开缝（R-b 循环缝的开场 user 用）：[`CoachContext::render`]
/// （pub(crate)）的薄封装——九块全渲染 + 概念缺口附注，与生产起草 user 同源
/// 逐字节，不另抄一份。
pub fn render_coach_context(context: &CoachContext) -> String {
    context.render()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(title: &str, teaches: &[(&str, super::super::ConceptTier)]) -> ProposedNode {
        node_with(title, teaches, &[])
    }

    fn node_with(
        title: &str,
        teaches: &[(&str, super::super::ConceptTier)],
        assumes: &[(&str, super::super::ConceptTier)],
    ) -> ProposedNode {
        let reference = |(name, tier): &(&str, super::super::ConceptTier)| ConceptRefInput {
            name: (*name).to_owned(),
            tier: *tier,
        };
        ProposedNode {
            title: title.to_owned(),
            purpose: format!("{title} 的日常经验切口：给物品分类"),
            intent: format!("{title} 补上学习者缺的那格台阶"),
            scope: format!("教 {title} 的第一格，不教后续应用"),
            est: Some(20),
            difficulty: Some(2),
            teaches: teaches.iter().map(reference).collect(),
            assumes: assumes.iter().map(reference).collect(),
        }
    }

    fn mint(canonical: &str) -> ConceptMint {
        ConceptMint {
            canonical: canonical.to_owned(),
            aliases: vec![],
            definition: format!("{canonical} 的一句话定义"),
            source: Some("教练提名：批草稿内核探针".to_owned()),
        }
    }

    /// 空事实 = 纯零基础首批场景（账空、登记表空、课程无既有标题）。
    fn empty_facts() -> CoachGateFacts {
        CoachGateFacts::default()
    }

    /// 一份能过 finish 门的最小首批草稿：两入口节点各教随批铸名、零 assumes。
    fn passing_draft() -> CoachBatchDraft {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        draft
            .apply(
                CoachDraftOp::AddNode {
                    node: node("按粉水比称出一次冲煮用水", &[("粉水比", super::super::ConceptTier::Know)]),
                },
                &facts,
            )
            .accepted;
        draft.apply(CoachDraftOp::AddMint { mint: mint("粉水比") }, &facts);
        draft
    }

    #[test]
    fn add_node_versions_and_projects() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        assert_eq!(draft.version(), 0);
        assert_eq!(draft.node_count(), 0);
        let outcome = draft.apply(
            CoachDraftOp::AddNode {
                node: node("按粉水比称出一次冲煮用水", &[("粉水比", super::super::ConceptTier::Know)]),
            },
            &facts,
        );
        assert!(outcome.accepted, "{:?}", outcome.reason);
        assert_eq!(outcome.version, 1);
        assert_eq!(draft.version(), 1);
        assert_eq!(draft.node_count(), 1);
        assert_eq!(draft.project().nodes[0].title, "按粉水比称出一次冲煮用水");
    }

    #[test]
    fn violation_is_recorded_not_bounced() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        // 空账首批 + assumes = 起点假设违约（ng.assumes.uncovered）：记账，
        // 不炸轮、不回滚。
        let outcome = draft.apply(
            CoachDraftOp::AddNode {
                node: node_with(
                    "用萃取率理解闷蒸",
                    &[("萃取率", super::super::ConceptTier::Apply)],
                    &[("粉水比", super::super::ConceptTier::Know)],
                ),
            },
            &facts,
        );
        assert!(outcome.accepted);
        assert!(
            outcome.violations.iter().any(|line| line.contains("ng.assumes.uncovered")),
            "violations: {:?}",
            outcome.violations
        );
        assert_eq!(draft.version(), 1);
        assert_eq!(draft.node_count(), 1);
        assert!(draft.violations().iter().any(|line| line.contains("ng.assumes.uncovered")));
    }

    #[test]
    fn patch_node_updates_fields_and_rejects_unknown_title() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        draft
            .apply(CoachDraftOp::AddNode { node: node("称出一份粉水", &[("粉水比", super::super::ConceptTier::Know)]) }, &facts)
            .accepted;
        let outcome = draft.apply(
            CoachDraftOp::PatchNode {
                title: "称出一份粉水".to_owned(),
                patch: CoachNodePatch {
                    intent: Some("改后的意图".to_owned()),
                    est: Some(Some(30)),
                    difficulty: Some(None),
                    ..Default::default()
                },
            },
            &facts,
        );
        assert!(outcome.accepted, "{:?}", outcome.reason);
        assert_eq!(outcome.version, 2);
        let node = &draft.project().nodes[0];
        assert_eq!(node.intent, "改后的意图");
        assert_eq!(node.est, Some(30));
        assert_eq!(node.difficulty, None, "null patch 清空字段");
        // 寻址失败 = 拒绝（协议违约面），版本不进。
        let miss = draft.apply(
            CoachDraftOp::PatchNode {
                title: "不存在的标题".to_owned(),
                patch: CoachNodePatch::default(),
            },
            &facts,
        );
        assert!(!miss.accepted);
        assert!(miss.reason.contains("不存在的标题"));
        assert_eq!(draft.version(), 2, "rejected op must not advance the version");
    }

    #[test]
    fn remove_node_removes_and_rejects_unknown_title() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        draft
            .apply(CoachDraftOp::AddNode { node: node("称出一份粉水", &[("粉水比", super::super::ConceptTier::Know)]) }, &facts)
            .accepted;
        let outcome = draft.apply(CoachDraftOp::RemoveNode { title: "称出一份粉水".to_owned() }, &facts);
        assert!(outcome.accepted, "{:?}", outcome.reason);
        assert_eq!(draft.node_count(), 0);
        let miss = draft.apply(CoachDraftOp::RemoveNode { title: "称出一份粉水".to_owned() }, &facts);
        assert!(!miss.accepted);
    }

    #[test]
    fn add_mint_clears_unresolved_references() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        let before = draft.apply(
            CoachDraftOp::AddNode {
                node: node("按粉水比称出一次冲煮用水", &[("粉水比", super::super::ConceptTier::Know)]),
            },
            &facts,
        );
        assert!(before.violations.iter().any(|line| line.contains("ng.refs.resolvable")));
        let after = draft.apply(CoachDraftOp::AddMint { mint: mint("粉水比") }, &facts);
        assert!(after.accepted);
        assert!(
            !after.violations.iter().any(|line| line.contains("ng.refs.resolvable")),
            "mint 之后引用可解析：{:?}",
            after.violations
        );
    }

    #[test]
    fn batch_cap_is_recorded_by_the_shape_projection() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        for index in 0..5 {
            draft.apply(
                CoachDraftOp::AddNode {
                    node: node(&format!("入口节点第 {index} 格"), &[("粉水比", super::super::ConceptTier::Know)]),
                },
                &facts,
            );
        }
        let over = draft.apply(
            CoachDraftOp::AddNode {
                node: node("第六个入口", &[("粉水比", super::super::ConceptTier::Know)]),
            },
            &facts,
        );
        assert!(over.accepted, "超容记账不炸轮");
        assert!(
            over.violations.iter().any(|line| line.contains("ng.batch.size")),
            "批容量红线在投影核上现形：{:?}",
            over.violations
        );
    }

    #[test]
    fn finish_without_any_op_is_rejected() {
        let draft = CoachBatchDraft::new();
        let death = draft.finish_audit(&empty_facts()).unwrap_err();
        assert!(death.contains("禁止空手结束"), "{death}");
    }

    #[test]
    fn finish_gate_rejects_with_death_causes() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        draft
            .apply(
                CoachDraftOp::AddNode {
                    node: node_with(
                        "用萃取率理解闷蒸",
                        &[("萃取率", super::super::ConceptTier::Apply)],
                        &[("粉水比", super::super::ConceptTier::Know)],
                    ),
                },
                &facts,
            )
            .accepted;
        draft.apply(CoachDraftOp::AddMint { mint: mint("萃取率") }, &facts);
        let death = draft.finish_audit(&facts).unwrap_err();
        assert!(death.contains("结构门整批复核未过"), "{death}");
        assert!(death.contains("ng.assumes.uncovered"), "{death}");
    }

    #[test]
    fn finish_gate_passes_and_assembles_the_outcome() {
        let facts = empty_facts();
        let draft = passing_draft();
        let finished = draft.finish_audit(&facts).expect("首批最小草稿应过门");
        assert_eq!(finished.batch.nodes.len(), 1);
        assert!(finished.gate.errors.is_empty());
        assert_eq!(finished.name_hints, 0);
        // 提名候选装配：随批铸名各得一份计划（空登记表 = 空候选集，不拒）。
        assert_eq!(finished.gate.nominations.len(), 1);
        assert_eq!(finished.gate.nominations[0].name, "粉水比");
        assert!(finished.gate.registry_concept_ids.is_empty());
        // 已知名池含本批铸名（m3 投影面）。
        assert!(finished.gate.provenance_pool.contains("粉水比"));
    }

    #[test]
    fn finish_gate_prunes_duplicate_titles_like_production() {
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        draft.apply(CoachDraftOp::AddNode { node: node("称出一份粉水", &[("称量", super::super::ConceptTier::Know)]) }, &facts);
        draft.apply(CoachDraftOp::AddNode { node: node("称出一份粉水", &[("称量", super::super::ConceptTier::Know)]) }, &facts);
        draft.apply(CoachDraftOp::AddMint { mint: mint("称量") }, &facts);
        let finished = draft.finish_audit(&facts).expect("批内撞车是摘除 warn，不是拒收");
        assert_eq!(finished.batch.nodes.len(), 1, "重复标题被机械摘除");
    }

    #[test]
    fn finish_gate_rejects_alias_nomination_without_neighbors() {
        let facts = empty_facts();
        let draft = passing_draft();
        let mut draft = draft;
        draft.apply(
            CoachDraftOp::AddAlias {
                alias: ConceptNewAlias {
                    name: "黄金粉水比".to_owned(),
                    definition: "粉水比的推荐取值".to_owned(),
                    source: "教练提名：冲煮参数角度".to_owned(),
                },
            },
            &facts,
        );
        let death = draft.finish_audit(&facts).unwrap_err();
        assert!(death.contains("ng.aliases.no_neighbor"), "{death}");
    }

    #[test]
    fn from_batch_seeds_the_single_shot_baseline() {
        let facts = empty_facts();
        let batch = ProposedBatch {
            nodes: vec![node("按粉水比称出一次冲煮用水", &[("粉水比", super::super::ConceptTier::Know)])],
            mints: vec![mint("粉水比")],
            new_aliases: vec![],
            note: "首批入口".to_owned(),
        };
        let draft = CoachBatchDraft::from_batch(&batch);
        assert_eq!(draft.ops_applied(), 1, "种子批过空手守卫");
        let finished = draft.finish_audit(&facts).expect("单发基线同缝复核");
        assert_eq!(finished.batch.nodes.len(), 1);
        assert_eq!(finished.batch.note, "首批入口");
    }

    #[test]
    fn projected_optional_keys_keep_absent_semantics() {
        // est/difficulty 缺席的节点在投影核上不误报范围违规（null 键摘除 =
        // 生产缺席语义）。
        let facts = empty_facts();
        let mut draft = CoachBatchDraft::new();
        let mut bare = node("看懂手冲的三段注水", &[]);
        bare.est = None;
        bare.difficulty = None;
        let outcome = draft.apply(CoachDraftOp::AddNode { node: bare }, &facts);
        assert!(
            !outcome.violations.iter().any(|line| line.contains("ng.nodes.est")),
            "est 缺席不得误报：{:?}",
            outcome.violations
        );
        assert!(
            !outcome.violations.iter().any(|line| line.contains("ng.nodes.difficulty")),
            "difficulty 缺席不得误报：{:?}",
            outcome.violations
        );
    }

    #[test]
    fn wire_style_ops_deserialize_with_the_draft_vocabulary() {
        // R-b 循环缝的 wire 形状（{"op": ...} 标签）在本测试钉住词表与形状；
        // 循环缝的解析面按同一词表映射（这里用 serde Value 走一遍合法形状）。
        let add: Result<serde_json::Value, _> = serde_json::from_str(
            r#"{"op":"draft_add_node","node":{"title":"称出一份粉水","purpose":"切口","intent":"意图","scope":"范围","est":20,"difficulty":2,"teaches":[{"name":"粉水比","tier":"know"}],"assumes":[]}}"#,
        );
        assert!(add.is_ok());
        let patch: Result<serde_json::Value, _> =
            serde_json::from_str(r#"{"op":"draft_patch_node","title":"称出一份粉水","patch":{"intent":"改"}}"#);
        assert!(patch.is_ok());
        for shape in [
            r#"{"op":"draft_remove_node","title":"称出一份粉水"}"#,
            r#"{"op":"draft_add_mint","mint":{"canonical":"粉水比","aliases":[],"definition":"定义","source":"出处"}}"#,
            r#"{"op":"draft_add_alias","alias":{"name":"黄金比例","definition":"意义","source":"出处"}}"#,
            r#"{"op":"draft_set_note","note":"首批入口"}"#,
            r#"{"op":"draft_finish"}"#,
        ] {
            let value: Result<serde_json::Value, _> = serde_json::from_str(shape);
            assert!(value.is_ok(), "{shape}");
        }
        // 中文档位 = wire 解析层违约（ConceptTier 词表 snake_case；节点体按
        // ProposedNode 反序列化——循环缝的 wire 枚举复用同一形状）。
        let bad_tier: Result<ProposedNode, _> = serde_json::from_str(
            r#"{"title":"t","purpose":"p","intent":"i","scope":"s","teaches":[{"name":"粉水比","tier":"知道"}]}"#,
        );
        assert!(bad_tier.is_err(), "中文档位必须被词表拦下");
    }

    #[test]
    fn coach_node_patch_denies_unknown_fields() {
        let result: Result<CoachNodePatch, _> =
            serde_json::from_str(r#"{"teach":["x"]}"#);
        assert!(result.is_err(), "patch 未知键要给出可读死因，不静默吞");
    }

    #[test]
    fn finish_audit_handles_exact_name_collisions_like_gate_batch() {
        // 兼容定义同名 → 机械吸收为 auto_reusals 并过门。
        let host_id = "0190f5fe-7c00-7a00-8abc-999999999901".to_owned();
        let mut facts = empty_facts();
        facts.registry_entries.push(super::super::defnear::RegistryEntry {
            concept_id: host_id.clone(),
            canonical: "质量守恒".to_owned(),
            definition: "化学反应前后各元素原子数目与总质量保持不变的定律。".to_owned(),
            active_aliases: Vec::new(),
        });

        let mut compatible = CoachBatchDraft::new();
        compatible.apply(
            CoachDraftOp::AddNode {
                node: node("认识化学质量守恒", &[("质量守恒", super::super::ConceptTier::Know)]),
            },
            &facts,
        );
        compatible.apply(
            CoachDraftOp::AddMint {
                mint: ConceptMint {
                    canonical: "质量守恒".to_owned(),
                    aliases: Vec::new(),
                    definition: "化学反应前后各元素原子数目与总质量保持不变的基本定律".to_owned(),
                    source: Some("教材原文".to_owned()),
                },
            },
            &facts,
        );
        let passed = compatible
            .finish_audit(&facts)
            .expect("同义精确撞名应被机械吸收为 auto_reusals");
        assert_eq!(passed.gate.auto_reusals.get("质量守恒"), Some(&host_id));

        // 跨学科低相似同名 → 拒绝静默复用并保留带原定义的 ng.mints.collision 红条。
        let mut cross_domain = CoachBatchDraft::new();
        cross_domain.apply(
            CoachDraftOp::AddNode {
                node: node("控制体质量守恒", &[("质量守恒", super::super::ConceptTier::Know)]),
            },
            &facts,
        );
        cross_domain.apply(
            CoachDraftOp::AddMint {
                mint: ConceptMint {
                    canonical: "质量守恒".to_owned(),
                    aliases: Vec::new(),
                    definition: "流体控制体内质量随时间变化率等于净流入质量通量".to_owned(),
                    source: Some("流体力学".to_owned()),
                },
            },
            &facts,
        );
        let death = cross_domain
            .finish_audit(&facts)
            .expect_err("跨学科低相似同名不得静默复用");
        assert!(death.contains("ng.mints.collision"), "{death}");
        assert!(
            death.contains("化学反应前后各元素原子数目与总质量保持不变的定律"),
            "错误提示必须携带既有原定义：{death}"
        );
    }

    // ── 公开缝薄封装钉（rs10 R-a「前后逐字段相等」同款）────────────────────

    struct RecordingCompleter {
        calls: std::sync::Mutex<Vec<(String, String, u32)>>,
    }

    #[async_trait::async_trait]
    impl LearningCompleter for RecordingCompleter {
        async fn complete(
            &self,
            _model_override: Option<(&str, &str)>,
            _system: &str,
            _user: &str,
            _max_tokens: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("coach 单发只走 json+thinking 缝")
        }

        async fn complete_json_with_thinking(
            &self,
            _model_override: Option<(&str, &str)>,
            system: &str,
            user: &str,
            max_tokens: u32,
            _temperature: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.calls
                .lock()
                .unwrap()
                .push((system.to_owned(), user.to_owned(), max_tokens));
            Ok(r#"{"nodes":[],"mints":[],"new_aliases":[],"note":""}"#.to_owned())
        }
    }

    #[tokio::test]
    async fn one_shot_wrapper_rides_the_production_coach_draft_seam() {
        let completer = RecordingCompleter { calls: std::sync::Mutex::new(Vec::new()) };
        let context = CoachContext { goal: "家庭手冲咖啡".to_owned(), ..Default::default() };
        let batch = replay_coach_draft_one_shot(&completer, None, &context, "").await.expect("wrapper passes through");
        assert!(batch.nodes.is_empty());
        let (system, user, max_tokens) = completer.calls.lock().unwrap()[0].clone();
        // system 与生产 coach_system 逐字节同源（同一开关环境下两次装配相等）。
        assert_eq!(system, super::super::coach_system());
        assert_eq!(user, context.render(), "零反馈 = 渲染上下文原样");
        assert_eq!(max_tokens, crate::generation::COACH_MAX_TOKENS);
        // 带反馈 = 生产 coach_draft 的反馈段拼装原样。
        let batch2 = replay_coach_draft_one_shot(&completer, None, &context, "上一轮死因").await.unwrap();
        assert!(batch2.nodes.is_empty());
        let (_, user2, _) = completer.calls.lock().unwrap()[1].clone();
        let mut expected = context.render();
        expected.push_str("\n\n【上一轮打回与逐条修正】\n上一轮死因\n\n【修订纪律】\n- 逐条修正被点名的条款；未被点名的部分不要重写。\n- 重新输出完整批次 JSON。");
        assert_eq!(user2, expected);
    }

    #[test]
    fn render_coach_context_is_the_production_coach_face() {
        let context = CoachContext {
            goal: "家庭手冲咖啡".to_owned(),
            terrain_list: "- 冲煮参数（入门档）\n".to_owned(),
            ready_count: 0,
            ..Default::default()
        };
        let rendered = render_coach_context(&context);
        assert_eq!(rendered, context.render());
        assert!(rendered.contains("【学习目标】"));
        // 教练面专属块（评审面渲染跳过的那块）在场 = 教练面而非评审面。
        assert!(rendered.contains("【地形清单"));
    }
}
