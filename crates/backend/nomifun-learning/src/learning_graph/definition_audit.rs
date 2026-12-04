//! 定义审计（机械层，learnhub #171/#173 一阶移植；absorb-5 m9）：候选抽取、
//! 接地点名、自指、互指环。纯本地零 LLM、零写入——审计是缺口标记不是拦截门
//! （「读侧先看见」）。
//!
//! **消费面**：`concept_audit`（服务面只读报告）消费全部四个纯函数；
//! candidate_terms / grounding_runs 的进一步消费（生长评审点名清单、词汇
//! 裁决）在后续票接入。不改登记表、不做语义裁决。
//!
//! - [`candidate_terms`]:对定义枚举 CJK 1–4 字 n-gram 作为**候选术语**;只做两类
//!   过滤(恰为已知词、纯虚字组合),**不做切分、不做单字分类**。设计立场是
//!   「宁滥勿缺」:单字歧义(所/有/用/内…)在中文里无字面解,任何按单字预先
//!   分类的方案都会在某门课的复合术语上碎掉(learnhub Spike 3 实证:
//!   所有权→所+有+权、内角→内+角);候选集允许噪声。
//! - [`grounding_runs`]:定义中未被已知词覆盖的最大 CJK 连续段(最长优先
//!   掩码;单字只作边界 token)。
//! - [`self_references`]:定义里出现自身正名(ISO 704 禁止自指);
//! - [`mutual_cycles`]:两两互指(A 定义用 B、B 定义用 A;循环定义的最短形态)。
//!
//! 自指与互指环是纯图/字符串检查,跨域零失败(数学/哲学/Rust 多域夹具)。

/// 虚字表:纯虚字组合(所有字都在此表内)不进候选;**单字是否虚字不在此判定**,
/// 见模块注——歧义单字一律放行为候选,由下游裁决分类。
pub const FUNCTION_CHARS: &str = "的了是在和与及或把被从向到为以对之于之其这那有无不可能会要需称记作表所示取等若则即按照由此每两三一二零几个份种也又而并将已未很最更再还都只就才者地得着过们它他她我你使让用自至而且还是就是只是已经正在没有不是不会不必不用";

/// 候选术语:CJK 1–4 字 n-gram,排除「恰为已知词」与「纯虚字组合」,去重保序。
/// `known` = 已注册名 ∪ 定义用语表（仓库级基础用语）∪ 课程增词(有着落的词,不再是缺口)。
/// 已知词的**超串保留**(如 已知「整数」而「整数加法」未在册——它正是候选)。
pub fn candidate_terms(definition: &str, known: &[String]) -> Vec<String> {
    let known: std::collections::BTreeSet<&str> = known.iter().map(String::as_str).collect();
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    // 最大 CJK 连续段内枚举,不跨标点/空白/拉丁字符。
    let mut run: Vec<char> = Vec::new();
    fn emit(run: &[char], out: &mut Vec<String>, seen: &mut std::collections::BTreeSet<String>) {
        let n = run.len();
        for len in 1..=4usize.min(n) {
            for start in 0..=(n - len) {
                let gram: String = run[start..start + len].iter().collect();
                if seen.insert(gram.clone()) {
                    out.push(gram);
                }
            }
        }
    }
    for ch in definition.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            run.push(ch);
        } else {
            emit(&run, &mut out, &mut seen);
            run.clear();
        }
    }
    emit(&run, &mut out, &mut seen);
    out.retain(|gram| {
        !known.contains(gram.as_str()) && !gram.chars().all(|c| FUNCTION_CHARS.contains(c))
    });
    out
}

/// 接地点名片段:定义中**未被已知词覆盖**的最大 CJK 连续段(已知词最长优先、
/// 不重叠地掩码;**歧义单字不作掩码**——否则「内角」被「内」吞掉、「所有权」
/// 被「所/有」拆碎;无歧义虚字单字掩码)。片段经边界归一化(剥尾随/前导无
/// 歧义虚字)后去重保序,超过 [`MAX_NAMING_FRAGMENTS`] 时按长度降序截断。
/// 「宁滥勿缺」:片段必含切词噪声,处置权在下游(碎片裁决面 m3 后接)。
pub fn grounding_runs(definition: &str, known: &[String]) -> Vec<String> {
    mask_and_split_runs(definition, known, RunSplitMode::Baseline)
}

/// 评审点名清单压缩版切词（ac6-2；仅在 `NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT=on`
/// 时启用，缺省 off 走 [`grounding_runs`] 保持基线逐字节）：
/// 1. 在已知面之外补充领域无关的元语言/教学框架粘连词（[`COMPACT_GLUE_WORDS`]），
///    切断「来流动压+算出」「辨认+纹影图中」「不+教+逆压梯度」「当地→当」等
///    跨词边界与单字残渣；
/// 2. 边界归一化改用 [`normalize_run_compact`]：保留「来」（不再把「来流/来流静压/
///    来流动压」剥成「流/流静压/流动压」），对 ≥3 字片段剥除尾随方位助词
///    （中/内/上/下——如「纹影图中」→「纹影图」、「贴壁薄层内」→「贴壁薄层」），
///    并在声明面（`strip_declaration_verb_prefix = true`）剥除 ≥3 字片段前导的
///    范围教学动词「教/做/判」。
/// 每条输出严格为原文逐字子串，零领域词进表。
pub fn grounding_runs_compact(
    definition: &str,
    known: &[String],
    strip_declaration_verb_prefix: bool,
) -> Vec<String> {
    let mut expanded: Vec<String> = Vec::with_capacity(known.len() + COMPACT_GLUE_WORDS.len());
    expanded.extend(known.iter().cloned());
    expanded.extend(COMPACT_GLUE_WORDS.iter().map(|w| (*w).to_owned()));
    mask_and_split_runs(
        definition,
        &expanded,
        RunSplitMode::Compact {
            strip_declaration_verb_prefix,
        },
    )
}

/// 领域无关的教学/定义元语言粘连词表（ac6-2 切词压缩与原子候选名词共用）：
/// 严守 `lexicon/base.yaml` 准入判据——删掉它们只去语法/动作/框架连接，不删
/// 领域知识；刻意排除跨学科可能为真名词的词（节点/服务/依赖/度量/独立/近似/
/// 关联/展开等）。用于防止动词、范围框架词、量词组合与含虚字双字词把真术语
/// 粘成跨词脏片或被 `FUNCTION_CHARS` 切出单字残渣。
const COMPACT_GLUE_WORDS: &[&str] = &[
    // 1. 范围/教学否定与框架短语（长词优先：写「不判断」不写裸「不判」，免切伤「判断」）
    "不教", "只教", "教到", "不做", "只做", "不判断", "不涉及", "不引入", "不推导", "不辨认",
    "不评估", "不比较", "不展开", "不写", "不再", "不能", "无法", "无从", "也不", "不得",
    // 2. 通用元操作动词与连接动作（不含领域名词）
    "算出", "求出", "标出", "圈出", "得出", "说清", "看懂", "辨认", "识别", "识读",
    "判读", "判定", "判别", "判断", "换算成", "折算成", "换算", "折算", "反推", "推导", "引入",
    "划分", "归类", "定位", "指定", "界定", "决定", "构成", "满足", "保持", "建立",
    "提供", "避免", "缺少", "评估", "评价", "比较", "发生", "开始", "脱离", "覆盖",
    "预计", "给定", "选取", "利用", "作为", "用于", "用来", "用以", "根据", "针对",
    "基于", "属于", "涉及", "包含", "包括", "显示", "参照", "修正", "作用", "对比",
    "应用", "除以", "乘以", "等于", "读取", "读图", "识图", "说话", "仅凭", "据此",
    "推进", "补上", "打开", "回答", "验收", "处理", "脱节", "堆砌", "互补", "集中",
    "不变", "走向", "要求",
    // 3. 含虚字的常见双字语法词与量词/指代短语（防止 FUNCTION_CHARS 留「当/同/式/比/张*」）
    "关系式", "之比", "之差", "当地", "同一", "学习者", "学习目标", "学习", "整门课",
    "第一块", "第一个", "第一把", "第一格", "第一手", "第一", "一张", "两张", "几组",
    "一组", "每类", "这类", "那类", "哪类", "四类", "三类", "两类", "一类", "该层",
    "该处", "该点", "该量", "各量", "各点", "各类", "单步", "一步", "过程中", "条件下",
    "情况下", "范围内", "基础上", "前提下", "后续", "后面", "前面", "直接", "具体",
    "明确", "任何", "其他", "其它", "共同", "基本", "基础", "关键", "主要", "通用",
    "统一", "足够", "如何", "什么", "哪里", "哪些", "必须", "各自",
];

/// 定义元语言动词补集（供 [`verbatim_candidate_nouns`] 切开长定义句；仅含纯动词
/// 与簿记词，不含 `base.yaml` 的泛名词，避免把挂号表可能选作常识词的「方法/
/// 过程/位置/方向」等名词切掉）。刻意**不收「执行」**——它是软件域复合名词的
/// 语素（执行计划/执行器/执行流/执行期错误识别，A3 归档在案），拆它必丢真词。
/// 新收「实现」（纯动词语义，无复合名词冲突；「实现方案」类名词用法罕见）。
/// 单字条目（如「即」）被 [`mask_and_split_runs`] 的 ≥2 字过滤自然忽略。
const CANDIDATE_META_VERBS: &[&str] = &[
    "记作", "表示", "称为", "其中", "定义", "即", "去掉", "留下", "写出", "代替",
    "考察", "形成", "分成", "化为", "转化", "计算", "化简", "规定", "代表", "实现",
    "收进", "判断", "解释", "说明", "指出", "区分", "复述", "求解", "合并", "取出",
    "得到", "读出", "运用", "使用", "进行", "完成", "给出", "举出",
];

/// 切词模式（ac6-2；[`mask_and_split_runs`] 的行为选择面）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RunSplitMode {
    /// 现行基线（off 臂逐字节不变）：`FUNCTION_CHARS` 逐字掩码 +
    /// [`normalize_run`] 边界归一化。
    Baseline,
    /// ac6-2 压缩切词（`NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT`）：同
    /// `FUNCTION_CHARS` 掩码，边界归一化换 [`normalize_run_compact`]，
    /// 声明面剥「教/做/判」范围动词前缀。
    Compact {
        strip_declaration_verb_prefix: bool,
    },
    /// ac6-2 原子候选名词（`NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS`）：改用
    /// [`STRICT_BOUNDARY_CHARS`] 严格无歧义边界集 + [`normalize_candidate_noun`]，
    /// 术语语素（向/无/一/正/能/用/并/未/需/等/自/由/者/表/地…）绝不作切点。
    CandidateNouns,
}

/// 严格无歧义边界字符集（ac6-2，仅供 [`verbatim_candidate_nouns`]）：
/// [`FUNCTION_CHARS`] 的**无歧义子集**——只保留在任何技术领域都不充当术语语素
/// 的纯虚字。激进表里的以下字被移除（括号内为真实术语例证）：
/// 向(法向/流向/走向)、无(无量纲/无滑移/无损)、一(量纲一致/一致性)、正(正则/
/// 正向)、则(规则/定则)、未(未知/未定)、需(需求)、为(行为/人为)、称(对称)、
/// 能(能量/动能)、等(等价/等号)、自(自由/自动)、由(自由度)、并(并行/合并)、
/// 者(消费者/生产者)、表(数据表/表面)、示(显示/示意)、地(地址/地形)、
/// 用(调用/引用/应用)、有(固有/原有)、可(可行/可控)、要(要素)、作(操作/工作)、
/// 记(标记)、取(取值)、每(「每条查询」连读)、过(过程/过滤器)、着(着色器)、
/// 种(种群)、个(个体)、几(几何)、照(对照)、以(以上)、再(再入/再现)、更(更新)、
/// 最(最值/极值)、还(还原)。
/// 留下的字即使出现在术语边界也只会是语法（「的/了/是/在/与/或/把/被/从/之/
/// 其/这/那/们/它/他/她/我/你/使/让/于/就/也/都/才/只/按/此/若/即/至/而/且/得」）。
const STRICT_BOUNDARY_CHARS: &str =
    "的了是在和与及或把被从之其这那们它他她我你使让于就也都才只按此若即至而且得";

fn mask_and_split_runs(
    definition: &str,
    known: &[String],
    mode: RunSplitMode,
) -> Vec<String> {
    let known: std::collections::BTreeSet<&str> = known.iter().map(String::as_str).collect();
    let chars: Vec<char> = definition.chars().collect();
    let mut used = vec![false; chars.len()];
    let mut words: Vec<&str> = known.iter().copied().collect();
    // 单字只作边界 token:单字在册词不作掩码(歧义单字吞复合词缺陷纪律)。
    words.retain(|w| w.chars().count() >= 2);
    words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    for word in words {
        let w: Vec<char> = word.chars().collect();
        let mut i = 0usize;
        while i + w.len() <= chars.len() {
            if !used[i] && chars[i..i + w.len()] == w[..] {
                for u in used.iter_mut().skip(i).take(w.len()) {
                    *u = true;
                }
                i += w.len();
            } else {
                i += 1;
            }
        }
    }
    let mut runs: Vec<String> = Vec::new();
    let mut cur: String = String::new();
    for (i, ch) in chars.iter().enumerate() {
        let cjk = ('\u{4e00}'..='\u{9fff}').contains(ch);
        let boundary_masked = match mode {
            RunSplitMode::Baseline | RunSplitMode::Compact { .. } => FUNCTION_CHARS.contains(*ch),
            // 严格模式:术语语素绝不作切点(「切向应力」不因「向」碎成「切|应力」)。
            RunSplitMode::CandidateNouns => STRICT_BOUNDARY_CHARS.contains(*ch),
        };
        let masked = used[i] || (cjk && boundary_masked);
        if masked || !cjk {
            if !cur.is_empty() {
                runs.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(*ch);
        }
    }
    if !cur.is_empty() {
        runs.push(cur);
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for run in &runs {
        let norm = match mode {
            RunSplitMode::Baseline => normalize_run(run),
            RunSplitMode::Compact {
                strip_declaration_verb_prefix,
            } => normalize_run_compact(run, strip_declaration_verb_prefix),
            RunSplitMode::CandidateNouns => normalize_candidate_noun(run),
        };
        if !norm.is_empty() && seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    if out.len() > MAX_NAMING_FRAGMENTS {
        // 截断保序:先按长度降序选前 40,再按原出现序放回。
        let mut indexed: Vec<(usize, String)> = out.into_iter().enumerate().collect();
        indexed.sort_by(|a, b| {
            b.1.chars()
                .count()
                .cmp(&a.1.chars().count())
                .then(a.0.cmp(&b.0))
        });
        indexed.truncate(MAX_NAMING_FRAGMENTS);
        indexed.sort_by_key(|(i, _)| *i);
        out = indexed.into_iter().map(|(_, s)| s).collect();
    }
    out
}

/// 点名片段上限(每条定义;超限按长度优先截断)。
pub const MAX_NAMING_FRAGMENTS: usize = 40;

/// 片段边界归一化:剥掉尾随/前导的无歧义虚字(只剥到还剩 1 字为止);
/// **歧义单字不剥**(所有用为以对于中上下内外后前时向——它们可能是术语语素)。
fn normalize_run(run: &str) -> String {
    const TRAIL: &str = "的了是在着过和与及或把被从向到为以对之于之其这那无不可会要需每两三一二零几个份种也又而并将已未很最更再还都只就才者地得们它他她我你使让处里等条";
    const LEAD: &str =
        "来去使让把被在从向对由于其这那和与及或每两三四五六七八九十百千万几每条个只不";
    let mut chars: Vec<char> = run.chars().collect();
    while chars.len() > 1 && TRAIL.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() > 1 && LEAD.contains(chars[0]) {
        chars.remove(0);
    }
    chars.into_iter().collect()
}

/// 压缩版边界归一化（ac6-2，仅在 `NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT=on` 与
/// [`verbatim_candidate_nouns`] 使用）：
/// - 保留前导「来」（免把「来流/来流静压/来流动压」切毁为「流/流静压/流动压」），
///   补前导介词「给」；
/// - 仅在片段长度 ≥3（词干 ≥2 字）时剥除尾随方位助词「中/内/上/下」（如
///   「纹影图中」→「纹影图」、「贴壁薄层内」→「贴壁薄层」；双字词如「中心/管内/
///   以上/以下」不受影响）；
/// - 声明面（`strip_declaration_verb_prefix = true`）在片段长度 ≥3 时剥除前导
///   教学范围单字动词「教/做/判」（如「教纹影图灰度变化」→「纹影图灰度变化」、
///   「判分离点」→「分离点」；双字词不受影响）。
/// 只做首尾修剪，结果必为原文逐字子串。
fn normalize_run_compact(run: &str, strip_declaration_verb_prefix: bool) -> String {
    const TRAIL: &str = "的了是在着过和与及或把被从向到为以对之于之其这那无不可会要需每两三一二零几个份种也又而并将已未很最更再还都只就才者地得们它他她我你使让处里等条";
    const TRAIL_LOCATIVE: &str = "中内上下";
    const LEAD: &str =
        "去使让把被在从向对由于其这那和与及或每两三四五六七八九十百千万几每条个只不给";
    let mut chars: Vec<char> = run.chars().collect();
    while chars.len() > 1 && TRAIL.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() >= 3 && TRAIL_LOCATIVE.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() > 1 && TRAIL.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() > 1 && LEAD.contains(chars[0]) {
        chars.remove(0);
    }
    if strip_declaration_verb_prefix
        && chars.len() >= 3
        && matches!(chars[0], '教' | '做' | '判')
        // 「判X」复合真词(判据量/判据/判断/判定/判别/判读/判罚):「判」是词素
        // 不是范围动词,剥它必伤真词——「判据量指定」会被剁成「据量」。判定/
        // 判别/判读/判断已进粘连表由最长优先掩码先行切开,此处 guard 兜底;
        // 真正要剥的是「判分离点」这类「判+对象」声明(「分」不在 guard 集)。
        && !(chars[0] == '判' && matches!(chars[1], '据' | '断' | '定' | '别' | '读' | '罚'))
    {
        chars.remove(0);
    }
    chars.into_iter().collect()
}

/// 原子候选名词的边界归一化（ac6-2 严格版）：首尾剥除只用
/// [`STRICT_BOUNDARY_CHARS`]（纯虚字——「壁面法向」不剥「向」、「无量纲压强量」
/// 不剥「无」、「量纲一致」不剥「一」），另对 ≥3 字片段剥尾随方位助词
/// 中/内/上/下（「介质中」→「介质」；双字词「中心/管内/以上」不受影响）。
/// 只做首尾修剪，结果必为原文逐字子串。
fn normalize_candidate_noun(run: &str) -> String {
    const TRAIL_LOCATIVE: &str = "中内上下";
    let mut chars: Vec<char> = run.chars().collect();
    while chars.len() > 1 && STRICT_BOUNDARY_CHARS.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() >= 3 && TRAIL_LOCATIVE.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() > 1 && STRICT_BOUNDARY_CHARS.contains(chars[chars.len() - 1]) {
        chars.pop();
    }
    while chars.len() > 1 && STRICT_BOUNDARY_CHARS.contains(chars[0]) {
        chars.remove(0);
    }
    chars.into_iter().collect()
}

/// 评审候选词的逐字切片（u03，不掩码）：定义原文的**连续 CJK 段**逐段做
/// 边界归一化（[`normalize_run`]，剥首尾虚字只到剩 1 字为止——结果仍为原
/// 文逐字子串），去重保序。与 [`grounding_runs`] 的差别：不做已知词掩码
/// （候选词是评审的「照抄菜单」，不是缺口清单——挂号表常识/缺失行的
/// term 必须逐字取自定义原文，掩码残片会逼模型凭记忆复述定义，真机两次
/// 违约都死在这里）。
pub fn verbatim_cjk_candidates(definition: &str) -> Vec<String> {
    let mut runs: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in definition.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            cur.push(ch);
        } else if !cur.is_empty() {
            runs.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        runs.push(cur);
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for run in &runs {
        let norm = normalize_run(run);
        if !norm.is_empty() && seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    out
}

/// 挂号表原子候选名词抽取（ac6-2；仅在 `NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS=on`
/// 时由 `provenance_candidates_block` 消费，缺省 off 走 [`verbatim_cjk_candidates`]）：
/// 不掩码领域概念（挂号表需要列出定义里的全部概念名词，包含已教/自教/常识/缺失），
/// 仅按标点/非 CJK、[`STRICT_BOUNDARY_CHARS`]（严格无歧义边界——不用激进的
/// [`FUNCTION_CHARS`]，免得「向/无/一/正/能」等术语语素把「切向应力/无量纲压强量/
/// 正则表达式」剁碎）与领域无关元语言动词（[`COMPACT_GLUE_WORDS`] ∪
/// [`CANDIDATE_META_VERBS`]）把 20+ 字长分句拆成独立名词/短语，经
/// [`normalize_candidate_noun`] 首尾修剪并滤去单字与纯虚字串，去重保序。
/// 不变量：返回的每一条候选词都是 `definition` 的严格逐字子串（100% 过 `term_grounded`）。
pub fn verbatim_candidate_nouns(definition: &str) -> Vec<String> {
    let splitters: Vec<String> = COMPACT_GLUE_WORDS
        .iter()
        .chain(CANDIDATE_META_VERBS.iter())
        .map(|w| (*w).to_owned())
        .collect();
    mask_and_split_runs(definition, &splitters, RunSplitMode::CandidateNouns)
        .into_iter()
        .filter(|cand| {
            cand.chars().count() >= 2 && !cand.chars().all(|ch| FUNCTION_CHARS.contains(ch))
        })
        .collect()
}

/// 自指:定义里出现自身正名(ISO 704 禁止;这里只做精确包含,调用方传正名即可)。
pub fn self_references(concepts: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (name, def) in concepts {
        if !name.is_empty() && def.contains(name.as_str()) {
            out.push(name.clone());
        }
    }
    out
}

/// 两两互指(A 定义含 B、B 定义含 A);返回 (name_a, name_b) 且 a < b 去重。
pub fn mutual_cycles(concepts: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, (a, def_a)) in concepts.iter().enumerate() {
        for (j, (b, def_b)) in concepts.iter().enumerate() {
            if j <= i || a == b {
                continue;
            }
            let a_hits_b = def_a.contains(b.as_str());
            let b_hits_a = def_b.contains(a.as_str());
            if a_hits_b && b_hits_a {
                let (x, y) = if a < b {
                    (a.clone(), b.clone())
                } else {
                    (b.clone(), a.clone())
                };
                out.push((x, y));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 夹具（learnhub 原样移植）：编译期嵌入，测试零运行时文件依赖。
    const PHILOSOPHY_FIXTURE: &str =
        include_str!("../../../../../docs/research/fixtures/learning/philosophy-intro/case.json");
    const RUST_FIXTURE: &str =
        include_str!("../../../../../docs/research/fixtures/learning/rust-ownership/case.json");

    /// u03 评审候选词（不掩码切片）：定义原文的连续 CJK 段逐段边界归一化，
    /// 去重保序——常识/缺失行的 term 必须逐字取自定义原文，评审的「照抄
    /// 菜单」由此机械切出（真机两次挂号表违约都死在「掩码残片上凭记忆
    /// 复述定义」：滤杯循环自证、「可溶物质」案）。
    #[test]
    fn verbatim_cjk_candidates_slice_runs_dedup_and_keep_order() {
        let cands = verbatim_cjk_candidates("所有权不变式下多读一写：引用随作用域在编译期检查。");
        assert_eq!(
            cands,
            vec!["所有权不变式下多读一写", "引用随作用域在编译期检查"],
            "标点是段界；长段整段保留（不掩码）；顺序 = 原文出现序"
        );
        // 同词多段去重保序；边界虚字剥到剩 1 字为止（仍是原文逐字子串——
        // normalize_run 的 LEAD 表不含「的」，只剥尾部的「是」）。
        assert_eq!(verbatim_cjk_candidates("滤杯。滤杯"), vec!["滤杯"], "同词跨段去重按首现保序");
        assert_eq!(
            verbatim_cjk_candidates("的研磨度是"),
            vec!["的研磨度"],
            "边界虚字剥除后仍为原文逐字子串"
        );
        let cands = verbatim_cjk_candidates("滤杯承装咖啡粉，滤杯注水。");
        assert_eq!(
            cands,
            vec!["滤杯承装咖啡粉", "滤杯注水"],
            "两段不同即都保留，顺序 = 原文出现序"
        );
    }

    /// u03 候选词：无 CJK / 空定义 → 空表（不渲染空行）。
    #[test]
    fn verbatim_cjk_candidates_empty_without_cjk() {
        assert!(verbatim_cjk_candidates("").is_empty());
        assert!(verbatim_cjk_candidates("pH 7.4, 25C").is_empty());
    }

    fn contains(cands: &[String], want: &str) -> bool {
        cands.iter().any(|c| c == want)
    }

    fn fixture_concepts(raw: &str) -> Vec<(String, String)> {
        let doc: serde_json::Value = serde_json::from_str(raw).expect("夹具可解析");
        doc["concepts"]
            .as_array()
            .expect("concepts 数组")
            .iter()
            .map(|c| {
                (
                    c["name"].as_str().unwrap_or_default().to_string(),
                    c["definition"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    fn def_of<'a>(concepts: &'a [(String, String)], name: &str) -> &'a str {
        concepts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.as_str())
            .unwrap_or_else(|| panic!("夹具缺概念:{name}"))
    }

    fn allowed(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| s.to_string()).collect()
    }

    /// 数学回归:三角形定义的构件词必须全部成为候选(1–4 字全覆盖)。
    #[test]
    fn triangle_candidates_include_constituent_nouns() {
        let def = "由三条线段首尾顺次相接围成的图形；三条线段是它的边，相邻两边在顶点处夹出的角是它的内角，每个三角形有三条边和三个内角。";
        let cands = candidate_terms(def, &["三角形".to_string()]);
        for want in ["线段", "内角", "顶点", "图形", "边", "角", "相邻"] {
            assert!(
                contains(&cands, want),
                "{want} 须是候选:{:?}",
                &cands[..cands.len().min(30)]
            );
        }
        // 纯虚字组合与虚字单字不进候选
        assert!(!contains(&cands, "的了"));
        assert!(!contains(&cands, "的"));
    }

    /// 已知词不再候选;其超串保留(整数在册,整数加法未在册 → 候选)。
    #[test]
    fn known_words_are_not_candidates_but_their_expansions_are() {
        let def = "整数加法是把两个整数合并成一个数的运算。";
        let cands = candidate_terms(def, &["整数".to_string(), "加法".to_string()]);
        assert!(!contains(&cands, "整数"), "在册词不是候选");
        assert!(!contains(&cands, "加法"), "在册词不是候选");
        assert!(contains(&cands, "整数加法"), "已知词的超串是候选");
    }

    /// Rust 夹具:自指(所有权)与互指环(借用↔所有权)被抓住;借用定义的候选
    /// 含 所有权/引用(单字歧义语素不再拆碎它们)。
    #[test]
    fn rust_fixture_checks() {
        let concepts = fixture_concepts(RUST_FIXTURE);
        assert_eq!(
            self_references(&concepts),
            vec!["所有权".to_string()],
            "自指须点名"
        );
        assert_eq!(
            mutual_cycles(&concepts),
            vec![("借用".to_string(), "所有权".to_string())],
            "互指环须点名"
        );
        let def = def_of(&concepts, "借用");
        let cands = candidate_terms(def, &[]);
        assert!(contains(&cands, "所有权"), "所有权须是候选:{cands:?}");
        assert!(contains(&cands, "引用"), "引用须是候选");
        assert!(contains(&cands, "临时"), "临时须是候选");
    }

    /// 哲学夹具:自指(怀疑论)与互指环(实体↔属性);属性定义的候选含 实体/述说。
    #[test]
    fn philosophy_fixture_checks() {
        let concepts = fixture_concepts(PHILOSOPHY_FIXTURE);
        assert_eq!(
            self_references(&concepts),
            vec!["怀疑论".to_string()],
            "自指须点名"
        );
        assert_eq!(
            mutual_cycles(&concepts),
            vec![("实体".to_string(), "属性".to_string())],
            "互指环须点名"
        );
        let def = def_of(&concepts, "属性");
        let cands = candidate_terms(def, &[]);
        assert!(contains(&cands, "实体"), "实体须是候选:{cands:?}");
        assert!(contains(&cands, "述说"), "述说须是候选");
    }

    /// 接地点名:三角形的构件词逐个露出为片段——单字歧义不吞并、
    /// 尾随虚词被剥(顶点处→顶点)。
    #[test]
    fn grounding_runs_expose_uncovered_constituent_nouns() {
        let def = "由三条线段首尾顺次相接围成的图形；三条线段是它的边，相邻两边在顶点处夹出的角是它的内角，每个三角形有三条边和三个内角。";
        let known = allowed(&[
            "三角形",
            "由",
            "三",
            "条",
            "首尾",
            "顺次",
            "相接",
            "围成",
            "的",
            "是",
            "它",
            "相邻",
            "两边",
            "在",
            "处",
            "夹出",
            "每个",
            "和",
            "有",
            "个",
        ]);
        let runs = grounding_runs(def, &known);
        for want in ["线段", "内角", "顶点", "图形", "边", "角"] {
            assert!(
                runs.iter()
                    .any(|r| r.contains(want) || want.contains(r.as_str())),
                "{want} 须出现在点名片段(或其子串):{runs:?}"
            );
        }
    }

    /// 已知词覆盖处不点名:全部覆盖 = 零片段。
    #[test]
    fn fully_grounded_definition_yields_no_fragments() {
        let def = "整数加法是把两个整数合并成一个数的运算。";
        let known = allowed(&[
            "整数",
            "加法",
            "是把",
            "两个",
            "合并成",
            "一个",
            "数的",
            "运算",
        ]);
        assert!(grounding_runs(def, &known).is_empty());
    }

    /// 歧义单字不作掩码:已知「所有」时,「所有权」仍整段露出(不被 所/有 拆碎)。
    #[test]
    fn ambiguous_single_chars_do_not_mask() {
        let def = "对所有权的排他支配。";
        let known = allowed(&["所有", "对", "的", "支配"]);
        let runs = grounding_runs(def, &known);
        assert!(
            runs.iter().any(|r| r.contains("权")),
            "权 须在片段中:{runs:?}"
        );
        assert!(
            !runs.iter().any(|r| r == "所有"),
            "已知词「所有」覆盖处不点名:{runs:?}"
        );
    }

    /// 单字只作边界 token(acceptance:内角不被 内+角 吃掉):在册单字
    /// 「内」「角」不掩码——「内角」仍以完整片段露出。
    #[test]
    fn known_single_chars_do_not_swallow_compound_terms() {
        let def = "三角形的内角和是 180 度。";
        let known = allowed(&["内", "角", "三"]);
        let runs = grounding_runs(def, &known);
        assert!(
            runs.iter().any(|r| r.contains("内角")),
            "内角 不被单字 内/角 吞掉:{runs:?}"
        );
    }

    /// 最长优先:同一位置同时命中长短两词时,长词整体掩码、零残留
    /// (短词优先会把长词拆出尾巴)。
    #[test]
    fn longest_known_word_masks_first() {
        let def = "整数加法满足交换律。";
        let known = allowed(&["整数", "整数加法", "交换"]);
        let runs = grounding_runs(def, &known);
        assert!(
            !runs.iter().any(|r| r.contains("整数加法")),
            "长词整体覆盖,不再留尾巴:{runs:?}"
        );
        assert!(
            !runs.iter().any(|r| r.contains("加法")),
            "长词优先掩盖后,其子串不二次露出:{runs:?}"
        );
    }

    // ── ac6-2:压缩切词的声明面前缀剥除——剥「教/做/判」范围动词,不伤
    //    「判X」复合真词(A3 真机夹具:目标「判据量指定」曾被剁成「据量」)。

    #[test]
    fn ac6_compact_declaration_face_strips_scope_verbs_but_keeps_pan_compounds() {
        // 真范围动词:剥(「判分离点」→「分离点」、「教层流」→「层流」)。
        assert_eq!(normalize_run_compact("判分离点", true), "分离点");
        assert_eq!(normalize_run_compact("教层流", true), "层流");
        assert_eq!(normalize_run_compact("做风洞", true), "风洞");
        // 「判X」复合真词:不剥——「判据量」是 A3 挂号表真词(检验判据量/
        // 压力类判据量/判据量指定三形态全部归档),剥成「据量」即真词丢失。
        assert_eq!(
            normalize_run_compact("判据量", true),
            "判据量",
            "「判据」复合真词不得被剥成「据量」"
        );
        assert_eq!(normalize_run_compact("判罚尺度", true), "判罚尺度");
        // 「判断」已进粘连表(掩码先行),这里兜底双保险。
        assert_eq!(
            normalize_run_compact("判断压缩性", true),
            "判断压缩性",
            "「判断」真词由粘连表掩码切开,前缀剥除不伤"
        );
        // 尾随方位助词只对 ≥3 字剥(双字真词「中心/管内」不受影响)。
        assert_eq!(normalize_run_compact("纹影图中", true), "纹影图");
        assert_eq!(normalize_run_compact("贴壁薄层内", true), "贴壁薄层");
        assert_eq!(normalize_run_compact("中心", true), "中心");
        assert_eq!(normalize_run_compact("管内", true), "管内");
        // 定义面(strip=false)完全不剥前缀。
        assert_eq!(normalize_run_compact("判据量", false), "判据量");
        // 压缩臂 off 路径(基线 normalize_run)不含「判」,逐字节不变。
        assert_eq!(normalize_run("判据量指定"), "判据量指定");
    }

    // ── ac6-2:原子候选名词跨域术语存活——严格无歧义边界字符集让「向/无/一」
    //    等术语语素绝不作切点,空气动力学与数据库/软件域真词零剁碎。

    /// 断言:候选词表里每一条都是定义原文的严格逐字子串(挂号表照抄菜单的
    /// 逐字不变量),且目标真词以独立候选或更长候选的逐字子串形态存活。
    fn assert_candidates_preserve(definition: &str, terms: &[&str]) -> Vec<String> {
        let cands = verbatim_candidate_nouns(definition);
        assert!(!cands.is_empty(), "定义「{definition}」应切出候选");
        for cand in &cands {
            assert!(
                cand.chars().count() >= 2,
                "候选词不得残留单字:{cands:?}"
            );
            assert!(
                definition.contains(cand.as_str()),
                "候选词「{cand}」必须是定义原文的严格逐字子串:{cands:?}"
            );
        }
        for term in terms {
            assert!(
                cands.iter().any(|c| c.contains(term)),
                "跨域真词「{term}」被切词剁碎!候选={cands:?}"
            );
        }
        cands
    }

    /// 空气动力学域(真机 SWBLI 夹具中实际出现的术语形态):「切向应力/壁面
    /// 法向/流向位置/无滑移条件/量纲一致/无量纲压强量」——激进 FUNCTION_CHARS
    /// 会把「向/无/一」当切点(真机观测:切|应力、内流速沿壁面法、量纲压强量)。
    #[test]
    fn ac6_candidate_nouns_preserve_aerodynamics_terms() {
        let def = "壁面满足无滑移条件的边界层内，流体沿壁面法向的速度梯度决定壁面切向应力，实验测量压强系数沿流向位置变化的曲线，除以来流动压构成无量纲压强量，与原压强量纲一致。";
        let cands = assert_candidates_preserve(
            def,
            &[
                "无滑移条件",
                "壁面法向",
                "切向应力",
                "压强系数",
                "流向位置",
                "来流动压",
                "无量纲压强量",
                "量纲一致",
            ],
        );
        // 关键真词进一步要求独立成条(不只是长串子串),模型可直接点选照抄。
        for atomic in ["无滑移条件", "无量纲压强量"] {
            assert!(
                cands.iter().any(|c| c == atomic),
                "「{atomic}」应被元语言动词/虚字切成独立候选:{cands:?}"
            );
        }
    }

    /// 数据库/软件域(用户真实学习领域):「执行计划/行版本/读写集/写偏斜」
    /// 不得被元语言动词剁碎——尤其「执行」已从 CANDIDATE_META_VERBS 移除
    /// (执行计划/执行器/执行流是软件域复合真词,A3 归档在案)。
    #[test]
    fn ac6_candidate_nouns_preserve_database_software_terms() {
        let def = "查询优化器为每条查询选取执行计划，存储引擎基于行版本实现多版本并发控制，并发事务的读写集与写偏斜检测共同保证隔离性。";
        let cands = assert_candidates_preserve(
            def,
            &["执行计划", "行版本", "读写集", "写偏斜", "并发控制", "隔离性"],
        );
        for atomic in ["执行计划", "行版本", "读写集"] {
            assert!(
                cands.iter().any(|c| c == atomic),
                "「{atomic}」应被「选取/实现」等元语言动词切成独立候选:{cands:?}"
            );
        }
        // 「正则表达式」钉:软件域高频术语,「正/则」绝不能当边界字。
        let re_def = "编译器用正则表达式描述词法规则，记作 RE。";
        let re_cands = assert_candidates_preserve(re_def, &["正则表达式"]);
    }
}
