//! 范围越界词面核对（absorb-8 z03，learnhub #205 裁决 Q1=b 域中立移植；
//! sq2 双面收口升级）：「教学范围」声明里「不教/不展开/不单独/留待/归后续」
//! 类边界表述后的名词串，机械提取后按**双粒度**（词干集/整词集，见
//! [`ExcludedTerms`]）扫三个面：
//!
//! - **正文面**（节标题与正文文本）：命中 = `scope_boundary_hit`，sq2 起
//!   升 **danger**（未豁免的功能性提及正是超纲题的判死弹药——票面倾向
//!   落地；否定性提及豁免保留，合法边界句不受伤）。
//! - **题面面**（题干 + 全部选项，[`activity_boundary_hits`]）：命中 =
//!   `activity_scope_boundary_hit` **danger**——scope 声明点名的概念不得
//!   成为任何题的考点轴（「正文提及 ≠ 可考」）；题面**零豁免**（R-c：
//!   题面无「写边界」的合法场景）。
//! - **改写面重扫**（[`rescan_body_messages`]）：落库后对被改节重跑一次
//!   （零 LLM），命中 → warning + tracing 留痕，不阻断用户操作。
//!
//! 另带正文半禁令 1 的跨节点承诺词表（[`cross_node_promise_hits`]，warning
//! 报告面）。「不该无痕地生成」由修复轮与人判读 findings 兜底。
//!
//! - **零 LLM 零新调用**：纯词面机械核对；深层语义越界不设机制面——换说法
//!   的语义越界归真机走查（learnhub Q1=b 裁决同律 + sq2 R-d 同律）。
//! - **范围外点名 ≠ 引用**（正文面）：正文对范围外名词的**否定性提及**
//!   （「本课不教积分」类边界说明，小结/引入处诚实写边界）豁免不报——
//!   骨架行「教学范围」行尾注（范围外内容不教，越界点名不构成引用）是
//!   写作面配对条款。题面面不适用（R-c 收窄）。
//! - **匹配粒度适用界（sq2 R-b）**：整词子串拦不住同根变体（「回收细节」
//!   拦不住「回收路径/回收机制」）；词干匹配须有适用界——**头名词域整体
//!   未立名**（已知概念名单零命中，如「回收」）才词干匹配；头名词已立名/
//!   已教（如「引用」合法使用、只排除「语法」形态）退回整词匹配，防
//!   「引用语法→引用」误伤正文合法句「返回指向该对象的引用」。名单由
//!   调用方喂（audit 喂 graph.known_names，改写面喂 course_known_names）。
//! - **限定排除的并列分布（ac9）**：「不教 A 与 B 的 Q」的尾部限定语对每
//!   个并列项都成立（GLOSSARY 限定排除条款「不得只算在最后一个头上」）——
//!   连词（与/和/及）两项时代码把限定语回填左项（`A的Q`、`B的Q`），关系
//!   型「A 与 B 之分」整串不拆；**不再拦裸词，不新增任何拦截面**（grill
//!   Q1 裁决：不选配对共现与定量感知启发式）。适用界 Q2：`、` 列表、
//!   `或`/`/` 析取、三项以上保持现状（`、` 吞限定语缺陷归 ac11）。
//! - **finding 附命中行摘录（ac9 Q3）**：正文面命中与题面命中各附命中处
//!   前后约 18 字摘录（截断补「…」，按字界取窗，滤换行保单行——报告按行
//!   解析），修复轮不再需要在整节里搜词；节标题本就全文在列，不加摘录；
//!   改写面重扫（[`rescan_body_messages`]）文案零改动。
//! - **旧档零扫描**：scope 缺席/空白（DB 默认空串）= 无排除面，零扫描零
//!   findings（调用方折叠，本模块对空 scope 恒返回空表）。

/// 范围声明的边界表述词表（票面口径「不教/不展开/不单独/留待/归后续」类；
/// 域中立，无单一领域示例）。提取面：词表命中处之后至子句界为排除段。
const BOUNDARY_MARKERS: &[&str] = &[
    "不教",
    "不展开",
    "不单独",
    "不讲",
    "不引入",
    "不涉及",
    "不碰",
    "不深究",
    "留待",
    "归后续",
    "留给后续",
    "后续学习点",
];

/// 正文提及的否定性豁免词表（范围外点名 ≠ 引用）= 边界表述词表全量 +
/// 正文侧补充措辞（「超出/不在/不属于」类，小结与引入处写边界的常见句式）
/// + ac9 Q21 修订的「不分」族六条——裸排除的诚实复述形态（关系型「A 与
/// B 之分」排除的忠实转述几乎必然走这一族）。ac9 现场 double 向观测：before
/// 臂把诚实边界句「不分层流与湍流」误伤一次（死磕臂 R5，「不分」缺表的
/// 直接后果），模型自此弃写边界句、终稿整体回避近邻概念；after 臂真机写
/// 了「不讨论」「不在本节点展开」——后者由「不在本节」子串覆盖。六条全列
/// 只为存档意图（「不分」语义覆盖「不区分/不作区分」族、「不在本节」子串
/// 覆盖「不在本节点」）。只扩正文面豁免：[`BOUNDARY_MARKERS`]（提取面）
/// 不动——扩它即加拦截面，归 ac11；题面零豁免规则不动（题面无写边界的
/// 合法场景）。
/// 词表单源派生自 [`BOUNDARY_MARKERS`]（learnhub code-review S2 同款：加词
/// 单点改）。
const MENTION_NEGATIONS_EXTRA: &[&str] = &[
    "超出本课",
    "超出本点",
    "超出范围",
    "不在本课",
    "不在本点",
    "不在范围",
    "不属于本课",
    "不属于本点",
    "不属本课",
    "不属本点",
    "不分",
    "不区分",
    "不作区分",
    "不定义",
    "不讨论",
    "不在本节",
];

/// 否定性豁免判定用全量词表（迭代器，零分配）。
fn mention_negations() -> impl Iterator<Item = &'static str> {
    BOUNDARY_MARKERS
        .iter()
        .copied()
        .chain(MENTION_NEGATIONS_EXTRA.iter().copied())
}

/// 子句界（排除段截取与豁免子句判定共用；learnhub 词表移植补全角形——
/// 源文件仅剩半角逗/叹/问号的重复条目（全角形丢失的痕迹），allo 正文与
/// scope 是全角中文标点，两种形都收、语义为集合）。
const CLAUSE_DELIMS: &[char] = &['。', '；', ';', '，', ',', '！', '!', '？', '?', '\n'];

/// 词串内并列分隔（顿号、斜杠与常用连词切出名词串——sq2 补「/」：真实
/// scope 原文「不教指针/引用语法」用斜杠并列，不切则整串成词永不命中）。
/// 单字连词会把「参与式设计」类真词切碎——「宁滥勿缺」容忍面照 learnhub
/// 点名清单口径：切词碎片由 findings 读者判读，零拦截下不设真词豁免词表
///（豁免表穷举不可能，与词表教义同源）。
const TERM_DELIMS: &[char] = &['、', '与', '和', '及', '或', '/'];

/// 泛指停用词（无鉴别力的泛指词不入排除词串——命中面全是噪声）。「后续」
/// sq2 补入：真实 scope「留待后续」的排除段只剩「后续」二字，是时间泛指
/// 不是领域名词；sq2 升 danger 后它会把「后续课程再展开」类合法边界句
/// 打成阻断项，必须拦在提取层。
const STOPWORDS: &[&str] = &[
    "内容",
    "知识点",
    "知识",
    "概念",
    "方法",
    "问题",
    "部分",
    "主题",
    "话题",
    "细节",
    "东西",
    "内容点",
    "后续",
];

/// 排除词串长度上限（learnhub v1.18 片段口径同源；超长 = 整句散文不是名词
/// 串，整段跳过不截断——截断会造出假词）。
const TERM_MAX_CHARS: usize = 40;

/// 从范围声明文本机械提取排除词串（去重排序稳定输出）。
///
/// 算法：每个边界表述命中处 → 其后至下一子句界为排除段 → 段级 ac9 两例外
/// （关系型「A 与 B 之分」整串不拆；连词两项的尾限定语分布回填左项，见
/// [`candidate_terms`]）→ 其余按并列分隔切名词串 → 剥引词（「例如/包括」
/// 类）与「等/之类」收尾 → 过滤（≥2 字、≤40 字、非停用词、不含边界表述）。
/// 零 LLM，纯词面。
pub fn excluded_terms(scope: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for marker in BOUNDARY_MARKERS {
        let mut from = 0usize;
        while let Some(pos) = scope[from..].find(marker) {
            let seg_start = from + pos + marker.len();
            let seg_end = scope[seg_start..]
                .find(|c| CLAUSE_DELIMS.contains(&c))
                .map_or(scope.len(), |p| seg_start + p);
            terms.extend(candidate_terms(&scope[seg_start..seg_end]));
            from = seg_end.max(seg_start);
            if from >= scope.len() {
                break;
            }
        }
    }
    terms.sort();
    terms.dedup();
    terms
}

/// 复合排除词的泛指头名词后缀（「回收细节/回收方式」类的尾半——剥掉后
/// 剩下的前半是词干）。保守清单：每收一个后缀，词干匹配面就宽一档，宁窄
/// 勿滥；剥后余 ≥2 字才算剥出（剥剩单字不立词）。
const GENERIC_HEAD_SUFFIXES: &[&str] = &[
    "细节", "方式", "方法", "机制", "路径", "语法", "技巧", "流程", "原理", "规则", "过程",
    "手段", "体系", "形态",
];

/// sq2（R-b）双粒度排除词表：**词干集**（复合词剥泛指头名词后缀得的词干，
/// 头名词域在已知概念名单零命中——词干匹配拦「回收路径/回收方式」类同根
/// 变体）与**整词集**（头名词已立名/已教、或无泛指头名词可剥——整词匹配，
/// 防「引用语法→引用」误伤合法句）。两类都是「待匹配串」，正文面共用同一
/// 否定性豁免判定；题面面共用零豁免判定。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExcludedTerms {
    /// 词干集：头名词域未立名的复合词剥出的词干。
    pub stems: Vec<String>,
    /// 整词集：头名词已立名的复合词原形 + 无泛指头名词可剥的裸词。
    pub whole: Vec<String>,
}

impl ExcludedTerms {
    /// 全部待匹配串（词干在前整词在后，去重稳定）。
    fn all_terms(&self) -> Vec<String> {
        let mut all = self.stems.clone();
        all.extend(self.whole.iter().cloned());
        all.sort();
        all.dedup();
        all
    }

    /// 全空 = 零排除面（空 scope / 无边界表述），调用方可短路零扫描。
    pub fn is_empty(&self) -> bool {
        self.stems.is_empty() && self.whole.is_empty()
    }
}

/// 双粒度提取：[`excluded_terms`] 原文提取后逐词分类——剥得出泛指头名词
/// 且词干在名单零命中 → 词干集；其余（头名词已立名，含包含命中如
/// 「垃圾回收」含「回收」；或剥无可剥）→ 整词集。名单由调用方喂（audit
/// 喂 graph.known_names，改写面喂 course_known_names）；空名单 = 词干面
/// 激进（名单零命中即词干匹配，票面适用界原文）。
pub fn excluded_terms_dual(scope: &str, known_names: &[String]) -> ExcludedTerms {
    let mut dual = ExcludedTerms::default();
    for term in excluded_terms(scope) {
        match head_stem(&term) {
            Some(stem) if !named_domain(&stem, known_names) => dual.stems.push(stem),
            _ => dual.whole.push(term),
        }
    }
    dual.stems.sort();
    dual.stems.dedup();
    dual.whole.sort();
    dual.whole.dedup();
    dual
}

/// 复合词剥泛指头名词后缀得词干（剥到稳定）；剥无可剥或剥剩 <2 字返回
/// `None`（原词整词面保留）。
fn head_stem(term: &str) -> Option<String> {
    let mut current = term;
    while let Some(suffix) = GENERIC_HEAD_SUFFIXES
        .iter()
        .find(|suffix| current.ends_with(*suffix))
    {
        let stem = &current[..current.len() - suffix.len()];
        if stem.chars().count() < 2 {
            return None;
        }
        current = stem;
    }
    (current != term).then(|| current.to_owned())
}

/// 词干是否已立名：任一已知概念名**包含**该词干（「垃圾回收」含「回收」
/// → 同域已立名，词面粒度退回整词防误伤；票面取证口径 LIKE '%回收%'
/// 同形）。空名单恒 `false`（零命中 → 词干面）。
fn named_domain(stem: &str, known_names: &[String]) -> bool {
    known_names.iter().any(|name| name.contains(stem))
}

/// sq2（R-b/R-c）题面扫描：题干 + 全部选项，**零豁免**（R-c 题面收窄：
/// 题面无「写边界」的合法场景——否定性提及在题面同样把排除概念立成判定
/// 轴）。命中串带粒度标注（「回收（词干）」）供 finding 点名；ac9 起命中
/// 串再附命中行摘录（题干含词取题干首现，否则取首个含词选项——零豁免
/// 不变，摘录只加反馈定位）。explanation 不入扫面（裁决落地：判底揭示面
/// 允许点名边界排除理由）。reflection/open_question 题干同扫（契约口径
/// 「不得成为**任何**题的考点轴」）。
pub fn activity_boundary_hits(
    terms: &ExcludedTerms,
    prompt: &str,
    options: &[&str],
) -> Vec<String> {
    if terms.is_empty() {
        return Vec::new();
    }
    // ac9（Q3）：命中串附命中行摘录——题干含词取题干首现摘录，否则取首个
    // 含词选项的摘录。题面零豁免（R-c）不变：摘录只加反馈定位，不带豁免。
    let excerpt_hit = |term: &str| -> String {
        if let Some(hit) = prompt.find(term) {
            format!("「{}」", excerpt_around(prompt, hit, term))
        } else if let Some(option) = options.iter().find(|option| option.contains(term)) {
            let hit = option.find(term).unwrap_or(0);
            format!("「{}」", excerpt_around(option, hit, term))
        } else {
            String::new()
        }
    };
    let mut hits: Vec<String> = Vec::new();
    for term in &terms.stems {
        if prompt.contains(term.as_str()) || options.iter().any(|option| option.contains(term)) {
            hits.push(format!("{term}（词干）{}", excerpt_hit(term)));
        }
    }
    for term in &terms.whole {
        if prompt.contains(term.as_str()) || options.iter().any(|option| option.contains(term)) {
            hits.push(format!("{term}{}", excerpt_hit(term)));
        }
    }
    hits
}

/// sq2（R-a 正文半禁令 1）跨节点承诺词表：正文预告**其它节点/课时**教什么
/// /何时教的指点形态——后续节点由教练独立生成，承诺不可验证。同节点内的
/// 下一节预告合法（「下一节」不在表：「下一节」与「下一节点」是子串包含
/// 关系的反向——匹配「下一节点」不伤「下一节」）；模糊惯语「后续课程/
/// 留待后续」类边界收尾不收（否定性豁免条款的保留面）。换说法的语义越界
/// 不设机制面（R-d 归真机走查）。
pub const CROSS_NODE_PROMISE_TERMS: &[&str] = &[
    "下一节点",
    "下个节点",
    "后续节点",
    "之后的节点",
    "接下来的节点",
    "下一课",
    "下一章",
    "后续课时",
    "后面会讲",
    "后面再讲",
    "后面再谈",
    "后面细讲",
    "以后会讲",
    "以后再讲",
];

/// 一行正文里的跨节点承诺命中词（保序；零豁免——承诺措辞即违规形态，
/// 否定性边界说明「本节点不展开 X」不含这些指点词）。
pub fn cross_node_promise_hits(line: &str) -> Vec<&'static str> {
    CROSS_NODE_PROMISE_TERMS
        .iter()
        .copied()
        .filter(|term| line.contains(term))
        .collect()
}

/// sq2（R-b 改写面）落库重扫入口：scope 排除词（双粒度，正文面豁免保留）
/// + 跨节点承诺词表，一次扫被改节正文。命中串为 tracing 留痕文案（调用方
/// warning + tracing，不阻断）。空 scope = scope 词面零扫描（承诺词表不依
/// 赖 scope，照扫——调用方 service 侧对无声明面提前返回，见
/// `rescan_section_boundary`）。
pub fn rescan_body_messages(scope: &str, known_names: &[String], body: &str) -> Vec<String> {
    let mut messages = Vec::new();
    let terms = excluded_terms_dual(scope, known_names);
    if !terms.is_empty() {
        for term in terms.all_terms() {
            for line in body.lines() {
                if has_unexempted_mention(line, &term) {
                    messages.push(format!("教学范围排除词「{term}」"));
                }
            }
        }
    }
    for line in body.lines() {
        for term in cross_node_promise_hits(line) {
            messages.push(format!("跨节点承诺措辞「{term}」"));
        }
    }
    messages.sort();
    messages.dedup();
    messages
}

/// 扫一节（allo 分节契约，ADR-0002）：节标题与正文各为扫描面——排除词串
/// 出现且非否定性提及 → 逐条一条 findings。文案指名来源字段（教学范围）
/// 与命中位置（节 N 标题/正文）；ac9 起正文面命中再附命中行摘录（标题面
/// 不加——标题本就全文在列）。空 scope = 零扫描（旧档零开销）。
pub fn scan_section(
    scope: &str,
    known_names: &[String],
    section_key: &str,
    title: &str,
    body: &str,
) -> Vec<String> {
    scan_section_with_terms(&excluded_terms_dual(scope, known_names), section_key, title, body)
}

/// 同 [`scan_section`]，双粒度词表由调用方预计算传入——lesson_draft 审计
/// 循环逐节复用同一份词表（每课时一次 [`excluded_terms_dual`]，不再每节
/// 重算）。
pub fn scan_section_with_terms(
    terms: &ExcludedTerms,
    section_key: &str,
    title: &str,
    body: &str,
) -> Vec<String> {
    let mut findings: Vec<String> = Vec::new();
    if terms.is_empty() {
        return findings;
    }
    for term in terms.all_terms() {
        if has_unexempted_mention(title, &term) {
            findings.push(format!(
                "范围声明排除「{term}」（来源：教学范围），但节 {section_key} 标题「{title}」出现该词"
            ));
        }
    }
    for line in body.lines() {
        for term in terms.all_terms() {
            // ac9（Q3）：正文面 finding 附命中行摘录（前缀字节不动，句尾追加
            // 「：『摘录』」）——修复轮不再需要在整节里搜词；摘录锚定首个非
            // 豁免出现（首现在否定子句时引次现）。
            if let Some(hit) = find_unexempted_mention(line, &term) {
                let excerpt = excerpt_around(line, hit, &term);
                findings.push(format!(
                    "范围声明排除「{term}」（来源：教学范围），但节 {section_key} 正文出现该词：「{excerpt}」"
                ));
            }
        }
    }
    findings.sort();
    findings.dedup();
    findings
}

/// 扫整篇正文（旧单篇文档契约，learnhub `scan_body` 同款）：`## ` 行为节
/// 标题扫描面，其余为正文；命中位置报「节标题」或「文首/节「标题」正文」。
/// sq2 起收双粒度词表（[`excluded_terms_dual`] 预计算，正文面豁免保留）；
/// ac9 起正文行命中附摘录（标题行不加）。
pub fn scan_body(terms: &ExcludedTerms, body: &str) -> Vec<String> {
    if terms.is_empty() {
        return Vec::new();
    }
    let all_terms = terms.all_terms();
    let mut findings: Vec<String> = Vec::new();
    let mut section = String::new();
    for line in body.lines() {
        if let Some(header) = line.strip_prefix("## ") {
            section = header.to_string();
            for term in &all_terms {
                if has_unexempted_mention(line, term) {
                    findings.push(format!(
                        "范围声明排除「{term}」（来源：教学范围），但节标题「{section}」出现该词"
                    ));
                }
            }
            continue;
        }
        for term in &all_terms {
            // ac9（Q3）：正文行 finding 同款附摘录（节标题面不加——标题本就
            // 全文在列）。
            if let Some(hit) = find_unexempted_mention(line, term) {
                let where_ = if section.is_empty() {
                    "文首".to_string()
                } else {
                    format!("节「{section}」")
                };
                let excerpt = excerpt_around(line, hit, term);
                findings.push(format!(
                    "范围声明排除「{term}」（来源：教学范围），但{where_}正文出现该词：「{excerpt}」"
                ));
            }
        }
    }
    findings.sort();
    findings.dedup();
    findings
}

/// 一行文本里 term 的首个非否定子句出现的字节偏移（ac9：供命中行摘录锚定
/// ——首现落在否定子句时跳到次现，摘录引的才是真正命中的那处）。全部出现
/// 都落在否定子句（点名边界，豁免）或零出现 → `None`。
fn find_unexempted_mention(line: &str, term: &str) -> Option<usize> {
    let mut from = 0usize;
    while let Some(pos) = line[from..].find(term) {
        let hit = from + pos;
        let clause_start = line[..hit]
            .char_indices()
            .rev()
            .find(|(_, c)| CLAUSE_DELIMS.contains(c))
            .map(|(i, _)| i + char_len_at(line, i))
            .unwrap_or(0);
        let clause_end = line[hit..]
            .find(|c| CLAUSE_DELIMS.contains(&c))
            .map_or(line.len(), |p| hit + p);
        let clause = &line[clause_start..clause_end];
        if !mention_negations().any(|m| clause.contains(m)) {
            return Some(hit);
        }
        from = hit + term.len();
    }
    None
}

/// 一行文本里 term 的出现是否至少有一处不在否定性子句中（命中判定：
/// 任一非豁免出现 = 命中；全部出现都落在否定子句 = 点名边界，豁免）。
/// [`find_unexempted_mention`] 的布尔薄封装（改写面 [`rescan_body_messages`]
/// 沿用——ac9 不改改写面行为与文案）。
fn has_unexempted_mention(line: &str, term: &str) -> bool {
    find_unexempted_mention(line, term).is_some()
}

/// ac9（grill Q3）命中行摘录：命中出现处前后各至多 18 字，截断侧补省略号
/// 「…」；按字界取窗（绝不切半个字符）；滤掉换行（审计报告按行解析，finding
/// 必须单行，kind 必须留在首个冒号前——摘录只进 message 尾部）。
fn excerpt_around(text: &str, hit: usize, term: &str) -> String {
    const RADIUS_CHARS: usize = 18;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let Some(hit_pos) = chars.iter().position(|(i, _)| *i == hit) else {
        return String::new();
    };
    let start = hit_pos.saturating_sub(RADIUS_CHARS);
    let end = (hit_pos + term.chars().count() + RADIUS_CHARS).min(chars.len());
    let mut excerpt = String::new();
    if start > 0 {
        excerpt.push('…');
    }
    excerpt.extend(
        chars[start..end]
            .iter()
            .map(|&(_, c)| c)
            .filter(|c| *c != '\n' && *c != '\r'),
    );
    if end < chars.len() {
        excerpt.push('…');
    }
    excerpt
}

/// `char_indices` 闭包内的字符字节长（行内按字节回退定位用）。
fn char_len_at(line: &str, byte_at: usize) -> usize {
    line[byte_at..].chars().next().map_or(1, |c| c.len_utf8())
}

/// 词串内并列连词（ac9 限定排除分布的适用连词：共有限定语只对连词并列
/// 成立——「与/和/及」是合取，两项共享后续限定语；`、` 是罗列不共享（吞
/// 限定语缺陷归 ac11）、`或` 是析取（限定语未必对两项都成立）、`/` 同 sq2
/// 口径维持纯切分，都不入分布面）。
const CONJUNCTION_DELIMS: &[char] = &['与', '和', '及'];

/// ac9 规则一（关系型整串不拆）：段尾「之分」且段内恰一个并列分隔字符、
/// 该字符是连词 → 整段是一个关系型名词串（「层流与湍流之分」排除的是
/// 「之分」这个侧面，不是「层流」与「湍流」本身——按并列拆会把左项退化
/// 成裸词，边界层课不得提层流 → 50 轮死磕，40 条真实 scope 普查的头号
/// 死磕源）。整串不拆，原样交单项抛光。其余形态（`、`/`或`/`/`、多项）
/// 不适用，`None` 回落既有切分。
fn relational_whole_phrase(trimmed: &str) -> Option<&str> {
    if !trimmed.ends_with("之分") {
        return None;
    }
    let mut delim_count = 0usize;
    let mut last_is_conjunction = false;
    for c in trimmed.chars() {
        if TERM_DELIMS.contains(&c) {
            delim_count += 1;
            last_is_conjunction = CONJUNCTION_DELIMS.contains(&c);
        }
    }
    (delim_count == 1 && last_is_conjunction).then_some(trimmed)
}

/// ac9 规则二（尾限定语分布）：段内恰一个连词切成 (a, b)——grill Q2 适用
/// 界「两项 + 连词」，`、` 列表与三项以上保持现状——且 b 自带「的」限定语
/// （首个「的」后有非空线索）而 a 不含「的」（左项没有自己的限定语）、
/// a 不含任何并列分隔字符（左项不是罗列串，如「递归、闭包与…」保持现状）
/// → 把限定语回填左项：重写为「a的Q 与 b」，再走既有切分 + 抛光（重写串
/// 可能还带 `、` 尾项，交给既有切分处理，如「递归与循环的效率对比、尾递归
/// 优化」）。 Glossary 限定排除条款：共有限定语对每个并列项都成立，不得
/// 只算在最后一个头上。其余形态 `None` 回落既有切分（零新增拦截面——分布
/// 只把裸词收窄成带限定词，拦截面只减不增）。
fn distribute_trailing_qualifier(trimmed: &str) -> Option<String> {
    if trimmed.chars().filter(|c| CONJUNCTION_DELIMS.contains(c)).count() != 1 {
        return None;
    }
    let (conj_at, conj_char) = trimmed.char_indices().find_map(|(i, c)| {
        CONJUNCTION_DELIMS.contains(&c).then_some((i, c))
    })?;
    let a = trimmed[..conj_at].trim();
    let b = trimmed[conj_at + conj_char.len_utf8()..].trim();
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let qual_at = b.find('的')?;
    let qualifier = &b[qual_at..];
    if b[qual_at + '的'.len_utf8()..].is_empty() {
        return None;
    }
    if a.contains('的') || a.chars().any(|c| TERM_DELIMS.contains(&c)) {
        return None;
    }
    Some(format!("{a}{qualifier}{conj_char}{b}"))
}

/// 排除段 → 候选词串（ac9 段级两例外先于切分：关系型「A 与 B 之分」整串
/// 不拆；「A 与 B 的 Q」尾限定语分布回填左项——见两 helper 的 ac9 注）。
/// 其余形态切分 + 抛光与历版逐字节一致（`、` 列表、三项以上、左项自带
/// 「的」等零改动，吞限定语缺陷归 ac11 不动）。
fn candidate_terms(segment: &str) -> Vec<String> {
    let trimmed = segment.trim();
    // ac9 规则一：关系型整串不拆（「层流与湍流之分」）。
    if let Some(whole) = relational_whole_phrase(trimmed) {
        return polish_candidate(whole).into_iter().collect();
    }
    // ac9 规则二：尾限定语分布（「递归与循环的效率对比」→ 左项回填）。
    if let Some(rewritten) = distribute_trailing_qualifier(trimmed) {
        return split_polish(&rewritten);
    }
    split_polish(segment)
}

/// 既有切分（[`TERM_DELIMS`]）+ 逐项抛光（candidate_terms 历史主体，原样
/// 抽出复用；ac9 规则二的重写串也走这里，`、` 尾项照切）。
fn split_polish(segment: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in segment.split(|c| TERM_DELIMS.contains(&c)) {
        if let Some(term) = polish_candidate(raw) {
            out.push(term);
        }
    }
    out
}

/// 单项抛光：剥引词、「等/之类」收尾截断、过滤（≥2 字、≤40 字、非停用
/// 词、不含边界表述）。原 candidate_terms 循环体逐行抽出，行为不变。
fn polish_candidate(raw: &str) -> Option<String> {
    let mut run = raw.trim();
    // 引词剥离（「例如/比如/包括/诸如/如/像」类，多轮剥到稳定）
    loop {
        let stripped = ["例如", "诸如", "比如", "包括", "如", "像"]
            .iter()
            .find_map(|lead| run.strip_prefix(lead));
        match stripped {
            Some(rest) => run = rest.trim_start(),
            None => break,
        }
    }
    // 「等/之类」收尾截断（仅当其后还有 ≥2 字的描述时才截——「等级」
    // 一类含「等」的真词不受伤）
    if let Some(p) = run.find("等") {
        let suffix_len = run[p + "等".len()..].chars().count();
        if suffix_len >= 2 {
            run = run[..p].trim_end();
        }
    }
    if let Some(p) = run.find("之类") {
        let suffix_len = run[p + "之类".len()..].chars().count();
        if suffix_len >= 2 {
            run = run[..p].trim_end();
        }
    }
    let chars = run.chars().count();
    if !(2..=TERM_MAX_CHARS).contains(&chars)
        || STOPWORDS.contains(&run)
        || BOUNDARY_MARKERS.iter().any(|m| run.contains(m))
    {
        return None;
    }
    Some(run.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 票面样例 scope（播种负样本）：边界表述「不教」+「留待后续学习点」，
    /// 排除段含并列名词串（与/、切分）。
    const SCOPE: &str = "教正整数幂的记号与基本运算；不教对数、积分与无穷级数，留待后续学习点";

    // —— 判据一：命中（排除词出现在节标题/正文 → findings 指名来源与位置）

    /// 播种负样本（票面场景）：scope「不引入方程」+ 节标题含「方程」→
    /// 命中 1 条，指名来源字段（教学范围）与命中位置（节 N 标题）。
    #[test]
    fn seeded_scope_hit_in_section_title_produces_one_finding() {
        let findings = scan_section("教四则运算；不引入方程", &[], "s2", "概念：方程的初步认识", "正文。");
        assert_eq!(findings.len(), 1, "标题命中一条：{findings:?}");
        assert!(
            findings[0].contains("方程")
                && findings[0].contains("教学范围")
                && findings[0].contains("节 s2 标题")
                && findings[0].contains("概念：方程的初步认识"),
            "finding 指名来源字段（教学范围）与命中位置（节 N 标题）：{findings:?}"
        );
        // 正文行命中：位置报「节 N 正文」。
        let findings = scan_section(SCOPE, &[], "s1", "概念：幂的记号", "顺带一提积分的几何意义。");
        assert_eq!(findings.len(), 1, "正文命中一条：{findings:?}");
        assert!(
            findings[0].contains("积分") && findings[0].contains("节 s1 正文"),
            "正文命中位置报节 N 正文：{findings:?}"
        );
    }

    /// learnhub 扫描面同款（整篇 `## ` 文档）：节标题与正文各产一条。
    #[test]
    fn body_scan_hits_section_title_and_body_each_once() {
        let terms = excluded_terms_dual(SCOPE, &[]);
        let body = "## 节1·引入·为什么要有幂\n记号第一课。\n\n## 节2·练习·对数初体验\n按规则推演，完整解答附后。\n";
        let findings = scan_body(&terms, body);
        assert_eq!(findings.len(), 1, "标题命中一条：{findings:?}");
        assert!(
            findings[0].contains("对数")
                && findings[0].contains("教学范围")
                && findings[0].contains("节标题")
                && findings[0].contains("节2·练习·对数初体验"),
            "finding 指名来源字段与命中位置：{findings:?}"
        );
        let body = "## 节1·讲解·幂的规则\n顺带一提积分的几何意义。\n";
        let findings = scan_body(&terms, body);
        assert_eq!(findings.len(), 1, "正文命中一条：{findings:?}");
        assert!(
            findings[0].contains("积分") && findings[0].contains("节「节1·讲解·幂的规则」"),
            "正文命中位置含所在节标题：{findings:?}"
        );
    }

    // —— 判据二：不命中（正文干净 / scope 无边界表述 / 空 scope 零扫描）

    #[test]
    fn clean_body_markerless_scope_and_empty_scope_produce_no_findings() {
        let terms = excluded_terms_dual(SCOPE, &[]);
        let body = "## 节1·引入·为什么要有幂\n记号第一课。\n\n## 节2·练习·判定底数\n按规则推演。\n";
        assert!(
            scan_body(&terms, body).is_empty(),
            "正文不撞排除词 = 零 findings"
        );
        // scope 无任何边界表述（正向声明教什么）= 零排除词，扫了也白扫。
        let positive = excluded_terms_dual("教正整数幂的记号与基本运算，覆盖计算与化简", &[]);
        assert!(
            scan_body(&positive, "## 节1·讲解·对数\n积分也讲。\n").is_empty(),
            "无边界表述 = 无排除词 = 零 findings（正向声明不构排除）"
        );
        // 空 scope（旧档 DB 默认空串）= 零扫描零 findings。
        assert!(
            scan_section("", &[], "s1", "概念：方程", "讲方程。").is_empty(),
            "空 scope = 零扫描"
        );
        assert!(
            scan_body(&excluded_terms_dual("", &[]), "## 节1·方程\n讲方程。\n").is_empty(),
            "空 scope = 零扫描"
        );
    }

    // —— 判据三：否定词豁免（范围外点名 ≠ 引用）

    #[test]
    fn negated_mention_of_excluded_term_is_exempt() {
        // 正文只在否定子句里点名边界（小结写「不教积分」）= 诚实写边界，不报。
        let terms = excluded_terms_dual(SCOPE, &[]);
        let body = "## 节5·小结·要点回收\n回收三条规则；本课不教积分，后续课程再展开。\n";
        assert!(
            scan_body(&terms, body).is_empty(),
            "否定性提及 = 点名边界，豁免不报：{:?}",
            scan_body(&terms, body)
        );
        // 分节面同款豁免（小结节正文否定性提及）。
        assert!(
            scan_section(
                SCOPE,
                &[],
                "s5",
                "小结：要点回收",
                "回收三条规则；本课不教积分，后续课程再展开。"
            )
            .is_empty(),
            "分节扫描面豁免同形"
        );
        // 混合行：同一行既有否定点名又有正向展开 = 命中不豁免。
        let mixed = "## 节2·讲解·越界讲解\n本课不教积分，但下面我们完整推导积分的计算公式。\n";
        let findings = scan_body(&terms, mixed);
        assert_eq!(findings.len(), 1, "同行正向展开仍命中：{findings:?}");
    }

    // —— sq2（R-b）双粒度提取：词干集/整词集分类（头名词域适用界）

    /// sq2 验收底线 scope（真实声明原文片段，map.md 取证 2026-11-17
    /// nomicore.log）：「不教指针/引用语法，不教回收细节，留待后续」。
    const REAL_SCOPE: &str = "教栈上临时量与堆上长存数据的分界；不教指针/引用语法，不教回收细节，留待后续";

    /// sq2 验收底线已知概念名单（本课合法使用面：「引用」在 assumes 链内
    /// 已立名——票面实证；「回收」在概念注册表零命中——map.md 取证）。
    fn real_known_names() -> Vec<String> {
        ["引用", "局部变量", "栈区", "堆区", "返回值"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// sq2 验收底线三件（票面 Acceptance 逐字）：真实 scope 原文复扫——
    /// ①命中题面「回收路径」（词干拦同根变体）、②命中正文 mermaid Note
    /// 「回收机制」、③**不命中**正文「返回指向该对象的引用」（头名词
    /// 「引用」已立名 → 退回整词，防词干误伤合法句）。
    #[test]
    fn real_scope_dual_granularity_hits_the_three_acceptance_cases() {
        let dual = excluded_terms_dual(REAL_SCOPE, &real_known_names());
        // 词表形态：词干集收「回收」（头名词域注册表零命中）；整词集收
        // 「引用语法」（头名词已立名，只拦「语法」形态）与「指针」。
        assert!(
            dual.stems.iter().any(|t| t == "回收"),
            "「回收细节」剥泛指头名词得词干「回收」（名单零命中 → 词干面）：{:?}",
            dual
        );
        assert!(
            dual.whole.iter().any(|t| t == "引用语法"),
            "「引用语法」头名词「引用」已立名 → 退回整词：{:?}",
            dual
        );
        // ①题面「回收路径」命中（裸 contains，零豁免——R-c 题面收窄）。
        assert!(
            activity_boundary_hits(&dual, "下列哪种写法的回收路径与持有者判断正确？", &[])
                .iter()
                .any(|hit| hit.contains("回收")),
            "题面「回收路径」被词干「回收」命中：{:?}",
            activity_boundary_hits(&dual, "下列哪种写法的回收路径与持有者判断正确？", &[])
        );
        // ②正文 mermaid Note「回收机制」命中（正文面豁免保留：该子句无
        // 否定性表述，不豁免）。
        let findings = scan_body(
            &dual,
            "## 演示\n```mermaid\nflowchart TD\nA[\"注: 这一块归回收机制处理\"]\n```\n",
        );
        assert!(
            findings.iter().any(|m| m.contains("回收")),
            "正文 mermaid Note「回收机制」被命中：{findings:?}"
        );
        // ③正文合法句「返回指向该对象的引用」零命中（整词「引用语法」不
        // 在场、词干面无「引用」）。
        let findings = scan_body(&dual, "## 讲解\n函数返回指向该对象的引用，调用方据此持有它。\n");
        assert!(
            findings.is_empty(),
            "合法句「返回指向该对象的引用」不得被词干误伤：{findings:?}"
        );
    }

    /// 适用界反向臂：头名词在名单内（含包含命中——「垃圾回收」含「回收」
    /// 同域已立名）→ 词干不立，整词面拦。
    #[test]
    fn named_head_domain_falls_back_to_whole_word() {
        let known = vec!["垃圾回收".to_owned()];
        let dual = excluded_terms_dual("不教回收细节", &known);
        assert!(
            dual.stems.is_empty() && dual.whole.iter().any(|t| t == "回收细节"),
            "「回收」被「垃圾回收」包含命中 → 整词面：{:?}",
            dual
        );
        assert!(
            activity_boundary_hits(&dual, "谈谈回收路径与回收机制。", &[]).is_empty(),
            "整词「回收细节」拦不住「回收路径」——已立名域的窄面是适用界代价"
        );
    }

    /// 空 scope / 无边界表述 scope = 零提取零扫描（旧档零开销不变）。
    #[test]
    fn dual_extraction_on_empty_and_markerless_scope_is_empty() {
        assert!(excluded_terms_dual("", &real_known_names()).is_empty(), "空 scope");
        assert!(
            excluded_terms_dual("教栈与堆的分界", &real_known_names()).is_empty(),
            "无边界表述 = 无排除词"
        );
    }

    /// sq2（R-b 改写面）落库重扫入口：scope 排除词（词干粒度）与跨节点
    /// 承诺措辞一次扫出；否定性边界句豁免保留；空 scope 零扫描。
    #[test]
    fn rescan_body_messages_combines_scope_terms_and_promise_terms() {
        // 命中臂：词干「回收」拦正文变体 + 承诺措辞，两条齐发。
        let hits = rescan_body_messages(
            REAL_SCOPE,
            &real_known_names(),
            "这一块归回收机制处理，下一节点起再谈。\n",
        );
        assert!(
            hits.iter().any(|m| m.contains("回收")) && hits.iter().any(|m| m.contains("下一节点")),
            "scope 词与承诺词一次扫出：{hits:?}"
        );
        // 豁免臂：否定性边界句零命中（改写面与生成面同一豁免条款）。
        let hits = rescan_body_messages(
            REAL_SCOPE,
            &real_known_names(),
            "本节点不展开回收细节，也不预告后续安排。\n",
        );
        assert!(hits.is_empty(), "否定性边界句豁免：{hits:?}");
        // 空 scope：scope 词面零扫描，承诺词表照扫（不依赖 scope 声明面）。
        let hits = rescan_body_messages("", &[], "这一块归回收机制处理，下一节点起再谈。\n");
        assert!(
            !hits.iter().any(|m| m.contains("回收")) && hits.iter().any(|m| m.contains("下一节点")),
            "空 scope = scope 词面零扫描、承诺词面照扫：{hits:?}"
        );
    }

    #[test]
    fn extraction_splits_conjunctions_and_filters_noise() {
        let terms = excluded_terms(SCOPE);
        assert_eq!(
            terms,
            vec!["对数".to_string(), "无穷级数".to_string(), "积分".to_string()],
            "「不教」段按 、与 切分；「留待后续学习点」无后续名词不产词"
        );
        // 引词与「等」收尾：剥离后得真词。
        let terms = excluded_terms("不教例如微积分等内容；不涉及矩阵等进阶工具");
        assert!(
            terms.iter().any(|t| t == "微积分") && terms.iter().any(|t| t == "矩阵"),
            "「例如」剥引词、「等进阶工具」收尾截断：{terms:?}"
        );
        // <2 字、停用词、含边界表述的段不入词。
        let terms = excluded_terms("不讲力与热；不涉及相关知识；不教留待后续再说的内容");
        assert!(
            terms.iter().all(|t| t != "力" && t != "知识" && t != "留待后续"),
            "短词/停用词/边界自指过滤：{terms:?}"
        );
    }

    // —— ac9：限定排除的并列分布（真实 scope 原文逐字，活库 40 条普查取证）

    /// ac9 真实 scope：SWBLI《边界层》节点原文（2026-12-03 普查）。死磕源：
    /// 「不教层流与湍流之分」被拆成裸「层流」，边界层课不得提层流 → 50 轮
    /// 烧满；修复后「之分」整串不拆、裸排除只剩真裸词（分离/逆压梯度）。
    const AC9_BOUNDARY_LAYER_SCOPE: &str = "教到能说明壁面速度为零、黏性效应集中在一条贴壁薄层内、层外近似可按无黏处理，并能在一张给定流场图上圈出该层。不教边界层厚度的定量定义，不教层流与湍流之分，不涉及分离与逆压梯度。";

    /// ac9 真实 scope：SWBLI《雷诺数》节点原文。死磕源：「不教层流与湍流的
    /// 具体判别阈值」被拆成裸「层流」，而该节点 intent 本身要求定性讲层流
    /// 湍流；修复后尾限定语分布到两个并列项。
    const AC9_REYNOLDS_SCOPE: &str = "教到能用 Re=ρUL/μ 完成数值计算、说清各量取值与量纲相消，并定性说明 Re 增大时流动更易失稳。不教层流与湍流的具体判别阈值，不教转捩判据，不做风洞到飞行工况的相似换算。";

    /// ac9 真实 scope：编程课《递归调用》节点原文。死磕源：「不教递归与循环
    /// 的效率对比」被拆成裸「递归」（递归课不得说「递归」）；注意段尾还有
    /// 「、尾递归优化」并列项——分布只进连词对，`、` 尾项保持现状。
    const AC9_RECURSION_SCOPE: &str = "教递归调用的写法、终止条件的重要性、以及用取值表手写小型递归（如阶乘、列表长度）的执行轨迹；不教递归与循环的效率对比、尾递归优化，留待后续。";

    /// ac9 真实 scope：编程课《消息传递》节点原文。死磕源：「不教消息队列与
    /// 通道的实现机制」被拆成裸「消息队列」（消息传递课必写词）；修复后
    /// 「实现机制」随分布进两项（双粒度下面剥成词干）。
    const AC9_MESSAGE_PASSING_SCOPE: &str = "教消息传递的基本协作形态：执行单元通过收发消息交换数据，流动的是值的副本而非对同一块可变内存的并发访问；能对照共享状态写法指出消息传递在避免竞态上的差异。不教消息队列与通道的实现机制，不教具体语言的并发API，不教actor模型的形式化体系。";

    /// 词集无序比较（提取面已去重，这里只比集合不比序）。
    fn expect_terms(actual: &[String], expected: &[&str]) {
        let mut a = actual.to_vec();
        a.sort();
        let mut e: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        e.sort();
        assert_eq!(a, e, "提取词集不一致：actual={a:?} expected={e:?}");
    }

    /// 边界层 scope（ac9 头号死磕现场）：「层流与湍流之分」整串不拆，正文
    /// 合法提及「层流」零 finding；裸排除（分离/逆压梯度）与整词字面出现
    /// 照拦不误（grill Q19：不新增拦截面，也不松动既有拦截面）。
    #[test]
    fn ac9_boundary_layer_scope_stops_blocking_laminar_flow_mentions() {
        let dual = excluded_terms_dual(AC9_BOUNDARY_LAYER_SCOPE, &[]);
        expect_terms(
            &dual.whole,
            &["层流与湍流之分", "边界层厚度的定量定义", "分离", "逆压梯度"],
        );
        assert!(dual.stems.is_empty(), "零词干面：{:?}", dual.stems);

        // 死磕源：正文合法提及「层流」（该课必须写）零 finding。
        let findings = scan_section(
            AC9_BOUNDARY_LAYER_SCOPE,
            &[],
            "s3",
            "边界层内的流动",
            "层流状态下，贴壁薄层内的速度从零逐层回升。",
        );
        assert!(findings.is_empty(), "限定排除不再拦裸词：{findings:?}");

        // 题面零豁免不变，但限定排除词不在题面 = 零命中。
        let hits = activity_boundary_hits(&dual, "层流边界层内壁面速度为零。", &[]);
        assert!(hits.is_empty(), "「层流」不再是排除词：{hits:?}");

        // 裸排除照拦：真裸词「分离」的功能性使用仍命中。
        let findings = scan_section(
            AC9_BOUNDARY_LAYER_SCOPE,
            &[],
            "s3",
            "边界层内的流动",
            "把两者分离开来的不是距离。",
        );
        assert_eq!(findings.len(), 1, "裸排除近邻照拦：{findings:?}");

        // 整词「层流与湍流之分」的非否定字面出现仍命中（整串不拆 ≠ 不拦）。
        let findings = scan_section(
            AC9_BOUNDARY_LAYER_SCOPE,
            &[],
            "s3",
            "边界层内的流动",
            "层流与湍流之分由雷诺数界定。",
        );
        assert_eq!(findings.len(), 1, "整词字面出现仍命中：{findings:?}");
    }

    /// 雷诺数 scope（ac9）：「不教层流与湍流的具体判别阈值」尾限定语分布到
    /// 两个并列项——配对共现的定性提及（intent 必写句）零 finding，阈值
    /// 真越界仍一条命中（grill Q1：不选配对共现拦截，豁免「Re 小多为层流」）。
    #[test]
    fn ac9_reynolds_scope_distributes_threshold_qualifier() {
        let dual = excluded_terms_dual(AC9_REYNOLDS_SCOPE, &[]);
        expect_terms(
            &dual.whole,
            &["层流的具体判别阈值", "湍流的具体判别阈值", "转捩判据"],
        );
        assert!(dual.stems.is_empty(), "零词干面：{:?}", dual.stems);

        let findings = scan_section(
            AC9_REYNOLDS_SCOPE,
            &[],
            "s2",
            "雷诺数与流态",
            "Re 小时黏性作用占优，流动多为层流；Re 大时惯性作用占优，多为湍流。",
        );
        assert!(findings.is_empty(), "定性提及不再撞裸词：{findings:?}");

        let findings = scan_section(
            AC9_REYNOLDS_SCOPE,
            &[],
            "s2",
            "雷诺数与流态",
            "层流的具体判别阈值是 Re < 5×10^5。",
        );
        assert_eq!(findings.len(), 1, "判别阈值真越界仍拦：{findings:?}");
    }

    /// 编程课《递归调用》scope（ac9）：「递归与循环的效率对比、尾递归优化」
    /// ——限定语分布进连词对，`、` 尾项保持原样（ac11 归口不动）；递归课
    /// 必写句零 finding。
    #[test]
    fn ac9_recursion_scope_distributes_comparison_qualifier() {
        let terms = excluded_terms(AC9_RECURSION_SCOPE);
        expect_terms(
            &terms,
            &["递归的效率对比", "循环的效率对比", "尾递归优化"],
        );
        let findings = scan_section(
            AC9_RECURSION_SCOPE,
            &[],
            "s1",
            "递归调用",
            "递归调用是函数调用自身的转移形式。",
        );
        assert!(findings.is_empty(), "递归课可说「递归」：{findings:?}");
    }

    /// 编程课《消息传递》scope（ac9）：「消息队列与通道的实现机制」分布后
    /// 双粒度下面剥成词干「消息队列的实现」「通道的实现」；不再产出裸
    /// 「消息队列」；整词面（并发API）保持。
    #[test]
    fn ac9_message_passing_scope_distributes_implementation_qualifier() {
        let dual = excluded_terms_dual(AC9_MESSAGE_PASSING_SCOPE, &[]);
        assert!(
            dual.stems.iter().any(|t| t == "消息队列的实现")
                && dual.stems.iter().any(|t| t == "通道的实现"),
            "「实现机制」剥泛指头名词得词干，限定语随分布进两项：{:?}",
            dual
        );
        assert!(
            dual.whole.iter().any(|t| t == "具体语言的并发API"),
            "整词面保持：{:?}",
            dual.whole
        );
        assert!(
            dual.stems.iter().all(|t| t != "消息队列")
                && dual.whole.iter().all(|t| t != "消息队列"),
            "不再产出裸「消息队列」（消息传递课必写词）：{:?}",
            dual
        );
    }

    /// 不分布形态逐一钉死（grill Q2 适用界）：`、` 列表（含连词混排）、左项
    /// 自带「的」、右项无「的」、`或`/`/` 析取、三项以上连词——全部保持
    /// 现状；连词对的分布形态（栈区/堆区缺陷清单样例）照分布。
    #[test]
    fn ac9_no_distribution_cases_stay_unchanged() {
        // `、` 列表混连词（三项）：限定语仍只落在末项，左项照旧裸词（ac11）。
        expect_terms(
            &excluded_terms("不教递归、闭包与高阶函数的推导"),
            &["递归", "闭包", "高阶函数的推导"],
        );
        // 左项自带「的」：限定语只属于右项，不回填左项。
        expect_terms(
            &excluded_terms("不教向量的点积和叉积的几何意义"),
            &["向量的点积", "叉积的几何意义"],
        );
        // 右项无「的」（无限定语可分布）：两项照旧裸词。
        expect_terms(
            &excluded_terms("不教熵的定义与熵增判据"),
            &["熵的定义", "熵增判据"],
        );
        expect_terms(
            &excluded_terms("不教异常抛出与跨层传播"),
            &["异常抛出", "跨层传播"],
        );
        // `或` 是析取不共有限定语：不分布。
        expect_terms(
            &excluded_terms("不教枚举或宏的展开规则"),
            &["枚举", "宏的展开规则"],
        );
        // 三项连词（两个连词）：保持现状。
        expect_terms(
            &excluded_terms("不教递归与循环与跳转的效率对比"),
            &["递归", "循环", "跳转的效率对比"],
        );
        // 连词对带限定语（缺陷清单样例）：分布到两项。
        expect_terms(
            &excluded_terms("不教栈区与堆区的区别"),
            &["栈区的区别", "堆区的区别"],
        );
    }

    /// ac9（Q3）正文面 finding 附命中行摘录：前缀字节不动、句尾追加
    /// 「：『摘录』」；首现落在否定子句时摘录锚定次现；长行截断补「…」
    /// 且定长有界；节标题面保持原样（标题本就全文在列）。
    #[test]
    fn ac9_body_findings_quote_the_hit_line_excerpt() {
        // 正文命中：摘录引全行（短行无截断），前缀与历版逐字节一致。
        let findings = scan_section(SCOPE, &[], "s1", "概念：幂的记号", "顺带一提积分的几何意义。");
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            findings[0].contains("节 s1 正文出现该词：「顺带一提积分的几何意义。」"),
            "正文 finding 句尾附摘录：{}",
            findings[0]
        );
        // 整篇文档面同款（正文行），节标题面零改动。
        let terms = excluded_terms_dual(SCOPE, &[]);
        let findings = scan_body(
            &terms,
            "## 节1·讲解·幂的规则\n顺带一提积分的几何意义。\n## 节2·练习·对数初体验\n干净正文。\n",
        );
        assert_eq!(findings.len(), 2, "标题一条 + 正文一条：{findings:?}");
        let title_finding = findings
            .iter()
            .find(|m| m.contains("节标题"))
            .expect("标题 finding 在列");
        assert!(
            title_finding.ends_with("出现该词"),
            "标题面不附摘录（标题本就全文在列）：{title_finding}"
        );
        let body_finding = findings.iter().find(|m| m.contains("正文")).expect("正文 finding 在列");
        assert!(
            body_finding.contains("「顺带一提积分的几何意义。」"),
            "正文行附摘录：{body_finding}"
        );

        // 首现在否定子句（豁免）、次现正向：摘录锚定次现——前有截断省略号，
        // 且引得到次现所在子句的尾部内容。
        let line = "本课不教层流与湍流之分，后续课程再展开；层流与湍流之分的判据当场给出。";
        let findings = scan_section("不教层流与湍流之分", &[], "s1", "标题", line);
        assert_eq!(findings.len(), 1, "首现豁免次现命中：{findings:?}");
        assert!(
            findings[0].contains('…') && findings[0].contains("的判据当场给出"),
            "摘录锚定后一处命中：{}",
            findings[0]
        );

        // 长行：两侧截断补「…」，摘录定长（前后各 18 字 + 词 + 两省略号），
        // 命中词与紧邻字都在窗内。
        let before = "一二三四五六七八九十一二三四五六七八九十甲";
        let after = "乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥";
        let line = format!("{before}层流与湍流之分{after}");
        let findings = scan_section("不教层流与湍流之分", &[], "s1", "标题", &line);
        assert_eq!(findings.len(), 1, "{findings:?}");
        let open = findings[0].find("该词：「").expect("摘录开括号在列") + "该词：「".len();
        let close = findings[0].rfind('」').expect("摘录闭括号在列");
        let excerpt = &findings[0][open..close];
        assert!(
            excerpt.starts_with('…') && excerpt.ends_with('…'),
            "长行两侧截断：{excerpt}"
        );
        assert!(
            excerpt.contains("甲层流与湍流之分乙"),
            "命中词与紧邻字都在窗内：{excerpt}"
        );
        let term_chars = "层流与湍流之分".chars().count();
        assert_eq!(
            excerpt.chars().count(),
            1 + 18 + term_chars + 18 + 1,
            "摘录定长有界（前后各 18 字）：{excerpt}"
        );
        assert!(!excerpt.contains('\n'), "摘录单行：{excerpt}");
    }

    /// ac9（Q3）题面命中串附摘录：题干含词取题干摘录，否则取首个含词选项
    /// 的摘录；多行题干的摘录绝不带换行（报告按行解析）。
    #[test]
    fn ac9_activity_hits_carry_the_hit_line_excerpt() {
        let dual = excluded_terms_dual("不教层流与湍流之分", &[]);
        // 题干命中：摘录取自题干。
        let hits = activity_boundary_hits(&dual, "层流与湍流之分由雷诺数界定。", &[]);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(
            hits[0].contains("层流与湍流之分「层流与湍流之分由雷诺数界定。」"),
            "题干命中附题干摘录：{hits:?}"
        );
        // 选项命中（题干不含词）：摘录取自首个含词选项。
        let hits = activity_boundary_hits(
            &dual,
            "下列哪一说法正确？",
            &["甲说层流与湍流之分不可判定", "乙说其它"],
        );
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(
            hits[0].contains("层流与湍流之分「甲说层流与湍流之分不可判定」"),
            "选项命中附选项摘录：{hits:?}"
        );
        // 多行题干：摘录单行（换行滤除，报告按行解析）。
        let hits = activity_boundary_hits(
            &dual,
            "第一行提到层流与湍流之分。\n第二行更长一些。",
            &[],
        );
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(!hits[0].contains('\n'), "摘录单行：{hits:?}");
    }

    /// ac9：`find_unexempted_mention` 返回首个非豁免出现的字节偏移——
    /// 首现在否定子句时跳到次现（摘录锚定的依据）；全豁免/零出现 `None`。
    #[test]
    fn ac9_find_unexempted_mention_returns_first_unexempted_offset() {
        // 单一非豁免出现：返回首现字节偏移。
        let line = "顺带一提积分的几何意义。";
        let hit = find_unexempted_mention(line, "积分").expect("非豁免出现命中");
        assert_eq!(&line[hit..], "积分的几何意义。", "偏移指向首现处");
        // 首现在否定子句、次现正向：跳过首现，返回次现偏移。
        let line = "本课不教积分，下一节展开积分的计算。";
        let second = line.rfind("积分").expect("次现在列");
        assert_eq!(
            find_unexempted_mention(line, "积分"),
            Some(second),
            "偏移指向第二次出现（首现豁免）"
        );
        // 全部出现都落在否定子句：None（点名边界，豁免）。
        assert_eq!(
            find_unexempted_mention("本课不教积分，也不展开积分。", "积分"),
            None,
            "全豁免"
        );
        // 零出现：None。
        assert_eq!(find_unexempted_mention("正文干净。", "积分"), None, "零出现");
    }

    /// ac9 Q21 修订（grill 定案）：正文面豁免词表收「不分 / 不区分 / 不作
    /// 区分 / 不定义 / 不讨论 / 不在本节」六条——裸排除的诚实复述形态。
    /// 现场 double 向观测（before 臂分类账）：before 臂把边界句「不分层流与
    /// 湍流」误伤一次（R5）后模型弃写边界句——「不分」缺表的直接后果；
    /// after 臂真机写了「不讨论」「不在本节点展开」（后者由「不在本节」
    /// 子串覆盖）。六条逐条豁免零 findings；同行非否定子句照命中（混合行
    /// 语义不变）；题面零豁免规则不动（含「不分」的题面仍以排除词为考点
    /// 轴 → 命中）。
    #[test]
    fn ac9_q21_body_face_negation_lexicon_exempts_boundary_restatements() {
        let scope = "教极限与微分；不教积分";
        // 逐条豁免：术语只在否定子句出现，每条点名覆盖它的词表项。
        let exempted: [(&str, &str); 7] = [
            ("本节不分定积分与不定积分。", "不分"),
            ("本节不区分这两个积分记号的适用场合。", "不区分"),
            ("对定积分与不定积分二者不作区分。", "不作区分"),
            ("本节不定义积分，只用「累积」这个说法。", "不定义"),
            ("本节不讨论积分的几何意义。", "不讨论"),
            ("积分的几何意义不在本节展开。", "不在本节"),
            ("积分的几何意义不在本节点展开。", "不在本节点（子串被不在本节覆盖）"),
        ];
        for (line, entry) in exempted {
            let findings = scan_section(scope, &[], "s5", "小结：要点回收", line);
            assert!(findings.is_empty(), "「{entry}」须豁免「{line}」：{findings:?}");
        }
        // 票面原句逐字整篇扫（含无术语的「对二者不作区分。」）：零 findings。
        let body = "本节不分定积分与不定积分。\n对二者不作区分。\n\
                    本节不定义积分，只用「累积」这个说法。\n\
                    本节不讨论积分的几何意义。\n积分的几何意义不在本节展开。\n";
        let findings = scan_section(scope, &[], "s5", "小结：要点回收", body);
        assert!(findings.is_empty(), "五条边界句整篇零 findings：{findings:?}");
        // 改写面（rescan_body_messages 与生成面共用同一豁免判定）：同批
        // 边界句零命中。
        let hits = rescan_body_messages(scope, &[], body);
        assert!(
            hits.iter().all(|m| !m.contains("积分")),
            "改写面同表同豁免：{hits:?}"
        );
        // 混合行不变：同一行否定点名之外的非否定子句仍命中。
        let mixed = "本节不讨论积分的几何意义，下面我们完整推导积分的计算公式。";
        let findings = scan_section(scope, &[], "s2", "标题", mixed);
        assert_eq!(findings.len(), 1, "同行正向展开仍命中：{findings:?}");
        // 题面零豁免不变：「不分」进不了题面豁免（题面无写边界的合法场景）。
        let hits = activity_boundary_hits(
            &excluded_terms_dual(scope, &[]),
            "以下不分定积分与不定积分的例子是",
            &[],
        );
        assert_eq!(hits.len(), 1, "题面零豁免（零豁免规则不动）：{hits:?}");
    }
}
