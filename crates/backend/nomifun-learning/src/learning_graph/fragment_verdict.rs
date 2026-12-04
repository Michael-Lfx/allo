//! 评审碎片裁决面（m9 补接；learnhub #173 `FragmentVerdict`/`validate_naming`
//! 同构移植）：机械铺砖（[`definition_audit::grounding_runs`]，m9 审计面同源）
//! 报出的未着落片段注入评审，评审逐片段给 `噪声 | 名词` 裁决，本模块机械核
//! **每个片段都有显式处置**。
//!
//! - **独立清单，不并表**：碎片 = 定义里未被已知词覆盖的命名残片（缺口本身），
//!   provenance（m3）= 定义名词的出处四值（出处面）——两物。清单走输出顶层
//!   独立 `fragments` 键、独立校验，与 `term_provenance` 并行不合并。
//! - **裁决词表**：`噪声` = 切词碎片或元语言组合（放行，note 写依据）；
//!   `名词` = 像样的领域名词却无出处——必须 pass=false 且 problems 指名该
//!   片段，判名词却放行 = 自相矛盾（结论不可用，恰一次带死因重试）。
//! - **未处置片段 = miss**，交调用方按开关分档：`NOMI_LEARNING_LEXICON_ENFORCE`
//!   on = 合成打回问题（L1 级门失败，走既有重裁回路）；off（v1 缺省）=
//!   report-only 降 findings（j09 通道 → k02 水位消费），不打回。
//! - **点名的已知面** = 已教账 ∪ 登记表活跃名+别名 ∪ 本批铸名/提名 ∪
//!   [`lexicon::BASE_YAML`] ∪ 课程增词；课程豁免（ignore）的片段视而不见
//!   （[`lexicon::apply_ignores`]）。「宁滥勿缺」：片段必含切词噪声，处置权
//!   在评审（模型辨误报），机械层只核全覆盖。

use serde::{Deserialize, Serialize};

use super::lexicon::{self, CourseLexicon};
use super::{ProposedBatch, ReviewFinding, ReviewProblem};

/// 碎片裁决词表（与评审提示词逐字一致；learnhub `FragmentVerdict.verdict`
/// 三值同源，absorb-8 z02 增「范围外」——intent/scope 里的否定性边界提及，
/// 诚实写边界不得惩罚性打回）。消费面 = 评审 Verdict 解析 + 互钉测试。
#[allow(dead_code)]
pub(crate) const FRAGMENT_VERDICTS: &[&str] = &["噪声", "名词", "范围外"];

/// 点名清单来源四值词表（learnhub `FRAGMENT_SOURCES` 同源，#205）。消费面 =
/// 互钉测试（词表-枚举-提示词三面同源），运行时无直读。
#[allow(dead_code)]
pub(crate) const FRAGMENT_SOURCES: &[&str] = &["definition", "node_title", "intent", "scope"];

/// 点名片段来源（absorb-8 z02 四源扩面，learnhub #205 `FragmentSource`
/// 同构）：机械认定片段出自批内哪一串文本。评审行报 `source` 据此填，
/// 「范围外」的合法性据此核——边界声明只住 intent/scope 两处
/// （[`FragmentSource::is_boundary`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum FragmentSource {
    /// 提名（mints ∪ new_aliases）的定义。
    #[serde(rename = "definition")]
    Definition,
    /// 节点显示名。
    #[serde(rename = "node_title")]
    NodeTitle,
    /// 节点意图（intent 字段）。
    #[serde(rename = "intent")]
    Intent,
    /// 节点教学范围（scope 字段）。
    #[serde(rename = "scope")]
    Scope,
}

impl FragmentSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            FragmentSource::Definition => "definition",
            FragmentSource::NodeTitle => "node_title",
            FragmentSource::Intent => "intent",
            FragmentSource::Scope => "scope",
        }
    }

    /// 「范围外」裁决的合法来源（learnhub 同款）：边界声明只住意图与范围——
    /// 显示名/定义里的正向用词不构成边界声明。
    pub(crate) fn is_boundary(self) -> bool {
        matches!(self, FragmentSource::Intent | FragmentSource::Scope)
    }
}

/// 机械点名清单的一行（learnhub `NameFragment` 同构）：未被已知词汇覆盖的
/// 片段 + 出自批内哪串文本。同词跨源保留多行——「范围外」机械核按词判
/// 任一边界来源在场（跨源多行合法；learnhub 20f1dcf 病历修正后的最终
/// 语义，「行报与机械首行一致」单行硬比不吸）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NameFragment {
    /// 片段原文（与批文本逐字对照；子串互含亦算处置）。
    pub(crate) term: String,
    /// 机械认定的来源（片段派生自哪串文本）。
    pub(crate) source: FragmentSource,
}

/// 一条点名片段的裁决（learnhub `FragmentVerdict` 同形）：term 与点名清单
/// 逐字对照（子串互含亦算处置），verdict 三值，note 一句话依据（进观测面
/// 审计档案）。缺席 = 空数组（serde default 容旧包；必填性 = 提示词 +
/// 重试执法，不走 serde 必填）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct FragmentVerdict {
    /// 片段原文（与点名清单逐字对照）。
    pub(crate) term: String,
    /// 噪声 = 放行；名词 = 必须打回并指名；范围外 = 过机械核放行。
    pub(crate) verdict: FragmentRuling,
    /// 片段来源四值（definition/node_title/intent/scope）。缺席 = None
    /// （serde default 容旧行）；范围外行 None = 机械核拒——解析面容缺席、
    /// 必填性由提示词 + 重试执法（learnhub v1.16 先例同构）。
    #[serde(default)]
    pub(crate) source: Option<FragmentSource>,
    /// 一句话依据。
    #[serde(default)]
    pub(crate) note: String,
}

/// 裁决三值。词表与评审提示词、[`FRAGMENT_VERDICTS`] 互钉，改词表须同步。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum FragmentRuling {
    /// 切词碎片或元语言组合（停用词/虚字残留、跨词边界噪声）——放行。
    #[serde(rename = "噪声")]
    Noise,
    /// 像样的领域名词却无出处——必须 pass=false 且 problems 指名该片段。
    #[serde(rename = "名词")]
    Noun,
    /// intent/scope 里的否定性边界提及（「不教 X」「X 留待后续」）与本批
    /// 教出可指认的正向声明（rs3 #213 扩义同构）——诚实写边界、正向声明
    /// 教什么不打回，过 [`check_out_of_scope_row`] 机械核放行（正向快路
    /// 先行：term 逐字命中本批教出名集即放行；否则三件核）。
    #[serde(rename = "范围外")]
    OutOfScope,
}

/// 三值裁决分布（sf19 R-a 扩列；读数面非门禁）：被接受结论的裁决行按裁决
/// 词逐行落桶——`rows` 口径的细分（noise + noun + out_of_scope = rows），
/// v3c 噪声占比基线的数据源。跨评审调用累加：[`FragmentReadout::merge`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct FragmentVerdictCounts {
    /// 「噪声」裁决行数（放行）。
    pub(crate) noise: usize,
    /// 「名词」裁决行数（须打回并指名）。
    pub(crate) noun: usize,
    /// 「范围外」裁决行数（过机械核放行）。
    pub(crate) out_of_scope: usize,
}

impl FragmentVerdictCounts {
    /// 裁决行逐行按裁决词落桶（调用方 = 评审主路接受结论的 `fragments`
    /// 数组；与 `rows` 同源同量，此处只读不改语义）。
    pub(crate) fn of_rows(rows: &[FragmentVerdict]) -> Self {
        let mut counts = Self::default();
        for row in rows {
            match row.verdict {
                FragmentRuling::Noise => counts.noise += 1,
                FragmentRuling::Noun => counts.noun += 1,
                FragmentRuling::OutOfScope => counts.out_of_scope += 1,
            }
        }
        counts
    }
}

/// 点名清单分源计数（sf19 R-a 扩列；读数面非门禁）：机械清单**跨源全行**
/// 按来源落桶（和 = 清单行数）——与 [`FragmentReadout::fragments`] 的合并
/// 渲染口径并存不互代（合并把同词跨源折一行，分源计数保留来源构成）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct FragmentSourceCounts {
    /// 提名（mints ∪ new_aliases）定义源行数。
    pub(crate) definition: usize,
    /// 节点显示名源行数。
    pub(crate) node_title: usize,
    /// 节点 intent 源行数。
    pub(crate) intent: usize,
    /// 节点 scope 源行数。
    pub(crate) scope: usize,
}

impl FragmentSourceCounts {
    /// 点名清单逐行按来源落桶（调用方 = 评审主路的机械清单全行）。
    pub(crate) fn of_naming(naming: &[NameFragment]) -> Self {
        let mut counts = Self::default();
        for frag in naming {
            match frag.source {
                FragmentSource::Definition => counts.definition += 1,
                FragmentSource::NodeTitle => counts.node_title += 1,
                FragmentSource::Intent => counts.intent += 1,
                FragmentSource::Scope => counts.scope += 1,
            }
        }
        counts
    }
}

/// 碎片裁决机械读数（smoke 输出 `fragments: total/rows/unhandled/degraded`
/// 行的数据源；读数面非门禁）。跨评审调用累加：[`FragmentReadout::merge`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct FragmentReadout {
    /// 机械派生待裁决词数 = 点名清单合并渲染后行数（p01 清单瘦身：同词跨源
    /// 一行；核验面仍核跨源全行，此处只改读数口径——smoke `total` 随之）。
    pub(crate) fragments: usize,
    /// 被接受的结论携带的裁决行数。
    pub(crate) rows: usize,
    /// 未处置片段数（report-only 降 findings / enforce 合成打回）。
    pub(crate) unhandled: usize,
    /// 「名词却放行」类自相矛盾两连败 → Degraded 保守放行。
    pub(crate) degraded: bool,
    /// 三值裁决分布（sf19 R-a）：被接受结论的裁决行按裁决词计数
    /// （和 = `rows`）。
    pub(crate) verdicts: FragmentVerdictCounts,
    /// 点名清单分源计数（sf19 R-a）：机械清单跨源全行按来源落桶
    /// （和 = 清单行数）。
    pub(crate) by_source: FragmentSourceCounts,
}

impl FragmentReadout {
    pub(crate) fn merge(&mut self, other: &Self) {
        self.fragments += other.fragments;
        self.rows += other.rows;
        self.unhandled += other.unhandled;
        self.degraded |= other.degraded;
        self.verdicts.noise += other.verdicts.noise;
        self.verdicts.noun += other.verdicts.noun;
        self.verdicts.out_of_scope += other.verdicts.out_of_scope;
        self.by_source.definition += other.by_source.definition;
        self.by_source.node_title += other.by_source.node_title;
        self.by_source.intent += other.by_source.intent;
        self.by_source.scope += other.by_source.scope;
    }
}

/// 片段与裁决行/问题的匹配：子串互含（片段「线段」可被裁决行「线段首尾」
/// 覆盖，反之亦然——评审允许对片段做最小辨认；learnhub `relates` 同款）。
fn relates(a: &str, b: &str) -> bool {
    a.contains(b) || b.contains(a)
}

/// 「范围外」行的机械核（absorb-8 z02；learnhub #205 `20f1dcf` 最终语义逐条
/// 移植——2026-11-04 真机病历修正后的形态；rs3 增 learnhub #213 正向快路）：
/// **正向快路（先行）**——term 逐字命中「本批教出名集」（[`batch_taught_names`]：
/// 各节点 teaches 概念名 ∪ 本批新提名名，与挂号表逐字口径同源）= 声明出处
/// 机械可证，无条件放行（不赖边界在场行；快路只收紧——仅对本批教出的词
/// 放行，越界概念进不了此出口，维持「名词→打回」）。**快路外现行三条件
/// 零改动**（否定性边界原样）：合法性 =
/// ①该词在机械清单里存在 intent/scope 来源的在场行（按词判断、跨源多行
/// 合法；词仅出现在显示名/定义的正向用词时「范围外」无从谈起——谎报 scope
/// 来源借逐字命中逃逸的堵法）；
/// ②行报 `source` 必须在场且为边界来源（intent/scope 二选一）；
/// ③term 逐字命中本批某节点对应字段（intent→intent、scope→scope）原文
/// （边界声明必须真实在册）。
/// ~~行报来源与机械首行一致的单行硬比~~不吸：同词双源（intent「为后续方程
/// 建模」+ scope「不引入方程」）裁决引任一边界来源合法——单行硬比把合法
/// 裁决核伪 → 两连重试 → Degraded 保守放行整场评审被跳过（learnhub 病历）。
/// 违者 = 结论不可用走评审重试（与「名词却放行」同缝，调用方恰一次带死因）。
/// `taught_names` = [`batch_taught_names`] 的逐批一次结果（rs5 修复 D：调用方
/// [`validate_fragments`] 算好传入——此前每个「范围外」行重建全批 Vec）。
fn check_out_of_scope_row(
    fv: &FragmentVerdict,
    naming: &[NameFragment],
    taught_names: &[&str],
    batch: &ProposedBatch,
) -> Result<(), String> {
    // 正向快路（rs3 #213 ①B）：term 逐字命中本批教出名集 = 出处机械可证，
    // 放行；词不在教出名集时落下方三条件，语义与快路引入前逐字节一致。
    if taught_names
        .iter()
        .any(|name| super::provenance::term_grounded(&fv.term, name))
    {
        return Ok(());
    }
    if !naming
        .iter()
        .any(|f| f.source.is_boundary() && relates(&fv.term, &f.term))
    {
        return Err(format!(
            "片段「{}」判「范围外」被拒——该词没有 intent/scope 来源的机械在场行（仅出现在显示名/定义里的正向用词不构成边界声明）",
            fv.term
        ));
    }
    let Some(row_source) = fv.source else {
        return Err(format!(
            "片段「{}」判「范围外」但缺 source 来源标记（intent/scope 二选一）",
            fv.term
        ));
    };
    if !row_source.is_boundary() {
        return Err(format!(
            "片段「{}」判「范围外」的行报来源「{}」非 intent/scope（边界声明只住这两处）",
            fv.term,
            row_source.as_str()
        ));
    }
    let hit = batch.nodes.iter().any(|node| {
        let text = match row_source {
            FragmentSource::Intent => &node.intent,
            FragmentSource::Scope => &node.scope,
            // 已被 is_boundary 拦截；防御式短路（无对应字段可核）。
            FragmentSource::Definition | FragmentSource::NodeTitle => return false,
        };
        super::provenance::term_grounded(&fv.term, text)
    });
    if !hit {
        return Err(format!(
            "范围外行「{}」的 term 未逐字命中本批任何节点的 {} 文本（边界声明必须真实在册）",
            fv.term,
            row_source.as_str()
        ));
    }
    Ok(())
}

/// 本批教出名集（rs3 #213 ①B 快路的逐字对照域；learnhub `batch_taught_names`
/// 同构）：各节点 teaches 指向的概念名 ∪ 本批铸名正名 ∪ 铸名别名 ∪ 别名
/// 提名名——纯批内派生（评审输入既有数据，与挂号表逐字口径同源），不查
/// 登记表、不做登记表别名展开——展开域（已教账 ∪ 登记表）本就在已知掩码
/// 面，点名清单点不出来的词用不上快路。
fn batch_taught_names(batch: &ProposedBatch) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for node in &batch.nodes {
        for teach in &node.teaches {
            names.push(teach.name.as_str());
        }
    }
    for mint in &batch.mints {
        names.push(mint.canonical.as_str());
        names.extend(mint.aliases.iter().map(String::as_str));
    }
    for alias in &batch.new_aliases {
        names.push(alias.name.as_str());
    }
    names
}

/// 裁决行消解（rs6 机器读法）：**精确行优先于子串行**——先找 term 与片段
/// 逐字相等的裁决行，没有再退回首条 relates 行（旧行为兜底）。11-23 误伤
/// 病历（calls.jsonl #2）：机械清单里「临界区」（名词行）先于「识别临界区」
/// （噪声行），`find` 按回包数组顺序取首条 relates 行把长片段读成短名词行
/// 的裁决——模型的精确行被子串行抢读，实质正确的 reject 被整份作废（烧
/// 393s + 97s 死因重试）。精确行优先 = 模型对片段的逐字裁决永不被相关行
/// 抢读；消解只改"机器怎么读模型的答案"，处置档位与词表零改动。
fn resolve_verdict_row<'a>(
    verdicts: &'a [FragmentVerdict],
    frag: &NameFragment,
) -> Option<&'a FragmentVerdict> {
    verdicts
        .iter()
        .find(|fv| fv.term == frag.term)
        .or_else(|| verdicts.iter().find(|fv| relates(&fv.term, &frag.term)))
}

/// 点名处置机械核对（纯函数）：**每个片段必须有显式决定**——
/// - `噪声` 裁决行（note 依据）→ 放行；
/// - `名词` 裁决行 → 必须 pass=false 且 problems 指名该片段（子串命中；
///   rs6 等价类：治理名词行 term 命中同算指名——模型在 problems 写内核
///   名词「临界区」、片段是长碎片「识别临界区」时逐字核会核伪实质指名），
///   否则 = 判名词却放行，自相矛盾 → 结论不可用（`Err`，恰一次带死因重试；
///   enforce 与 report-only 两档都不容）；
/// - `范围外` 裁决行 → [`check_out_of_scope_row`] 机械核（rs3 正向快路
///   先行 + 三件核），违者 = 结论不可用（同路重试）；
/// - 无裁决行但 problems 指名 → 打回处置，放行；
/// - 全无 = 未处置，返回给调用方按 enforcement 分档（enforce = 合成打回
///   问题；report-only = 降 findings）。词表外裁决在解析面已拒
///   （serde 枚举词表），不存在第四态。
pub(crate) fn validate_fragments(
    verdicts: &[FragmentVerdict],
    pass: bool,
    problems: &[ReviewProblem],
    naming: &[NameFragment],
    batch: &ProposedBatch,
) -> Result<Vec<NameFragment>, String> {
    let mut unhandled: Vec<NameFragment> = Vec::new();
    // 教出名集逐批一次（rs5 修复 D）：此前每个「范围外」裁决行都重建全批
    // Vec——快路对照域在批级不变，提升到循环外算一次传入。
    let taught_names = batch_taught_names(batch);
    for frag in naming {
        let verdict = resolve_verdict_row(verdicts, frag);
        let problem_named = problems.iter().any(|p| p.issue.contains(&frag.term));
        match verdict {
            Some(fv) if fv.verdict == FragmentRuling::OutOfScope => {
                check_out_of_scope_row(fv, naming, &taught_names, batch)?;
            }
            Some(fv) if fv.verdict == FragmentRuling::Noun => {
                // 指名等价类（rs6）：闭包 = {片段 term} ∪ 治理名词行 term，
                // 任一命中即算指名。pass=true 第一臂分毫不动：判名词却放行
                // 仍是自相矛盾（方向守恒——等价类不放行无指名的签字）。
                // sf19 R-b（上游 #234 裁决 2）再加一路**机器读法**放宽：与
                // 任一已被指名的清单片段互含（relates）也算指名——模型对短
                // 内核词「射线」给足指名时，互含的长片段「射线张开」不再被
                // 逐字核伪重复作废。只放宽 reject 轮的读法、不把 reject 变
                // pass；边界由护栏钉死：部分重叠（互不包含）不算、无互含
                // 关系的独立指名不覆盖。
                let named_by_problems =
                    |term: &str| problems.iter().any(|p| relates(&p.issue, term));
                let covered_by_named_fragment = naming
                    .iter()
                    .any(|other| relates(&other.term, &frag.term) && named_by_problems(&other.term));
                if pass
                    || !(problems
                        .iter()
                        .any(|p| relates(&p.issue, &frag.term) || relates(&p.issue, &fv.term))
                        || covered_by_named_fragment)
                {
                    return Err(format!(
                        "片段「{}」判「名词」却放行或未在 problems 指名（自相矛盾）",
                        frag.term
                    ));
                }
            }
            // 噪声 = 放行。
            Some(_) => {}
            None => {
                if pass || !problem_named {
                    if pass && problem_named {
                        // problems 指名但 pass=true：同属自相矛盾，恒打回。
                        return Err(format!(
                            "片段「{}」在 problems 中指名却 pass=true（自相矛盾）",
                            frag.term
                        ));
                    }
                    unhandled.push(frag.clone());
                }
            }
        }
    }
    Ok(unhandled)
}

/// 未处置片段的合成修法提示（sf14 两臂单源）：off 臂 = 基线原文；on 臂 =
/// 与评审面新修法菜单同序（教 ≻ 用语表 ≻ 改写末位），并明写禁换指。两臂
/// 都不得含「移出本批」（t9 机械摘节点触发词——`advice` 含该四字且 node
/// 精确匹配即摘节点，本 advice 的 node 恒空串但四字本身就不该教）。
/// 注意 advice 会落库上屏（findings 留痕段原样显示），改文案即改用户可见
/// 留痕。
fn synthesized_fix_advice() -> String {
    if crate::switches::no_reference_swap_enabled() {
        "修法按优先级三选一：并入某节点 teaches 挂号自教（优先）/ 课程用语表增词提案 / 并入本批某提名定义改写绕开（末位；不得换指——改完仍指同一对象）".into()
    } else {
        "挂号自教/改写绕开/课程增词提案，三选一".into()
    }
}

/// 未处置片段的 report-only findings 行（v1 缺省档；j09 通道 → k02 水位
/// 消费，不打回）。行文带来源标记（观测面审计可定位片段出自哪串文本）。
pub(crate) fn unhandled_findings(unhandled: &[NameFragment]) -> Vec<ReviewFinding> {
    let advice = synthesized_fix_advice();
    unhandled
        .iter()
        .map(|frag| ReviewFinding {
            node: String::new(),
            field: "fragments".into(),
            issue: format!(
                "机械点名片段「{}」（来源 {}）未处置（report-only，留痕不打回）",
                frag.term,
                frag.source.as_str()
            ),
            advice: advice.clone(),
        })
        .collect()
}

/// 未处置片段的 enforce 打回问题（L1 级门失败；批级意见不点名节点——
/// advice 范围条款同口径：修法只动随批提名自身）。
pub(crate) fn unhandled_problems(unhandled: &[NameFragment]) -> Vec<ReviewProblem> {
    let advice = synthesized_fix_advice();
    unhandled
        .iter()
        .map(|frag| ReviewProblem {
            node: String::new(),
            field: "mints".into(),
            issue: format!(
                "机械点名片段「{}」（来源 {}）未有着落（判噪声须给依据，判名词须打回）",
                frag.term,
                frag.source.as_str()
            ),
            advice: advice.clone(),
        })
        .collect()
}

/// 点名清单的模型面渲染：空 = 明示「全部有着落」，非空 = 逐行编号并标注
/// 来源（absorb-8 z02，learnhub `naming_text` 扩面同款）；p01 清单瘦身：
/// 同词跨源合并为一行多标签（[`merged_naming_rows`]，保序按首现行）——
/// 评审输出每词一行、term 相同的一行裁决覆盖它的全部来源行（prompt 配套
/// 条款同语义）。核验面（[`validate_fragments`]）保留跨源全行不动：合并
/// 只发生在渲染与读数口径，机械核零改动。
pub(crate) fn naming_list_block(naming: &[NameFragment]) -> String {
    if naming.is_empty() {
        return "\n\n【机械点名清单（缺口碎片；逐条裁决，输出硬约束）】\n(无:本批全部有着落)".into();
    }
    let list = merged_naming_rows(naming)
        .iter()
        .enumerate()
        .map(|(i, (term, sources))| {
            let tags = sources
                .iter()
                .map(|source| format!("[{}]", source.as_str()))
                .collect::<String>();
            format!("{}. {} {tags}", i + 1, term)
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n\n【机械点名清单（缺口碎片；逐条裁决，输出硬约束）】\n{list}")
}

/// 合并渲染的一行：同 term 的跨源行折叠为「词 + 来源标签列」（标签按首现
/// 行序；同源重复不存在——派生面已同源同词去重）。纯展示形状，核验面
/// 不消费。
fn merged_naming_rows(naming: &[NameFragment]) -> Vec<(&str, Vec<FragmentSource>)> {
    let mut merged: Vec<(&str, Vec<FragmentSource>)> = Vec::new();
    for frag in naming {
        match merged.iter_mut().find(|(term, _)| *term == frag.term) {
            Some((_, sources)) => {
                if !sources.contains(&frag.source) {
                    sources.push(frag.source);
                }
            }
            None => merged.push((frag.term.as_str(), vec![frag.source])),
        }
    }
    merged
}

/// 读数口径（p01）：合并渲染后行数 = 机械派生待裁决词数（真机病历：127
/// 行清单对 92 unique terms——合并行数才是模型的实际裁决负担）。
pub(crate) fn merged_row_count(naming: &[NameFragment]) -> usize {
    merged_unique_terms(naming).len()
}

/// 合并渲染口径的 unique 词保序列（rs5 修复 F③ 单源提取）：同词跨源只记
/// 一词、按首现行序——[`merged_row_count`] 与回放臂
/// `replay_concept_review` 的 `naming_terms` 共用此实现（两处同口径，改
/// 一处须查另一处的条款由单源消解）。
pub(crate) fn merged_unique_terms(naming: &[NameFragment]) -> Vec<&str> {
    merged_naming_rows(naming)
        .iter()
        .map(|(term, _)| *term)
        .collect()
}

/// 点名清单派生（纯函数；absorb-8 z02 四源扩面，learnhub #205
/// `collect_naming_fragments` 同构）：输入面 = 本批提名定义（mints ∪
/// new_aliases）∪ 各节点显示名 ∪ 节点 intent ∪ 节点 scope，逐条
/// [`definition_audit::grounding_runs`]（known 掩码 + 宁滥勿缺语义不变）。
/// 同源同词去重保序；**跨源同词保留多行**（范围外核的跨源数据基础）。
/// p01 清单瘦身：**非 definition 源的单字碎片不进清单**——声明面
/// （node_title/intent/scope）的单字几乎全是切词残渣（真机 run-1793828585963
/// 127 行清单 38 行单字）；definition 源保持宁滥勿缺不动（单字照收）。
/// 课程豁免 [`lexicon::apply_ignores`] 照旧对全源生效（按词过滤——同词多行
/// 同滤；位置不动）。`known` = 已知面（已教账 ∪ 登记表 ∪ 本批 ∪ base ∪
/// 课程增词，调用方拼装；小写折叠与 CJK 片段互不干扰）。
pub(crate) fn derive_naming_list(
    batch: &ProposedBatch,
    known: &[String],
    course: &CourseLexicon,
) -> Vec<NameFragment> {
    let compact = crate::switches::review_fragment_compact_enabled();
    let mut naming: Vec<NameFragment> = Vec::new();
    let collect = |text: &str, source: FragmentSource, naming: &mut Vec<NameFragment>| {
        let runs = if compact {
            super::definition_audit::grounding_runs_compact(
                text,
                known,
                source != FragmentSource::Definition,
            )
        } else {
            super::definition_audit::grounding_runs(text, known)
        };
        for frag in runs {
            if source != FragmentSource::Definition && frag.chars().count() == 1 {
                continue;
            }
            if !naming.iter().any(|f| f.source == source && f.term == frag) {
                naming.push(NameFragment { term: frag, source });
            }
        }
    };
    let defs = batch
        .mints
        .iter()
        .map(|mint| mint.definition.as_str())
        .chain(batch.new_aliases.iter().map(|a| a.definition.as_str()));
    for definition in defs {
        collect(definition, FragmentSource::Definition, &mut naming);
    }
    for node in &batch.nodes {
        collect(&node.title, FragmentSource::NodeTitle, &mut naming);
        collect(&node.intent, FragmentSource::Intent, &mut naming);
        collect(&node.scope, FragmentSource::Scope, &mut naming);
    }
    // 豁免按词过滤（apply_ignores 单源），同词多行一致同滤；保序重建。
    let kept: Vec<String> =
        lexicon::apply_ignores(&naming.iter().map(|f| f.term.clone()).collect::<Vec<_>>(), course);
    naming.into_iter().filter(|f| kept.contains(&f.term)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learning_graph::{
        ConceptMint, ConceptNewAlias, ConceptRefInput, ConceptTier, ProposedBatch, ProposedNode,
    };

    fn verdict(term: &str, word: &str, note: &str) -> FragmentVerdict {
        FragmentVerdict {
            term: term.into(),
            verdict: serde_json::from_value(serde_json::json!(word)).expect("词表内裁决"),
            source: None,
            note: note.into(),
        }
    }

    fn verdict_with_source(term: &str, word: &str, source: &str, note: &str) -> FragmentVerdict {
        FragmentVerdict {
            source: serde_json::from_value(serde_json::json!(source)).expect("词表内来源"),
            ..verdict(term, word, note)
        }
    }

    /// 点名清单一行（absorb-8 z02 四源扩面后清单携带来源标记）。
    fn frag(term: &str, source: FragmentSource) -> NameFragment {
        NameFragment { term: term.into(), source }
    }

    /// 带声明面两字段的节点（范围外核的对照域）。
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

    fn problem(issue: &str) -> ReviewProblem {
        ReviewProblem {
            node: String::new(),
            field: "mints".into(),
            issue: issue.into(),
            advice: String::new(),
        }
    }

    fn batch_with(defs: &[&str]) -> ProposedBatch {
        ProposedBatch {
            mints: defs
                .iter()
                .map(|definition| ConceptMint {
                    canonical: format!("名{definition}"),
                    aliases: Vec::new(),
                    definition: definition.to_string(),
                    source: None,
                })
                .collect(),
            new_aliases: Vec::new(),
            ..ProposedBatch::default()
        }
    }

    // ── serde 形状（容旧 + 词表） ────────────────────────────────────────

    #[test]
    fn serde_parses_three_word_vocabulary_and_tolerates_missing_note_and_source() {
        let parsed: FragmentVerdict =
            serde_json::from_value(serde_json::json!({ "term": "线段", "verdict": "噪声" }))
                .expect("缺 note/source 合法（serde default 容旧行）");
        assert_eq!(parsed.term, "线段");
        assert_eq!(parsed.verdict, FragmentRuling::Noise);
        assert_eq!(parsed.note, "");
        assert_eq!(parsed.source, None, "缺 source = None（容旧，范围外行另核）");
        let noun: FragmentVerdict = serde_json::from_value(serde_json::json!(
            { "term": "内角", "verdict": "名词", "note": "构件名词无出处" }
        ))
        .expect("全形状可解析");
        assert_eq!(noun.verdict, FragmentRuling::Noun);
        let oos: FragmentVerdict = serde_json::from_value(serde_json::json!(
            { "term": "方程", "verdict": "范围外", "source": "scope", "note": "scope 原文「不引入方程」" }
        ))
        .expect("范围外行带 source 可解析");
        assert_eq!(oos.verdict, FragmentRuling::OutOfScope);
        assert_eq!(oos.source, Some(FragmentSource::Scope));
        let bad_verdict = serde_json::json!({ "term": "t", "verdict": "大概会" });
        assert!(
            serde_json::from_value::<FragmentVerdict>(bad_verdict).is_err(),
            "词表外 verdict = 形状缺陷，不可解析"
        );
        let bad_source =
            serde_json::json!({ "term": "t", "verdict": "范围外", "source": "teaches" });
        assert!(
            serde_json::from_value::<FragmentVerdict>(bad_source).is_err(),
            "来源词表外 source = 形状缺陷，不可解析"
        );
    }

    // ── 全覆盖核对 ───────────────────────────────────────────────────────

    #[test]
    fn every_fragment_disposed_as_noise_passes() {
        let naming = vec![frag("线段", FragmentSource::Definition), frag("内角", FragmentSource::Definition)];
        let verdicts = vec![
            verdict("线段", "噪声", "切词碎片"),
            verdict("内角", "噪声", "元语言组合"),
        ];
        assert_eq!(validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()), Ok(vec![]));
    }

    #[test]
    fn noun_verdict_with_reject_and_problem_mention_passes() {
        let naming = vec![frag("内角", FragmentSource::Definition)];
        let verdicts = vec![verdict("内角", "名词", "构件名词无出处")];
        let problems = vec![problem("缺口名词「内角」无人教，打回")];
        assert_eq!(
            validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default()),
            Ok(vec![])
        );
    }

    #[test]
    fn noun_verdict_with_pass_is_self_contradictory() {
        let naming = vec![frag("内角", FragmentSource::Definition)];
        let verdicts = vec![verdict("内角", "名词", "构件名词无出处")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()).unwrap_err();
        assert!(error.contains("判「名词」却放行"), "{error}");
    }

    #[test]
    fn noun_verdict_without_problem_mention_is_self_contradictory() {
        // pass=false 但 problems 没指名该片段：名词裁决落空，同样矛盾。
        let naming = vec![frag("内角", FragmentSource::Definition)];
        let verdicts = vec![verdict("内角", "名词", "构件名词无出处")];
        let problems = vec![problem("别的节点难度不实")];
        let error = validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default()).unwrap_err();
        assert!(error.contains("未在 problems 指名"), "{error}");
    }

    #[test]
    fn problem_mention_without_verdict_row_is_a_disposition_when_rejected() {
        // 无裁决行但 problems 指名（pass=false）= 打回处置；指名按片段逐个
        // 对照——被指名的「线段」算处置，未被提及的「内角」仍算未处置。
        let naming = vec![frag("线段", FragmentSource::Definition), frag("内角", FragmentSource::Definition)];
        let problems = vec![problem("缺口名词「线段」无人教，打回")];
        assert_eq!(
            validate_fragments(&[], false, &problems, &naming, &ProposedBatch::default()),
            Ok(vec![frag("内角", FragmentSource::Definition)])
        );
    }

    #[test]
    fn problem_mention_with_pass_is_self_contradictory() {
        let naming = vec![frag("线段", FragmentSource::Definition)];
        let problems = vec![problem("缺口名词「线段」无人教，打回")];
        let error = validate_fragments(&[], true, &problems, &naming, &ProposedBatch::default()).unwrap_err();
        assert!(error.contains("指名却 pass=true"), "{error}");
    }

    #[test]
    fn unhandled_fragments_are_returned_for_the_caller_to_divide() {
        let naming = vec![
            frag("线段", FragmentSource::Definition),
            frag("内角", FragmentSource::Definition),
            frag("顶点", FragmentSource::NodeTitle),
        ];
        let verdicts = vec![verdict("线段", "噪声", "切词碎片")];
        let unhandled = validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()).unwrap();
        assert_eq!(unhandled, vec![frag("内角", FragmentSource::Definition), frag("顶点", FragmentSource::NodeTitle)]);
    }

    /// u03 并列指名（核验面零改动钉）：一条 problem 的 issue 顿号并列指名
    /// 多个名词片段——validate_fragments 按词子串匹配 problems，多词并列
    /// 天然可过；problems 上限 8 条不封名词数（run-1793859632428：判 11 个
    /// 名词时 7 个无法逐条指名的算术死结由此解锁）。
    #[test]
    fn parallel_multi_noun_issue_satisfies_fragment_validation() {
        let naming = vec![
            frag("内角", FragmentSource::Definition),
            frag("顶点", FragmentSource::Definition),
            frag("线段", FragmentSource::Definition),
        ];
        let verdicts = vec![
            verdict("内角", "名词", "像样领域名词"),
            verdict("顶点", "名词", "像样领域名词"),
            verdict("线段", "噪声", "切词碎片"),
        ];
        // 一条 problem 的 issue 并列指名「内角、顶点」（顿号分隔）。
        let problems = vec![problem("登记表外名词「内角、顶点」查无出处")];
        let unhandled =
            validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default())
                .expect("并列指名过核");
        assert!(unhandled.is_empty(), "名词片段都有显式裁决与指名：{unhandled:?}");
    }

    #[test]
    fn substring_containment_counts_as_disposition() {
        // 片段「线段」被裁决行「线段首尾」覆盖（子串互含 = 最小辨认）。
        let naming = vec![frag("线段", FragmentSource::Definition)];
        let verdicts = vec![verdict("线段首尾", "噪声", "顺次相接的切词噪声")];
        assert_eq!(validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()), Ok(vec![]));
        // 反向：裁决行「线」被片段「线段」包含，同样算处置。
        let verdicts = vec![verdict("线", "噪声", "单字残片")];
        assert_eq!(validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()), Ok(vec![]));
    }

    #[test]
    fn empty_naming_list_always_passes() {
        assert_eq!(validate_fragments(&[], true, &[], &[], &ProposedBatch::default()), Ok(vec![]));
        let naming: Vec<NameFragment> = vec![];
        let verdicts = vec![verdict("多余裁决", "噪声", "清单外行不核")];
        assert_eq!(validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()), Ok(vec![]));
    }

    // ── 未处置的两档分流 ─────────────────────────────────────────────────

    #[test]
    fn unhandled_become_report_only_findings_by_default() {
        let rows = unhandled_findings(&[frag("内角", FragmentSource::Definition), frag("顶点", FragmentSource::NodeTitle)]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].field, "fragments");
        assert!(rows[0].issue.contains("内角") && rows[0].issue.contains("未处置"));
        assert!(rows[0].node.is_empty(), "批级意见不点名节点");
    }

    #[test]
    fn unhandled_become_synthesized_problems_under_enforce() {
        let rows = unhandled_problems(&[frag("内角", FragmentSource::Definition)]);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].issue.contains("内角") && rows[0].issue.contains("未有着落"));
        assert!(rows[0].node.is_empty(), "批级意见不点名节点（advice 范围条款）");
        assert!(!rows[0].advice.contains("移出本批"), "不触发摘节点机械面");
    }

    /// sf14（禁换指与修法排序）：合成 advice 随 `NOMI_LEARNING_NO_REFERENCE_SWAP`
    /// 两臂——on 臂 = 教 ≻ 用语表 ≻ 改写（末位，禁换指）；off 臂 = 基线原文
    /// 逐字节（未设 = 缺省 on——sf14 正式 A/B 达标，收尾提交翻 on）。两臂都
    /// 不得出现「移出本批」（t9 机械摘节点触发词，上邻测试同律）。advice 会
    /// 落库上屏（findings 留痕段），report-only
    /// 与 enforce 两档必须同文。env 是进程全局态：`#[serial]` + 守卫。
    #[test]
    #[serial_test::serial]
    fn synthesized_advice_orders_fixes_and_bans_reference_swap_under_switch() {
        const BASELINE: &str = "挂号自教/改写绕开/课程增词提案，三选一";
        let on_advice: String;
        {
            let _off =
                crate::switch_env_guard(crate::switches::NO_REFERENCE_SWAP_SWITCH_ENV, Some("off"));
            for row in unhandled_problems(&[frag("内角", FragmentSource::Definition)]) {
                assert_eq!(row.advice, BASELINE, "off 臂 problems 档基线原文");
                assert!(!row.advice.contains("移出本批"));
            }
            for row in unhandled_findings(&[frag("内角", FragmentSource::Definition)]) {
                assert_eq!(row.advice, BASELINE, "off 臂 findings 档基线原文");
            }
        }
        {
            let _on =
                crate::switch_env_guard(crate::switches::NO_REFERENCE_SWAP_SWITCH_ENV, Some("on"));
            let row = &unhandled_problems(&[frag("内角", FragmentSource::Definition)])[0];
            assert!(row.advice.contains("不得换指"), "on 臂禁换指：{}", row.advice);
            assert!(
                !row.advice.contains("移出本批"),
                "t9 触发词禁入合成 advice：{}",
                row.advice
            );
            let teach_at = row.advice.find("挂号自教").unwrap();
            let rewrite_at = row.advice.find("改写绕开").unwrap();
            assert!(teach_at < rewrite_at, "教 ≻ 改（改写末位）：{}", row.advice);
            assert_eq!(
                unhandled_findings(&[frag("内角", FragmentSource::Definition)])[0].advice,
                row.advice,
                "findings 档与 problems 档同文（落库上屏一致）"
            );
            on_advice = row.advice.clone();
        }
        {
            let _unset =
                crate::switch_env_guard(crate::switches::NO_REFERENCE_SWAP_SWITCH_ENV, None);
            assert_eq!(
                unhandled_problems(&[frag("内角", FragmentSource::Definition)])[0].advice,
                on_advice,
                "未设 = 缺省 on（sf14 正式 A/B 达标——收尾提交翻 on）"
            );
        }
    }

    // ── 读数 ─────────────────────────────────────────────────────────────

    #[test]
    fn readout_merges_accumulate() {
        let mut total = FragmentReadout::default();
        total.merge(&FragmentReadout {
            fragments: 3,
            rows: 3,
            unhandled: 0,
            degraded: false,
            verdicts: FragmentVerdictCounts { noise: 2, noun: 1, out_of_scope: 0 },
            by_source: FragmentSourceCounts { definition: 2, node_title: 1, intent: 0, scope: 0 },
        });
        total.merge(&FragmentReadout {
            fragments: 2,
            rows: 0,
            unhandled: 2,
            degraded: true,
            verdicts: FragmentVerdictCounts { noise: 0, noun: 0, out_of_scope: 0 },
            by_source: FragmentSourceCounts { definition: 1, node_title: 0, intent: 1, scope: 0 },
        });
        assert_eq!(
            total,
            FragmentReadout {
                fragments: 5,
                rows: 3,
                unhandled: 2,
                degraded: true,
                verdicts: FragmentVerdictCounts { noise: 2, noun: 1, out_of_scope: 0 },
                by_source: FragmentSourceCounts {
                    definition: 3,
                    node_title: 1,
                    intent: 1,
                    scope: 0
                },
            }
        );
    }

    /// sf19 R-a 探针（红）：两值裁决夹具 → 三值分布逐值落桶（noise 1 +
    /// noun 1，范围外 0）——读数面 v3c 噪声占比基线的数据源。
    #[test]
    fn verdict_distribution_counts_rows_by_ruling() {
        let rows = vec![
            verdict("线段", "噪声", "切词碎片"),
            verdict("内角", "名词", "构件名词无出处"),
        ];
        let counts = FragmentVerdictCounts::of_rows(&rows);
        assert_eq!(counts.noise, 1, "{counts:?}");
        assert_eq!(counts.noun, 1, "{counts:?}");
        assert_eq!(counts.out_of_scope, 0, "{counts:?}");
    }

    /// sf19 R-a 探针（红）：点名清单分源计数——跨源全行口径逐源落桶
    /// （同词双源各计一行，和 = 清单行数；与 `fragments` 的合并渲染口径
    /// 并存不互代）。
    #[test]
    fn naming_by_source_counts_rows_per_source() {
        let naming = vec![
            frag("线段", FragmentSource::Definition),
            frag("顶点", FragmentSource::NodeTitle),
            frag("方程", FragmentSource::Intent),
            frag("方程", FragmentSource::Scope),
            frag("边", FragmentSource::Scope),
        ];
        let counts = FragmentSourceCounts::of_naming(&naming);
        assert_eq!(counts.definition, 1, "{counts:?}");
        assert_eq!(counts.node_title, 1, "{counts:?}");
        assert_eq!(counts.intent, 1, "{counts:?}");
        assert_eq!(counts.scope, 2, "{counts:?}");
    }

    // ── 点名清单派生 ─────────────────────────────────────────────────────

    #[test]
    // env 全局态：ac6-2 起 derive_naming_list 读 NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT，
    // 必须与设置该 env 的 serial 测试互斥（仓库铁律：#[serial] + 守卫）。
    #[serial_test::serial]
    fn derivation_exposes_uncovered_runs_and_applies_ignores() {
        // 已知面给了「三角形/由/三/条/的」等；「线段/内角」无着落 → 点名。
        let batch = batch_with(&["由三条线段围成的图形，内角和是 180 度。"]);
        let known: Vec<String> = ["三角形", "由", "三", "条", "的", "围成", "图形", "内角和", "是", "度"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let course = CourseLexicon::default();
        let naming = derive_naming_list(&batch, &known, &course);
        assert!(
            naming.iter().any(|f| f.term.contains("线段")),
            "线段须在点名清单:{naming:?}"
        );
        assert!(
            !naming.iter().any(|f| f.term.contains("三角形")),
            "已知词覆盖处不点名:{naming:?}"
        );
        // 课程豁免：含豁免词的片段视而不见。
        let course = CourseLexicon { words: vec![], ignore: vec!["线段".into()] };
        assert!(
            !derive_naming_list(&batch, &known, &course).iter().any(|f| f.term.contains("线段")),
            "豁免片段不进清单"
        );
    }

    #[test]
    // env 全局态：derive_naming_list 读 NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT（ac6-2）。
    #[serial_test::serial]
    fn derivation_covers_mints_and_aliases_and_dedups() {
        let mut batch = batch_with(&["线段首尾相接的封闭图形。"]);
        batch.new_aliases.push(ConceptNewAlias {
            name: "折引用".into(),
            definition: "线段的另一叫法，借用别名。".into(),
            source: "s".into(),
        });
        let known: Vec<String> = ["首尾", "相接", "的", "封闭", "图形", "另一", "叫法", "借用"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let naming = derive_naming_list(&batch, &known, &CourseLexicon::default());
        assert!(
            naming.iter().any(|f| f.source == FragmentSource::Definition && f.term.contains("线段")),
            "铸名定义的缺口须点名(definition 源):{naming:?}"
        );
        assert!(
            naming.iter().any(|f| f.source == FragmentSource::Definition && f.term == "别名"),
            "别名提名的定义同样入点名域:{naming:?}"
        );
        assert_eq!(
            naming.iter().filter(|f| f.term.contains("线段")).count(),
            1,
            "同源同名片段去重保序:{naming:?}"
        );
    }

    /// 四源扩面（absorb-8 z02，learnhub #205 `collect_naming_fragments` 同构
    /// 钉）：定义 ∪ 显示名 ∪ intent ∪ scope，片段带来源标记；同源同词去重、
    /// **跨源同词保留多行**（范围外核「按词判任一边界在场行」的数据基础）；
    /// 课程豁免对全源生效。
    #[test]
    // env 全局态：derive_naming_list 读 NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT（ac6-2）。
    #[serial_test::serial]
    fn derivation_collects_four_sources_with_source_tags() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief(
                "把相同因数的连乘写成幂并指出底数与指数",
                "把连乘经验升格为记号，承接乘法",
                "只立记号与读法；不引入方程",
            )],
            mints: vec![ConceptMint {
                canonical: "正整数幂".into(),
                aliases: Vec::new(),
                definition: "一个数自乘若干次所得的积。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let known: Vec<String> = ["乘法", "记号", "读法", "形式", "学习点", "后续", "正整数", "自乘", "若干次", "所得", "一个数", "只立", "与", "承接", "升格", "把", "的", "；", "。", "并指出"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let naming = derive_naming_list(&batch, &known, &CourseLexicon::default());
        let of = |source: FragmentSource| naming.iter().filter(move |f| f.source == source);
        assert!(
            of(FragmentSource::Definition).any(|f| f.term.contains("自乘") || f.term.contains("积")),
            "提名定义源照旧收集:{naming:?}"
        );
        assert!(
            of(FragmentSource::NodeTitle).any(|f| f.term.contains("底数") || f.term.contains("指数")),
            "标题领域名词进 node_title 源(此前 allo 一直缺):{naming:?}"
        );
        assert!(
            of(FragmentSource::Intent).any(|f| f.term.contains("连乘")),
            "intent 名词进 intent 源:{naming:?}"
        );
        assert!(
            of(FragmentSource::Scope).any(|f| f.term.contains("方程")),
            "scope 排除段名词进 scope 源:{naming:?}"
        );
        assert!(
            naming.iter().all(|f| !f.term.contains("乘法")),
            "已知词豁免生效(乘法不露面):{naming:?}"
        );
    }

    /// 跨源同词保留多行：「方程」同现于 intent 与 scope 时清单两行都在——
    /// 范围外核按词判任一边界来源在场（跨源多行合法）的数据基础。
    #[test]
    // env 全局态：derive_naming_list 读 NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT（ac6-2）。
    #[serial_test::serial]
    fn same_term_across_sources_keeps_multiple_rows() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不做展开与化简，不引入方程")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let known: Vec<String> = ["列出", "数量关系", "式", "为", "后续", "建模", "备料", "不做", "展开", "化简", "不引入"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let naming = derive_naming_list(&batch, &known, &CourseLexicon::default());
        let equation_rows: Vec<&NameFragment> =
            naming.iter().filter(|f| f.term.contains("方程")).collect();
        assert_eq!(
            equation_rows.len(),
            2,
            "同词双源(int+scope)保留两行:{naming:?}"
        );
        assert!(
            equation_rows.iter().any(|f| f.source == FragmentSource::Intent)
                && equation_rows.iter().any(|f| f.source == FragmentSource::Scope),
            "两行各带自己的来源:{equation_rows:?}"
        );
        // 课程豁免对全源生效：豁免「方程」→ 双行一起消失。
        let course = CourseLexicon { words: vec![], ignore: vec!["方程".into()] };
        assert!(
            !derive_naming_list(&batch, &known, &course).iter().any(|f| f.term.contains("方程")),
            "豁免片段跨源同滤"
        );
    }

    #[test]
    fn naming_list_block_renders_numbered_list_with_source_tags_or_empty_note() {
        let empty = naming_list_block(&[]);
        assert!(empty.contains("(无:本批全部有着落)"), "{empty}");
        let block = naming_list_block(&[
            frag("方程", FragmentSource::Scope),
            frag("线段", FragmentSource::NodeTitle),
        ]);
        assert!(block.contains("【机械点名清单"), "{block}");
        assert!(block.contains("1. 方程 [scope]"), "{block}");
        assert!(block.contains("2. 线段 [node_title]"), "{block}");
    }

    // ── p01 清单瘦身（单字过滤/合并渲染/一行覆盖多源） ────────────────────

    /// 单字过滤三源 × 三态（p01 清单瘦身；真机 run-1793828585963：127 行
    /// 清单 38 行单字占 30%，全部出自声明面切片）：非 definition 源
    /// （node_title/intent/scope）的单字碎片不进清单——声明面单字几乎全是
    /// 切词残渣；definition 源保持宁滥勿缺不动（单字照收）。课程豁免
    /// （apply_ignores）位置不动，另有既有测试钉。
    #[test]
    // env 全局态：derive_naming_list 读 NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT（ac6-2）。
    #[serial_test::serial]
    fn single_char_fragments_filtered_from_declaration_sources_only() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("途", "萃", "教")],
            mints: vec![ConceptMint {
                canonical: "研磨粗细".into(),
                aliases: Vec::new(),
                definition: "粗".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = derive_naming_list(&batch, &[], &CourseLexicon::default());
        assert!(
            naming.iter().any(|f| f.source == FragmentSource::Definition && f.term == "粗"),
            "definition 源单字照收（宁滥勿缺不动）：{naming:?}"
        );
        for (term, source) in [
            ("途", FragmentSource::NodeTitle),
            ("萃", FragmentSource::Intent),
            ("教", FragmentSource::Scope),
        ] {
            assert!(
                !naming.iter().any(|f| f.source == source && f.term == term),
                "声明面源单字不进清单（{}）：{naming:?}",
                source.as_str()
            );
        }
    }

    /// 合并渲染一行多标签（p01 清单瘦身；真机病历：滤纸×3/温度计×3/途×3
    /// ——跨源重复 35 行）：同 term 跨源合并为一行、来源标签按首现行序并
    /// 列；清单行数 = unique 词数（读数 fragments 口径同步改合并后行数）。
    #[test]
    fn naming_list_block_merges_cross_source_rows_into_one_tagged_line() {
        let naming = vec![
            frag("滤纸", FragmentSource::Definition),
            frag("滤杯", FragmentSource::Definition),
            frag("滤纸", FragmentSource::Intent),
            frag("滤纸", FragmentSource::Scope),
        ];
        let block = naming_list_block(&naming);
        assert!(block.contains("1. 滤纸 [definition][intent][scope]"), "{block}");
        assert!(block.contains("2. 滤杯 [definition]"), "{block}");
        assert_eq!(block.matches("滤纸").count(), 1, "同词只渲染一行：{block}");
        assert_eq!(merged_row_count(&naming), 2, "合并后行数 = unique 词数");
    }

    /// 一行覆盖多源（p01 清单瘦身；真机：127 行响应对 92 unique terms 全过
    /// 核——`relates` 多对一匹配本就合法）：核验面保留跨源全行不动，同词
    /// 一条裁决行覆盖它的全部来源行——零 unhandled。
    /// `validate_fragments` / `check_out_of_scope_row` 零改动即得此语义。
    #[test]
    fn one_noise_verdict_row_covers_all_cross_source_rows() {
        let naming = vec![
            frag("滤纸", FragmentSource::Definition),
            frag("滤纸", FragmentSource::Intent),
            frag("滤纸", FragmentSource::Scope),
            frag("温度计", FragmentSource::NodeTitle),
            frag("温度计", FragmentSource::Scope),
        ];
        let verdicts = vec![
            verdict("滤纸", "噪声", "本节点 teaches 手冲器具功能覆盖"),
            verdict("温度计", "噪声", "本节点 teaches 水温测量覆盖"),
        ];
        assert_eq!(
            validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()),
            Ok(vec![]),
            "同词一行裁决覆盖全部来源行"
        );
    }

    /// 叠加收缩形状钉（p01 票 B 末条「92→60 级收缩形状断言」；真机
    /// run-1793828585963 机制等价物：127 行清单 → 合并后 60 行）：合成
    /// batch 同时含跨源同词多源 + 声明面单字碎片 + definition 单字，断言
    /// derive+合并渲染后的行数 = unique terms 数（声明面单字剔除后）——
    /// 「单字过滤（raw 层收缩）+ 同词合并（渲染层收缩）」两刀叠加的钉。
    #[test]
    // env 全局态：derive_naming_list 读 NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT（ac6-2）。
    // 真机病历：并行调度下与 on 臂回放测试叠跑曾被 env 残留翻成压缩臂（换算
    // 被粘连表掩码 → 5 行 ≠ 6 行）——序列化后两臂互斥。
    #[serial_test::serial]
    fn derived_list_merged_row_count_equals_unique_terms() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("波动率蜡算", "蜡算、熵", "蜡算、")],
            mints: vec![
                ConceptMint {
                    canonical: "蜡算".into(),
                    aliases: Vec::new(),
                    definition: "蜡算是波动率的换算".into(),
                    source: None,
                },
                ConceptMint {
                    canonical: "熵".into(),
                    aliases: Vec::new(),
                    definition: "熵：波动率".into(),
                    source: None,
                },
            ],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let known: Vec<String> = ["波动率".to_owned()].into_iter().collect();
        let naming = derive_naming_list(&batch, &known, &CourseLexicon::default());
        // raw 行（跨源同词多行保留 + definition 单字照收）= 6：
        //   蜡算×{definition,node_title,intent,scope} + 换算×definition
        //   + 熵×definition。声明面单字（intent 的「熵」）已剔除——无 p01
        //   单字过滤时这里该是 7 行；「熵」只剩 definition 一行（宁滥勿缺
        //   单字照收的半边）。
        assert_eq!(naming.len(), 6, "raw 行 = 跨源多行 + definition 单字：{naming:?}");
        let unique_terms: std::collections::BTreeSet<&str> =
            naming.iter().map(|f| f.term.as_str()).collect();
        assert_eq!(unique_terms.len(), 3, "unique terms = 蜡算/换算/熵：{naming:?}");
        // 合并渲染行数 == unique terms 数（读数口径 = 模型实际裁决负担；
        // 真机 92 unique/60 行的收缩在同机制下复现）。
        assert_eq!(
            merged_row_count(&naming),
            unique_terms.len(),
            "合并后行数 = unique terms 数（92→60 级收缩的合成钉）：{naming:?}"
        );
        // 渲染面同形：清单正文恰 3 行编号行。
        let block = naming_list_block(&naming);
        assert!(block.contains("1. "), "{block}");
        assert!(!block.contains("4. "), "清单正文恰 3 行：{block}");
    }

    // ── 「范围外」三件机械核（learnhub 20f1dcf 最终语义移植） ────────────

    /// 病历形态钉（learnhub `out_of_scope_multi_source_term_accepts_any_
    /// boundary_citation` 移植）：同词双源（intent「为后续方程建模备料」+
    /// scope「不引入方程」），裁决行报 scope 判范围外 = 合法放行——钉死
    /// 「行报与机械首行一致」单行硬比回归；引 intent 同样合法（任一边界
    /// 来源即可）。
    #[test]
    fn out_of_scope_multi_source_term_accepts_any_boundary_citation() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不做展开与化简，不引入方程")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![
            frag("方程", FragmentSource::Intent),
            frag("方程", FragmentSource::Scope),
        ];
        // 引 scope（机械首行是 intent——单行硬比会核伪的形态）。
        let verdicts = vec![verdict_with_source("方程", "范围外", "scope", "scope 原文「不引入方程」")];
        assert_eq!(
            validate_fragments(&verdicts, true, &[], &naming, &batch),
            Ok(vec![]),
            "跨源引用 scope 合法放行"
        );
        // 引 intent 同样合法。
        let verdicts = vec![verdict_with_source("方程", "范围外", "intent", "intent 原文「为后续方程建模备料」")];
        assert_eq!(validate_fragments(&verdicts, true, &[], &naming, &batch), Ok(vec![]));
    }

    /// 词仅在 title/definition、机械清单无边界在场行时谎报 scope 判范围外
    /// = 拒（learnhub `title_fragment_claiming_scope_out_of_scope_is_rejected_
    /// by_machine_check` 移植）：即便 term 逐字命中 scope 原文也拒——正向
    /// 用词不构成边界声明，堵借逐字命中逃逸的洞。
    #[test]
    fn title_fragment_claiming_scope_out_of_scope_is_rejected() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("指出底数与指数", "把乘方记号接到连乘经验上", "不教底数与指数的推广")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        // 机械来源 = node_title（无 intent/scope 在场行）；行谎报 scope 且
        // term 逐字命中 scope 文本——仍拒。
        let naming = vec![frag("底数与指数", FragmentSource::NodeTitle)];
        let verdicts = vec![verdict_with_source("底数与指数", "范围外", "scope", "范围里有这句")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("没有 intent/scope 来源的机械在场行"), "{error}");
    }

    /// term 未逐字命中对应字段原文 = 拒（有边界在场行、行报边界来源，但
    /// scope 原文里没写过这个词——「没写过的边界不成立」）。
    #[test]
    fn out_of_scope_term_not_verbatim_in_field_text_is_rejected() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("学代数式", "为后续方程建模备料", "不做展开与化简")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![frag("积分", FragmentSource::Scope)];
        let verdicts = vec![verdict_with_source("积分", "范围外", "scope", "scope 里说不教积分")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("未逐字命中"), "{error}");
    }

    /// 行报非边界来源（definition）判范围外 = 拒（learnhub
    /// `out_of_scope_non_boundary_citation_is_rejected` 移植；机械清单有
    /// 边界在场行也救不了——边界声明只住 intent/scope）。
    #[test]
    fn out_of_scope_non_boundary_citation_is_rejected() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不引入方程")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![
            frag("方程", FragmentSource::Intent),
            frag("方程", FragmentSource::Scope),
            frag("方程", FragmentSource::Definition),
        ];
        let verdicts = vec![verdict_with_source("方程", "范围外", "definition", "定义里提过方程")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("非 intent/scope"), "{error}");
    }

    /// 范围外行缺 source 来源标记 = 拒（serde default 容旧行 ≠ 核验放行）。
    #[test]
    fn out_of_scope_row_without_source_is_rejected() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不引入方程")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![frag("方程", FragmentSource::Scope)];
        let verdicts = vec![verdict("方程", "范围外", "没带来源标记")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("缺 source"), "{error}");
    }

    // ── 正向快路（rs3，learnhub #213 ①B 逐字平移）+ #218 未来提及边界 ─────

    /// 教出名集测试批：节点 teaches「乘方」＋铸名「乘方」——两源同入本批
    /// 教出名集（teaches 概念名 ∪ 新提名名）。
    fn batch_with_taught_names() -> ProposedBatch {
        let mut node = node_with_brief(
            "把连乘写成乘方记号",
            "由连乘经验引出乘方，本批教出乘方",
            "教乘方记号与读法",
        );
        node.teaches = vec![ConceptRefInput { name: "乘方".into(), tier: ConceptTier::Know }];
        ProposedBatch {
            nodes: vec![node],
            mints: vec![ConceptMint {
                canonical: "乘方".into(),
                aliases: Vec::new(),
                definition: "相同因数连乘的记号。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        }
    }

    /// 快路命中臂①（learnhub `positive_mention_of_batch_nomination_passes_
    /// via_fast_path` 同构）：intent 正向教学声明提及本批教出名判范围外 →
    /// 无条件放行——出处机械可证，不赖 intent/scope 机械在场行。点名清单
    /// 只有显示名来源行（正向用词不构成边界声明）——无边界在场行，原三
    /// 条件第一件即拒的形态；快路以教出名集放行。行报 source 缺席（容旧
    /// 形态）同样经快路放行（无条件性）。
    #[test]
    fn positive_mention_of_batch_taught_name_passes_via_fastpath() {
        let batch = batch_with_taught_names();
        let naming = vec![frag("乘方", FragmentSource::NodeTitle)];
        let verdicts = vec![verdict_with_source("乘方", "范围外", "intent", "正向教学声明，本批教出")];
        assert_eq!(
            validate_fragments(&verdicts, true, &[], &naming, &batch),
            Ok(vec![]),
            "快路命中：教出名集内放行，三条件不满足也放行"
        );
        let legacy = vec![verdict("乘方", "范围外", "正向声明，本批教出（无来源标记）")];
        assert_eq!(
            validate_fragments(&legacy, true, &[], &naming, &batch),
            Ok(vec![]),
            "快路无条件：source 缺席同样放行"
        );
    }

    /// 快路只收紧臂②：教出名集外的正向词判范围外——快路不救，三条件不
    /// 满足（term 未逐字命中对应字段原文）照旧拒（结论不可用走重试）。
    #[test]
    fn positive_word_outside_taught_set_still_needs_three_conditions() {
        let batch = batch_with_taught_names();
        let naming = vec![frag("对数", FragmentSource::Intent)];
        let verdicts = vec![verdict_with_source("对数", "范围外", "intent", "正向提过对数")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("未逐字命中"), "{error}");
    }

    /// 快路逃逸臂③：越界词（不在教出名集）借「scope 原文写过 + 行报 scope」
    /// 试图借快路逃逸——快路不中（词不在教出名集），三条件第一件即拒
    /// （机械清单无边界在场行）——仍拒，维持「名词→打回」方向。
    #[test]
    fn out_of_bounds_word_cannot_escape_via_fastpath() {
        let mut node = node_with_brief("认识对数记号", "由乘方逆引入对数", "不教对数记号的推广");
        node.teaches = vec![ConceptRefInput { name: "乘方".into(), tier: ConceptTier::Know }];
        let batch = ProposedBatch {
            nodes: vec![node],
            mints: vec![ConceptMint {
                canonical: "乘方".into(),
                aliases: Vec::new(),
                definition: "相同因数连乘的记号。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        };
        // 机械来源 = node_title（无 intent/scope 在场行）；行谎报 scope 且
        // scope 文本确写过该词——快路不中，在场行核仍拒。
        let naming = vec![frag("对数记号", FragmentSource::NodeTitle)];
        let verdicts = vec![verdict_with_source("对数记号", "范围外", "scope", "scope 里划过该边界")];
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("没有 intent/scope 来源的机械在场行"), "{error}");
    }

    /// #218 未来提及边界两臂之一：路线图提及（「为后续方程建模备料」）判
    /// **噪声**放行——学习点角色声明不作范围外（正向的后续提及同样不是
    /// 「范围外」）。
    #[test]
    fn roadmap_mention_is_judged_noise_not_out_of_scope() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief("列出数量关系式", "为后续方程建模备料", "不做展开与化简")],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![frag("方程", FragmentSource::Intent)];
        let verdicts = vec![verdict("方程", "噪声", "路线图提及——学习点角色声明，非本点前提")];
        assert_eq!(
            validate_fragments(&verdicts, true, &[], &naming, &batch),
            Ok(vec![]),
            "路线图提及判噪声放行，不作范围外"
        );
    }

    /// #218 未来提及边界两臂之二：核心概念借句声明本课角色（「概率的每一次
    /// 计算…」）按**名词**处置——判名词必须打回且 problems 指名；判名词却
    /// 放行 = 自相矛盾（与一般名词同缝机械核）。
    #[test]
    fn core_concept_role_declaration_judged_noun_needs_reject_with_naming() {
        let batch = ProposedBatch {
            nodes: vec![node_with_brief(
                "体会随机性",
                "概率的每一次计算都依赖样本空间的刻画",
                "只做定性体会",
            )],
            mints: Vec::new(),
            new_aliases: Vec::new(),
            note: String::new(),
        };
        let naming = vec![frag("概率", FragmentSource::Intent)];
        let verdicts = vec![verdict("概率", "名词", "本课目标线核心概念借句声明本课角色，查无出处")];
        let problems = vec![problem("登记表外名词「概率」查无出处，打回")];
        assert_eq!(
            validate_fragments(&verdicts, false, &problems, &naming, &batch),
            Ok(vec![]),
            "本课角色声明判名词 + 打回指名 = 合法"
        );
        let error = validate_fragments(&verdicts, true, &[], &naming, &batch).unwrap_err();
        assert!(error.contains("判「名词」却放行"), "{error}");
    }

    // ── rs6 指名等价类 + 治理行消解（11-23 真机病历回放） ────────────────

    /// call2 真机 problems（observation/learning-live/2026-11-23/calls.jsonl
    /// #2 逐字誊录）：problems[0] 指名内核名词「临界区」（全文不含五字
    /// 「识别临界区」）——等价类两臂的共同夹具。
    fn call2_problems() -> Vec<ReviewProblem> {
        vec![ReviewProblem {
            node: "互斥锁：识别临界区并以独占锁消除竞态".into(),
            field: "teaches".into(),
            issue: "「临界区」在互斥锁铸名定义及本节点内容中均被实际依赖，但已教账、本节点teaches、assumes均无此词；同批兄弟节点不供给，也不能作为课程内常识放行。".into(),
            advice: "将「临界区」加入本节点 teaches（与互斥锁一并自教），使定义中的该词有自教出处；或改写铸名定义与 scope，用已教的共享状态/执行单元描述同一段访问代码以绕开该名词。".into(),
        }]
    }

    /// call2 回包 fragments 数组的临界区族逐字誊录（term/verdict/source/note
    /// 与数组顺序全保真——「临界区」名词行（数组位 7）在「识别临界区」噪声
    /// 行（数组位 71）之前：旧 `find` 按数组顺序取首条 relates 行的病历触发序）。
    fn call2_family_verdicts() -> Vec<FragmentVerdict> {
        vec![
            verdict_with_source("进入临界区前", "噪声", "definition", "短语碎片，名词成分临界区已单列裁决。"),
            verdict_with_source("须持", "噪声", "definition", "虚词/切词残留。"),
            verdict_with_source("独占", "噪声", "definition", "形容词，非独立概念。"),
            verdict_with_source(
                "临界区",
                "名词",
                "definition",
                "领域名词，已教账/本节点teaches/assumes均无出处；scope中的教学声明不算teaches供给。",
            ),
            verdict_with_source("识别临界区", "噪声", "node_title", "标题动宾短语；临界区已单列裁决为名词。"),
            verdict_with_source("读写划成临界区", "噪声", "scope", "教学内容短语；临界区已单列裁决。"),
        ]
    }

    /// golden ①（R-d ①病历回放）：11-23 真机 call2（393s 误伤调用）——
    /// verdict=reject、problems 指名内核名词「临界区」、「识别临界区」判噪声，
    /// 两级裁决语义自洽。旧机器读法：`find` 首条 relates 行把「识别临界区」
    /// 读成「临界区」名词行的裁决，指名核又要求五字逐字命中 → Err 整份作废
    /// （烧 393s + 97s 死因重试实质原样重发）。机械点名清单 = 真机 97 行
    /// 清单的临界区族 + 两条无关噪声行（行序保真：「临界区」清单行 8 在
    /// 「识别临界区」清单行 72 之前——触发条件）。新读法（精确行优先 +
    /// 指名等价类）下校验通过：reject 方向不变，不再作废。
    #[test]
    fn call2_critical_section_family_replay_accepts_reject() {
        let naming = vec![
            frag("进入临界区前", FragmentSource::Definition), // 清单行 2
            frag("须持", FragmentSource::Definition),         // 清单行 3
            frag("独占", FragmentSource::Definition),         // 清单行 4
            frag("临界区", FragmentSource::Definition),       // 清单行 8
            frag("识别临界区", FragmentSource::NodeTitle),    // 清单行 72
            frag("读写划成临界区", FragmentSource::Scope),    // 清单行 85
        ];
        // 族内无「范围外」行：batch 不进核（只喂范围外三件核与教出名集）。
        let unhandled = validate_fragments(
            &call2_family_verdicts(),
            false, // verdict = reject（真机回包）
            &call2_problems(),
            &naming,
            &ProposedBatch::default(),
        )
        .expect("实质正确的 reject 不被机器读法作废");
        assert!(unhandled.is_empty(), "族内每行都有显式裁决：{unhandled:?}");
    }

    /// golden 等价类臂（R-a）：片段「识别临界区」无逐字裁决行、消解到治理
    /// 名词行「临界区」（relates 兜底），problems 指名内核名词「临界区」——
    /// 旧逐字核把实质指名核伪（Err）；等价类 {片段 term} ∪ 治理名词行 term
    /// 任一命中 = 已指名，不作废（等价类独立于精确行消解的根治面）。
    #[test]
    fn governance_noun_row_term_satisfies_naming_check_for_related_fragment() {
        let naming = vec![frag("识别临界区", FragmentSource::NodeTitle)];
        let verdicts = vec![verdict(
            "临界区",
            "名词",
            "领域名词，已教账/本节点teaches/assumes均无出处；scope中的教学声明不算teaches供给。",
        )];
        assert_eq!(
            validate_fragments(&verdicts, false, &call2_problems(), &naming, &ProposedBatch::default()),
            Ok(vec![]),
            "problems 指名词行 term = 等价类命中"
        );
    }

    /// 对照臂②（R-d ②）：call2 形态 + pass=true——判名词却签字放行仍自相
    /// 矛盾，等价类不开这扇门（pass=true 第一臂分毫不动）。
    #[test]
    fn noun_verdict_with_pass_still_contradictory_in_call2_shape() {
        let naming = vec![frag("识别临界区", FragmentSource::NodeTitle)];
        let verdicts = vec![verdict("临界区", "名词", "领域名词，查无出处")];
        let error =
            validate_fragments(&verdicts, true, &[], &naming, &ProposedBatch::default()).unwrap_err();
        assert!(error.contains("判「名词」却放行"), "{error}");
    }

    /// 对照臂③（R-d ③）：problems 与闭包（{片段 term} ∪ 治理名词行 term）
    /// 全无 relate——真未指名仍 Err，等价类不放行静默缺口（方向守恒）。
    #[test]
    fn noun_verdict_with_problems_outside_closure_still_contradictory() {
        let naming = vec![frag("识别临界区", FragmentSource::NodeTitle)];
        let verdicts = vec![verdict("临界区", "名词", "领域名词，查无出处")];
        let problems = vec![problem("别的节点难度不实")];
        let error = validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default())
            .unwrap_err();
        assert!(error.contains("未在 problems 指名"), "{error}");
    }

    // ── sf19 R-b 名词臂覆盖核放宽（上游 #234 裁决 2） ─────────────────────

    /// 正例（sf19 R-b 探针，红）：片段「射线张开」判名词、problems 只逐字
    /// 指名清单里更短的「射线」——互含（射线张开 ⊃ 射线）= 被指名的清单
    /// 片段覆盖长片段。旧读法：problems 既不含「射线张开」、裁决行 term 也
    /// 是「射线张开」本身 → 指名核逐字核伪，实质已指名的 reject 被整份
    /// 打回（ Err）。放宽后：与任一已被指名的清单片段互含即算指名。
    #[test]
    fn named_shorter_fragment_covers_related_noun_fragment() {
        let naming = vec![
            frag("射线", FragmentSource::Definition),
            frag("射线张开", FragmentSource::Definition),
        ];
        let verdicts = vec![
            verdict("射线", "名词", "像样领域名词，查无出处"),
            verdict("射线张开", "名词", "像样领域名词，查无出处"),
        ];
        let problems = vec![problem("缺口名词「射线」查无出处，打回")];
        assert_eq!(
            validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default()),
            Ok(vec![]),
            "「射线」已被指名，互含的长片段「射线张开」不再重复打回"
        );
    }

    /// 护栏①（sf19 R-b 反例，恒红行为钉）：部分重叠不算互含——「张开角」
    /// 与「射线张开」只共享「张开」，双向都不包含（relates 均假），problems
    /// 指名「张开角」不覆盖「射线张开」。放宽停在子串互含，不降到字符交叠。
    #[test]
    fn partial_overlap_without_containment_does_not_cover() {
        let naming = vec![
            frag("张开角", FragmentSource::Definition),
            frag("射线张开", FragmentSource::Definition),
        ];
        let verdicts = vec![
            verdict("张开角", "名词", "像样领域名词，查无出处"),
            verdict("射线张开", "名词", "像样领域名词，查无出处"),
        ];
        let problems = vec![problem("缺口名词「张开角」查无出处，打回")];
        let error = validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default())
            .unwrap_err();
        assert!(error.contains("射线张开"), "{error}");
    }

    /// 护栏②（sf19 R-b 反例，恒红行为钉）：独立点名的「内角和」不覆盖无
    /// 互含关系的「边」——problems 指名 A 片段 ≠ 指名 B 片段（互不含则互
    /// 不覆盖）。
    #[test]
    fn independent_named_fragment_is_not_covered_by_unrelated_naming() {
        let naming = vec![
            frag("边", FragmentSource::Definition),
            frag("内角和", FragmentSource::Definition),
        ];
        let verdicts = vec![
            verdict("边", "名词", "像样领域名词，查无出处"),
            verdict("内角和", "名词", "像样领域名词，查无出处"),
        ];
        let problems = vec![problem("缺口名词「内角和」查无出处，打回")];
        let error = validate_fragments(&verdicts, false, &problems, &naming, &ProposedBatch::default())
            .unwrap_err();
        assert!(error.contains("「边」"), "{error}");
    }

    /// 护栏③（sf19 R-b 反例，恒红行为钉）：pass 臂分毫不动——互含覆盖只
    /// 放宽「reject 且已指名」的机器读法，判名词却签字放行（pass=true）仍
    /// 自相矛盾（方向守恒）。
    #[test]
    fn named_fragment_coverage_does_not_open_the_pass_arm() {
        let naming = vec![
            frag("射线张开", FragmentSource::Definition),
            frag("射线", FragmentSource::Definition),
        ];
        let verdicts = vec![verdict("射线张开", "名词", "像样领域名词，查无出处")];
        let problems = vec![problem("缺口名词「射线」查无出处，打回")];
        let error = validate_fragments(&verdicts, true, &problems, &naming, &ProposedBatch::default())
            .unwrap_err();
        assert!(error.contains("判「名词」却放行"), "{error}");
    }

    // ── ac6-2 真实评审点名清单回放夹具（零 LLM，红测试先行）────────────────

    const AC6_FIXTURE_BASELINE: &str = include_str!("fixtures/ac6-replay-baseline.json");
    const AC6_FIXTURE_A2: &str = include_str!("fixtures/ac6-replay-a2.json");
    const AC6_FIXTURE_A3: &str = include_str!("fixtures/ac6-replay-a3.json");

    #[derive(Debug, Deserialize)]
    struct Ac6RenderedRow {
        term: String,
        sources: Vec<String>,
    }

    #[derive(Debug, Deserialize)]
    struct Ac6ReplayFixture {
        arm: String,
        context_words: Vec<String>,
        registry_names: Vec<String>,
        batch: ProposedBatch,
        archived_merged_terms: Vec<String>,
        #[serde(default)]
        archived_rendered_rows: Vec<Ac6RenderedRow>,
        archived_row_count: usize,
        known_dirty_fragments: Vec<String>,
    }

    impl Ac6ReplayFixture {
        fn load(raw: &str) -> Self {
            serde_json::from_str(raw).expect("ac6-2 回放夹具 JSON 应合法")
        }

        /// 与生产 `LearningService::derive_naming_list` 同源组装 known 集：
        /// `lexicon::base.yaml` ∪ `registry_names` ∪ 本批铸名/别名 ∪ `context_words`。
        fn known_words(&self) -> Vec<String> {
            let base = lexicon::parse_base().expect("base.yaml 应可解析");
            let mut known = lexicon::grounded_words(&base, &CourseLexicon::default());
            known.extend(self.registry_names.iter().cloned());
            for mint in &self.batch.mints {
                known.push(mint.canonical.trim().to_lowercase());
                for alias in &mint.aliases {
                    let alias = alias.trim();
                    if !alias.is_empty() {
                        known.push(alias.to_lowercase());
                    }
                }
            }
            for alias in &self.batch.new_aliases {
                let name = alias.name.trim();
                if !name.is_empty() {
                    known.push(name.to_lowercase());
                }
            }
            known.extend(self.context_words.iter().cloned());
            known
        }
    }

    /// ac6-2 基线钉（off 臂 + 缺省未设臂）：三份真实归档夹具（基线 130 行、
    /// A2 84 行、A3 136 行）经 `derive_naming_list` 派生后与归档渲染清单逐行
    /// 逐序相等（A2/A3 连来源标签亦逐项相等），且已知跨词脏片（「流动压算出」
    /// 「辨认纹影图中」等）在 off 臂如实在列。
    #[test]
    #[serial_test::serial]
    fn ac6_replay_off_arm_pins_exact_archived_fragment_lists_and_known_dirty_fragments() {
        for switch_val in [None, Some("off")] {
            let _guard = crate::switch_env_guard(
                crate::switches::REVIEW_FRAGMENT_COMPACT_SWITCH_ENV,
                switch_val,
            );
            for (raw, expected_count) in [
                (AC6_FIXTURE_BASELINE, 130usize),
                (AC6_FIXTURE_A2, 84usize),
                (AC6_FIXTURE_A3, 136usize),
            ] {
                let fixture = Ac6ReplayFixture::load(raw);
                let known = fixture.known_words();
                let naming = derive_naming_list(&fixture.batch, &known, &CourseLexicon::default());
                let terms: Vec<String> =
                    merged_unique_terms(&naming).into_iter().map(str::to_owned).collect();
                assert_eq!(
                    terms.len(),
                    expected_count,
                    "{} ({switch_val:?}): 合并行数应等于归档值",
                    fixture.arm
                );
                assert_eq!(
                    fixture.archived_row_count, expected_count,
                    "{}: fixture archived_row_count",
                    fixture.arm
                );
                assert_eq!(
                    terms, fixture.archived_merged_terms,
                    "{} ({switch_val:?}): 派生清单应与归档逐字逐序一致",
                    fixture.arm
                );
                if !fixture.archived_rendered_rows.is_empty() {
                    let rendered: Vec<(String, Vec<String>)> = merged_naming_rows(&naming)
                        .into_iter()
                        .map(|(t, srcs)| {
                            (
                                t.to_owned(),
                                srcs.into_iter().map(|s| s.as_str().to_owned()).collect(),
                            )
                        })
                        .collect();
                    let archived: Vec<(String, Vec<String>)> = fixture
                        .archived_rendered_rows
                        .iter()
                        .map(|r| (r.term.clone(), r.sources.clone()))
                        .collect();
                    assert_eq!(
                        rendered, archived,
                        "{} ({switch_val:?}): 来源标签应与归档逐字一致",
                        fixture.arm
                    );
                }
                for dirty in &fixture.known_dirty_fragments {
                    assert!(
                        terms.iter().any(|t| t == dirty),
                        "{} ({switch_val:?}): 已知脏片「{dirty}」应在基线/off 臂在场",
                        fixture.arm
                    );
                }
            }
        }
    }

    /// ac6-2 目标钉（on 臂，`NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT=on`）：
    /// ①三份夹具的已知跨词脏片全部归零（「流动压算出」「辨认纹影图中」等
    /// 彻底消失，且内核真词「来流动压」「纹影图」干净露出）；
    /// ②每份夹具人工挑选的 20 个真实领域术语（共 60 个）零丢失；
    /// ③合并行数较基线严格压缩（具体压缩读数与压缩比写入断言注释）。
    #[test]
    #[serial_test::serial]
    fn ac6_replay_on_arm_eliminates_dirty_fragments_preserves_curated_terms_and_compresses() {
        let _guard = crate::switch_env_guard(
            crate::switches::REVIEW_FRAGMENT_COMPACT_SWITCH_ENV,
            Some("on"),
        );

        let cases: &[(&str, &[&str], &[&str], &[&str], usize)] = &[
            (
                AC6_FIXTURE_BASELINE,
                // 20 个真实领域术语（基线零基础 SWBLI 批未掩码真词，零丢失）
                &[
                    "滑移",
                    "微弱压强扰动",
                    "介质压缩性",
                    "惯性",
                    "理想气体",
                    "绝热",
                    "密度",
                    "温度",
                    "比热比",
                    "静压",
                    "位移厚度",
                    "分离判据",
                    "层流",
                    "湍流",
                    "逆压梯度",
                    "马赫数",
                    "激波",
                    "膨胀波",
                    "滞止",
                    "压力敏感漆",
                ],
                // 必须干净露出的内核词（旧版被脏切/剥「来」切毁）
                &["来流动压", "来流静压", "来流", "测压孔", "转捩判据", "风洞"],
                // 已知必须消失的跨词脏片
                &[
                    "流动压算出",
                    "流动压构成",
                    "比决定",
                    "缺少明确参",
                    "教层流",
                    "教马赫数",
                    "教转捩判据",
                    "教测压孔",
                    "做风洞",
                    "壁面压强折算成",
                    "压缩性修",
                ],
                130,
            ),
            (
                AC6_FIXTURE_A2,
                // 20 个真实领域术语（A2 本科 SWBLI 批未掩码真词，零丢失）
                &[
                    "气体压力",
                    "密度",
                    "温度",
                    "流速",
                    "分布曲线",
                    "壁面静压",
                    "激波",
                    "理想气体微观模型",
                    "总压总温",
                    "马赫锥",
                    "位移厚度",
                    "动量厚度",
                    "分离判据",
                    "湍流剖面模型",
                    "纹影图",
                    "密度梯度带",
                    "剪切层",
                    "纹影光路搭建",
                    "压力峰值",
                    "激波强度",
                ],
                &["纹影图", "纹影图像", "分离点", "压力平台成因", "定量密度反演"],
                &[
                    "辨认纹影图中",
                    "根据纹影图像灰度变化辨认流场中密度梯度带",
                    "教位移厚度",
                    "教纹影光路搭建",
                    "教压力平台成因",
                    "教理想气体微观模型",
                    "判分离点",
                    "断分离",
                    "分离判据提供",
                    "温度换算成密度",
                    "流速比当",
                ],
                84,
            ),
            (
                AC6_FIXTURE_A3,
                // 20 个真实领域术语（A3 研究生 SWBLI 批未掩码真词，零丢失）
                &[
                    "壁面",
                    "近壁速度梯度",
                    "黏性系数",
                    "应力",
                    "速度剖面",
                    "光线",
                    "密度梯度",
                    "壁面静压",
                    "氧分压",
                    "分离泡",
                    "逆压梯度",
                    // 「判据量」:声明面「判据量指定」目标里的复合真词——「判」前缀
                    // 剥除必须被 guard 挡住(回归钉:曾被剁成「据量」,真词丢失)。
                    "判据量",
                    "激波跃变",
                    "剪切层",
                    "亮度阶跃",
                    "刀口调焦",
                    "测点布置",
                    "采样率",
                    "激波振荡",
                    "壁面热流峰值",
                    "压力脉动幅值",
                ],
                &["频谱", "标定", "主频", "分离区长度", "涂层配方", "喷涂工艺", "谱分析"],
                &[
                    "黏性系数共同决定",
                    "开始脱离壁面",
                    "壁面数据上定位分离",
                    "密度梯度区发生偏折",
                    "教分离泡",
                    "教逆压梯度",
                    "教光路搭建",
                    "教传感器标定",
                    "教涂层配方",
                    "做谱分析",
                    "采样率选",
                    "评估副",
                    "流场密度梯度显",
                    "实验流动显",
                    "张流动显",
                    // 「判据量」被「判」前缀剥除剁出的真词残腿(回归钉)。
                    "据量",
                ],
                136,
            ),
        ];

        for (raw, curated_terms, clean_cores, forbidden_dirty, baseline_count) in cases {
            let fixture = Ac6ReplayFixture::load(raw);
            let known = fixture.known_words();
            let naming = derive_naming_list(&fixture.batch, &known, &CourseLexicon::default());
            let terms: Vec<String> =
                merged_unique_terms(&naming).into_iter().map(str::to_owned).collect();

            for dirty in *forbidden_dirty {
                assert!(
                    !terms.iter().any(|t| t == dirty),
                    "{}: on 臂不得再产出跨词脏片「{dirty}」; 全部片段={terms:?}",
                    fixture.arm
                );
            }
            for dirty in &fixture.known_dirty_fragments {
                assert!(
                    !terms.iter().any(|t| t == dirty),
                    "{}: on 臂不得再产出夹具脏片「{dirty}」",
                    fixture.arm
                );
            }
            for term in *curated_terms {
                assert!(
                    terms.iter().any(|f| f == term || f.contains(term)),
                    "{}: 真术语「{term}」在 on 臂丢失! 全部片段={terms:?}",
                    fixture.arm
                );
            }
            for core in *clean_cores {
                assert!(
                    terms.iter().any(|f| f == core || f.contains(core)),
                    "{}: 内核词「{core}」在 on 臂应干净露出! 全部片段={terms:?}",
                    fixture.arm
                );
            }
            println!(
                "AC6_FRAGMENTS arm={} off={} on={} ratio=-{:.1}% terms={:?}",
                fixture.arm,
                baseline_count,
                terms.len(),
                100.0 * (*baseline_count as f64 - terms.len() as f64) / (*baseline_count as f64),
                terms
            );
            assert!(
                terms.len() < *baseline_count,
                "{}: on 臂碎片数 {} 应严格低于基线 {}",
                fixture.arm,
                terms.len(),
                baseline_count
            );
        }
    }
}
