//! 图课课时动笔前的联网参考来源检索（ac16，ADR-0021 参考锚定）：查询词
//! 机械派生（零模型自由；round 2 英文优先 + 课程语境词）→ 进程级节流/冷却
//! （DDG 按 IP 反爬）→ 文件缓存 → 搜索 + 相关性门 + 三级分级（只注入
//! ①官方文档 ②百科）→ 预算优先序：搜索 → ①级命中取全文 → en 百科直查
//! → zh 百科直查回退 → 搜索里的百科命中经取页缝兜底，每步按词条截段。
//! 任何一步失败都降级为「更少的片段」，绝不阻断课时生成（fail-open）；
//! 全程读数落
//! `{data_dir}/observation/learning-live/<YYYY-MM-DD>/lesson-sources.jsonl`
//! （每课一行，含注入片段全文——复审要做「依据在资料里」的归属）。
//!
//! 纪律（票面 Q52–Q54 + round 2 覆盖迭代）：
//! - **每课只搜一次**，查询词 = 英文别名（过滤缩写/短词，多词优先）+
//!   课程语境词（标题/目标/基础声明里的拉丁词元 ≤ 2 个）；别名池全空 =
//!   课时标题的概念短形；机械拼装、零模型自由；
//! - **同一查询词不再重复搜**（缓存命中 = 零网络，重写/重试/对照实验复用）；
//! - **挑战页 ≠ 零结果**：`WebError::Challenge`（flowy-web ac16 修复）触发
//!   10 分钟冷却，冷却期内不再发搜索；
//! - **严格相关性门**：命中的标题或摘要出现本课时概念名/别名（分隔符
//!   归一化）才算相关，没有贴切命中就不塞资料；
//! - **百科直查优先于搜索命中**：en 按拉丁别名（健全性 v2：多词词元或
//!   ≥ 5 字符单词元）、en 全部落空回退 zh 正名短形；搜索里的百科命中
//!   只在直查未覆盖同一词条时经取页缝兜底（真机 round 1 读数：求值策略/
//!   引用计数的正身条目就在命中里）；
//! - **不新建数据库表**：缓存住数据目录下的文件（本票不动迁移）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use flowy_web::provider::SearchProvider;
use flowy_web::{SearchHit, SearchQuery, SearchResult, WebError};
use url::Url;

use crate::generation::{
    GROUNDING_SUPPLEMENT_MAX_BYTES, GROUNDING_TOTAL_MAX_BYTES, GROUNDING_TRUNCATION_MARKER,
};
use crate::lesson_draft::{LessonExcerpt, SourceTier};

/// 两次搜索的最小间隔（ac16 实测值：间隔 20 s 连发全成功；5–7 s 立刻被封）。
pub const LESSON_SOURCE_SEARCH_MIN_INTERVAL: Duration = Duration::from_secs(20);

/// 挑战页（被封）后的冷却时长（票面 Q52：≥ 10 分钟）——冷却期内不再发搜索。
pub const LESSON_SOURCE_COOLDOWN: Duration = Duration::from_secs(10 * 60);

/// 检索整步的墙钟预算（票面 Q52：≤ 30 s）——各阶段到点降级，不阻断课时生成。
pub const LESSON_SOURCE_STEP_BUDGET: Duration = Duration::from_secs(30);

/// 单页抓取超时（实现选值——票面 Q53 只给「403 / 超时 / 超限跳过」的
/// 跳过语义，未定数值；8 s 保证单页最坏情形也吃不满 30 s 步预算。维基
/// API 同一上限）。
pub const LESSON_SOURCE_PAGE_TIMEOUT: Duration = Duration::from_secs(8);

/// 单页体积上限（实现选值——同 Q53 的「超限跳过」授权：超限页跳过并
/// 留痕，不取半页；2 MiB 是官方文档页的宽松上界）。
pub const LESSON_SOURCE_PAGE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// 取全文的 ① 级命中页数上限（票面 Q53：排名靠前的 1–3 页）。
pub const LESSON_SOURCE_PAGE_MAX_HITS: usize = 3;

/// 百科直查的概念数上限（teaches 概念通常 1–3 个，封顶防扇出）。
pub const LESSON_SOURCE_WIKI_MAX_TERMS: usize = 3;

/// 查询词里概念英文词的拼入上限（round 2：英文优先——缩写与短词过滤后
/// 的别名池取前三个）。
pub const LESSON_SOURCE_QUERY_MAX_TERMS: usize = 3;

/// 查询词里课程语境词的拼入上限（round 2：课程标题/目标/基础声明里的
/// 拉丁词元，如 `MySQL` / `InnoDB`——把引擎与语言名机械带进查询。
/// **round 2 补丁：2 → 3**——MVCC 课程的标题/目标出 `MVCC`、基础声明出
/// `MySQL`/`InnoDB`，cap 2 会把最具体的 `InnoDB` 挤掉，而正是它让厂商
/// 文档浮出）。
pub const LESSON_SOURCE_CONTEXT_MAX_TERMS: usize = 3;

/// 文件缓存根（数据目录下；`{search,wiki,page}/<sha256 归一化键>.json`）。
pub const LESSON_SOURCE_CACHE_DIR: &str = "learning-web-cache";

/// 维基百科 API（英语维基；`action=query` 两段式：search → extracts）。
/// 维基百科 API 主机（round 2：en 直查为主、zh 回退——`{lang}.wikipedia.org`
/// 同一 `action=query` 两段式：search → extracts）。
fn wikipedia_api(lang: WikiLang) -> &'static str {
    match lang {
        WikiLang::En => "https://en.wikipedia.org/w/api.php",
        WikiLang::Zh => "https://zh.wikipedia.org/w/api.php",
    }
}

/// 维基 API 的 User-Agent（Wikimedia 政策要求描述性 UA 带联系方式）。
const WIKIPEDIA_USER_AGENT: &str = "FlowyLearning/0.1 (+https://github.com/flowy)";

/// 官方文档与标准的主机后缀清单（①级分级的实现选单——票面 Q54 只定
/// 「官方文档与标准（含厂商文档）」的级别语义，未定站点清单；本清单是
/// ac16 探针实测到的已证实形态，**文档化常量而非穷举**——没进清单的
/// 权威站点落 ③级被丢弃，读数看得见，第二轮按读数增补；`.edu`/`.gov`
/// 后缀同理按级别语义归入 ①级）。匹配 = 主机名等于后缀或以 `.后缀`
/// 结尾（后缀边界对齐，`evil-mysql.com` 不撞 `mysql.com`）。
pub const OFFICIAL_HOST_SUFFIXES: &[&str] = &[
    // 数据库厂商
    "postgresql.org", "mysql.com", "mariadb.com", "oracle.com", "sqlite.org",
    "redis.io", "mongodb.com",
    // 语言与运行时
    "python.org", "go.dev", "rust-lang.org", "docs.rs", "nodejs.org", "gnu.org",
    "kernel.org",
    // Web 标准
    "w3.org", "ietf.org", "iso.org", "ieee.org", "ecma-international.org",
    "open-std.org",
    // 平台与服务器厂商
    "microsoft.com", "mozilla.org", "nginx.org", "apache.org",
    "aws.amazon.com", "cloud.google.com",
];

/// 注入时钟（ac16：节流/冷却测试不睡真时钟）。生产 = `system_clock()`。
pub type LessonSourceClock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// 生产时钟（真实墙钟）。
pub fn system_clock() -> LessonSourceClock {
    Arc::new(Instant::now)
}

// ── 进程级节流/冷却状态 ─────────────────────────────────────────────────
// DDG 反爬按 IP 计——状态进程全域，不随服务实例或课程走。测试经
// [`reset_pacing_for_tests`] + `#[serial]` 归零（进程全局态仓库铁律）。

#[derive(Default)]
struct LessonSourcePacing {
    /// 上次实际发出搜索的时刻（发送前写入；缓存命中不写——零网络）。
    last_search_at: Option<Instant>,
    /// 冷却截止时刻（挑战页后写入）；`now < cooldown_until` = 拒搜。
    cooldown_until: Option<Instant>,
}

static LESSON_SOURCE_PACING: OnceLock<Mutex<LessonSourcePacing>> = OnceLock::new();

fn pacing() -> &'static Mutex<LessonSourcePacing> {
    LESSON_SOURCE_PACING.get_or_init(|| Mutex::new(LessonSourcePacing::default()))
}

/// 测试辅助面：进程级节流状态归零（产品代码不调用）。
#[cfg(test)]
pub(crate) fn reset_pacing_for_tests() {
    *pacing().lock().expect("lesson source pacing lock poisoned") = LessonSourcePacing::default();
}

/// 搜索节流判定 + 占锚（P2 加固：判定与锚点写入在**同一把锁内**原子完成
/// ——「门到发」竞态不复存在：两个并发课时不可能都读到放行）。冷却期内
/// = [`SendGate::Cooldown`]；距上次搜索不足最小间隔 = [`SendGate::Wait`]
/// （等多久由调用方对照步预算决定等还是放弃；等待**不占锚**——重判通过
/// 才占）；放行时锚点已在本函数内占下。只被「真发搜索」路径调用——缓存
/// 命中零网络，不进本函数、不占锚。
#[derive(Debug, Clone, PartialEq, Eq)]
enum SendGate {
    /// 放行（锚点已占——本课时即将真发搜索）。
    Proceed,
    /// 间隔未满：等这么久后重判（本次未占锚）。
    Wait(Duration),
    /// 冷却期内（不占锚）。
    Cooldown,
}

fn reserve_send_slot(now: Instant, state: &mut LessonSourcePacing) -> SendGate {
    if let Some(until) = state.cooldown_until && now < until {
        return SendGate::Cooldown;
    }
    if let Some(last) = state.last_search_at {
        let elapsed = now.saturating_duration_since(last);
        if elapsed < LESSON_SOURCE_SEARCH_MIN_INTERVAL {
            return SendGate::Wait(LESSON_SOURCE_SEARCH_MIN_INTERVAL - elapsed);
        }
    }
    // 放行即占锚（同一锁内——预约即权利，后续无「占而不用」路径：
    // 进本函数前缓存未命中已成立，锚点被消费的搜索必然发出）。
    state.last_search_at = Some(now);
    SendGate::Proceed
}

// ── 查询词机械派生 ──────────────────────────────────────────────────────

/// 派生结果（[`derive_lesson_source_terms`]）：搜索查询词 + 相关性门词条 +
/// 百科直查词。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LessonSourceTerms {
    /// 每课一次的搜索查询词（round 2：英文别名优先 + 课程语境词；别名池
    /// 全空时退化为课时标题的概念短形——「：」前的部分）。
    pub search_query: String,
    /// 进查询词的英文别名（过滤缩写/短词后、多词优先，[`journal_record`]
    /// 的 `query_terms` 字段）。
    pub query_terms: Vec<String>,
    /// 进查询词的课程语境词（课程标题/目标/基础声明里的拉丁词元，
    /// `context_terms` 字段）。
    pub context_terms: Vec<String>,
    /// 相关性门词条（概念正名 + 全部别名，中英皆收——命中判定用）。
    pub gate_terms: Vec<String>,
    /// en 百科直查词（拉丁别名过健全性 v2，多词优先；`wiki_terms` 字段）。
    pub wiki_terms: Vec<String>,
    /// zh 回退直查词（中文正名短形——en 全部落空才逐词直查）。
    pub wiki_zh_terms: Vec<String>,
    /// 全部 taught 正名的概念短形（round 2 补丁：CJK 分支查询的标题锚——
    /// snippet 命中不足以证明同题）。
    pub concept_short_names: Vec<String>,
}

/// 维基语言（round 2：en 直查为主、zh 回退；同一 API 形状、不同主机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WikiLang {
    En,
    Zh,
}

impl WikiLang {
    /// 留痕行 `wiki[].lang` 字段值。
    pub fn as_str(&self) -> &'static str {
        match self {
            WikiLang::En => "en",
            WikiLang::Zh => "zh",
        }
    }
}

/// 拉丁词判定：全 ASCII 且至少含一个字母/数字（纯标点不算可检索词）。
fn is_latin_term(term: &str) -> bool {
    let term = term.trim();
    !term.is_empty()
        && term.chars().all(|c| c.is_ascii())
        && term.chars().any(|c| c.is_ascii_alphanumeric())
}

/// 词元切分（检索/语境词共用）：按非字母数字切，只留非空 ASCII 字母数字
/// 词元。
fn ascii_tokens(raw: &str) -> Vec<&str> {
    raw.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect()
}

/// 纯缩写判定（round 2 查询词过滤）：所有词元 ≤ 3 字符（`SI` ✗、
/// `MVCC`——单词元 4 字符——不算）。
fn is_pure_abbreviation(term: &str) -> bool {
    let tokens = ascii_tokens(term);
    !tokens.is_empty() && tokens.iter().all(|token| token.chars().count() <= 3)
}

/// 多词判定（round 2 排序优先级）：按非字母数字切分 ≥ 2 个词元（连字符
/// 与空格同权——`first-updater-wins` 与「write skew」都是多词）。
fn is_multi_word(term: &str) -> bool {
    ascii_tokens(term).len() >= 2
}

/// 课时标题的概念短形（round 2）：首个「：」或 `:` 之前的文本（无冒号 =
/// 全标题）；trim 后去空。
fn short_concept_part(lesson_title: &str) -> String {
    let trimmed = lesson_title.trim();
    let cut = trimmed
        .find('：')
        .or_else(|| trimmed.find(':'))
        .unwrap_or(trimmed.len());
    trimmed[..cut].trim().to_owned()
}

/// 课程语境词收割（round 2）：课程标题 → 目标 → 基础声明依序扫描，收
/// ≥ 3 字符、**含至少一个字母**的 ASCII 词元——不在别名池（大小写不敏感）、
/// 去重（大小写不敏感）、按出现顺序，封顶 [`LESSON_SOURCE_CONTEXT_MAX_TERMS`]。
/// **垃圾过滤**（round 2 评审）：URL 片段（`https` / `com` / `www`）先整体
/// 剥掉，纯数字（`1999`）不收——语境词要进搜索查询，垃圾词会稀释查询。
fn harvest_context_tokens(
    sources: &[&str],
    alias_pool: &[String],
    cap: usize,
) -> Vec<String> {
    let excluded = |token: &str| {
        alias_pool
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(token))
    };
    let mut out: Vec<String> = Vec::new();
    for source in sources {
        let stripped = strip_url_like(source);
        for token in ascii_tokens(&stripped) {
            if token.chars().count() < 3 {
                continue;
            }
            // 纯数字 / 无论文/数字混合的串不进查询（评审：`1999`、`123abc`
            // 之外还要求含字母——`2PL` 含字母，合法）。
            if !token.chars().any(|c| c.is_ascii_alphabetic()) {
                continue;
            }
            if excluded(token) || out.iter().any(|existing| existing.eq_ignore_ascii_case(token))
            {
                continue;
            }
            out.push(token.to_owned());
            if out.len() >= cap {
                return out;
            }
        }
    }
    out
}

/// URL 片段剥离（语境词垃圾过滤）：`http(s)://…`、`www.…` 到下一个空白为止；
/// 其余原文照留——只去显然不是概念名的 URL 噪声。
fn strip_url_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for token in raw.split_whitespace() {
        let lower = token.to_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("www.")
        {
            continue;
        }
        out.push_str(token);
        out.push(' ');
    }
    out
}

/// 查询词机械派生（票面设计第 1 步，确定性、零模型自由；round 2 英文优先
/// ——真机 round 1 读数：全中文长标题 + 别名混拼的查询带回来的是内容农场）：
/// - **别名池** = teaches 概念 ∪ 概念面的全部拉丁别名（去重大小写不敏感）；
///   过滤纯缩写（所有词元 ≤ 3 字符，如 `SI`）与总长 < 4 字符的词，多词
///   优先，取前 [`LESSON_SOURCE_QUERY_MAX_TERMS`] 个为 `query_terms`；
/// - **课程语境词** = 课程标题/目标/基础声明里 ≥ 3 字符的拉丁词元（不在
///   别名池、去重、按出现顺序），取前 [`LESSON_SOURCE_CONTEXT_MAX_TERMS`]
///   个为 `context_terms`；
/// - **查询** = 别名 + 语境词（有空格连接；别名池非空时**不含中文标题**）；
///   别名池全空 = 查询退化为课时标题的概念短形（首个「：」/`:` 前的部分）；
/// - 相关性门词条 = 正名 + 全部别名（中英皆收，与 round 1 一致——命中
///   判定不受查询词收窄影响）；
/// - en 百科直查词 = 别名池过健全性 v2（多词优先）；zh 回退词 = 非拉丁
///   正名的短形（en 全部落空才逐词直查）。
pub fn derive_lesson_source_terms(
    input: &LessonSourceInput<'_>,
    teaches_tiers: &[(String, String)],
    aliases: &[(String, Vec<String>)],
) -> LessonSourceTerms {
    // 正名有序并集（teaches 在前——档位面是教学主体；概念面补漏）。
    let mut names: Vec<String> = Vec::new();
    for (name, _) in teaches_tiers {
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    for (name, _) in aliases {
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    // 相关性门词条 = 正名 + 全部别名（大小写不敏感命中；与查询词收窄无关）。
    let mut gate_terms = names.clone();
    for (_, name_aliases) in aliases {
        for alias in name_aliases {
            let alias = alias.trim();
            if !alias.is_empty() {
                gate_terms.push(alias.to_owned());
            }
        }
    }
    // 拉丁别名池（全部别名，去重大小写不敏感、保序）。
    let mut latin_pool: Vec<String> = Vec::new();
    for (_, name_aliases) in aliases {
        for alias in name_aliases {
            let alias = alias.trim();
            if is_latin_term(alias)
                && !latin_pool.iter().any(|existing| existing.eq_ignore_ascii_case(alias))
            {
                latin_pool.push(alias.to_owned());
            }
        }
    }
    // 查询词 = 池过滤（去纯缩写/短词）+ 多词优先，cap 3。
    let mut query_terms: Vec<String> = latin_pool
        .iter()
        .filter(|alias| !is_pure_abbreviation(alias) && alias.chars().count() >= 4)
        .cloned()
        .collect();
    query_terms.sort_by_key(|alias| !is_multi_word(alias));
    query_terms.truncate(LESSON_SOURCE_QUERY_MAX_TERMS);
    // 课程语境词（标题 → 目标 → 基础声明），cap 3。**只在别名分支拼进
    // 查询**：短形分支不拼语境词（留痕也只报拼进去的——评审：报未应用的
    // 语境词会误导读数）。
    let context_terms = if query_terms.is_empty() {
        Vec::new()
    } else {
        harvest_context_tokens(
            &[input.course_title, input.course_goal, input.learner_basis],
            &latin_pool,
            LESSON_SOURCE_CONTEXT_MAX_TERMS,
        )
    };
    // 查询：别名非空 = 别名 + 语境词（零中文）；全空 = 概念短形（仅此）。
    let mut parts: Vec<&str> = query_terms.iter().map(String::as_str).collect();
    parts.extend(context_terms.iter().map(String::as_str));
    let search_query = if query_terms.is_empty() {
        short_concept_part(input.lesson_title)
    } else {
        parts.join(" ")
    };
    // en 百科直查词 = 池过健全性 v2，多词优先，cap 3；zh 回退词 = 非拉丁
    // 正名的短形，cap 3。
    let mut wiki_terms: Vec<String> = latin_pool
        .iter()
        .filter(|alias| wikipedia_term_is_concept_like(alias))
        .cloned()
        .collect();
    wiki_terms.sort_by_key(|alias| !is_multi_word(alias));
    wiki_terms.truncate(LESSON_SOURCE_WIKI_MAX_TERMS);
    let mut wiki_zh_terms: Vec<String> = names
        .iter()
        .filter(|name| !is_latin_term(name))
        .map(|name| short_concept_part(name))
        .filter(|short| !short.is_empty())
        .collect();
    wiki_zh_terms.truncate(LESSON_SOURCE_WIKI_MAX_TERMS);
    // 概念短形（round 2 补丁）：CJK 分支查询的标题锚——去重保序。
    let mut concept_short_names: Vec<String> = Vec::new();
    for name in &names {
        let short = short_concept_part(name);
        if !short.is_empty() && !concept_short_names.contains(&short) {
            concept_short_names.push(short);
        }
    }
    LessonSourceTerms {
        search_query,
        query_terms,
        context_terms,
        gate_terms,
        wiki_terms,
        wiki_zh_terms,
        concept_short_names,
    }
}

// ── 三级分级 ────────────────────────────────────────────────────────────

/// 主机分级（纯函数）：官方清单（后缀边界对齐）+ `.edu`/`.gov` →
/// [`SourceTier::Official`]；wikipedia.org → [`SourceTier::Encyclopedia`]；
/// 其余 → [`SourceTier::General`]（只记录不注入）。
pub fn classify_hit_tier(url: &str) -> SourceTier {
    let host = Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default()
        .to_ascii_lowercase();
    if host.is_empty() {
        return SourceTier::General;
    }
    if host.ends_with(".edu") || host.ends_with(".gov") {
        return SourceTier::Official;
    }
    for suffix in OFFICIAL_HOST_SUFFIXES {
        if host == *suffix || host.ends_with(&format!(".{suffix}")) {
            return SourceTier::Official;
        }
    }
    if host == "wikipedia.org" || host.ends_with(".wikipedia.org") {
        return SourceTier::Encyclopedia;
    }
    SourceTier::General
}

/// 相关性门（纯函数，票面 Q48）：命中的标题或摘要出现本课时概念名/别名
/// 才算相关。两侧先做分隔符归一化（[`normalize_for_match`]：小写 + `-_.`
/// 折空格 + 空白折叠）再判包含——`write-skew` 与「write skew」同判；CJK
/// 词归一化后不变，子串语义照旧。
pub fn hit_is_relevant(hit: &SearchHit, gate_terms: &[String]) -> bool {
    matching_gate_term(hit, gate_terms).is_some()
}

/// 相关性门的命中词（第一个命中的门词条，归一化形态）：百科命中按词判
/// 「直查已覆盖」（round 2——`covered_by_direct_lookup` 的判据）。
fn matching_gate_term(hit: &SearchHit, gate_terms: &[String]) -> Option<String> {
    let title = normalize_for_match(&hit.title);
    let snippet = normalize_for_match(&hit.snippet);
    gate_terms
        .iter()
        .map(|term| normalize_for_match(term))
        .find(|term| {
            !term.is_empty() && (title.contains(term.as_str()) || snippet.contains(term.as_str()))
        })
}

/// 标题锚判定（round 2 补丁，真机一致性快照案：SQL Server「数据库快照」
/// 页的摘要带着「一致性快照」字样、页面本身与事务隔离无关）：命中标题
/// （归一化）含任一 taught 概念短形（归一化包含）。只用于 CJK 分支查询
/// （概念短形查询）的保留条件——摘要命中不足以证明同题；拉丁分支维持
/// 标题或摘要双通道。
fn hit_title_anchors_concept(hit: &SearchHit, concept_short_names: &[String]) -> bool {
    let title = normalize_for_match(&hit.title);
    concept_short_names.iter().any(|name| {
        let name = normalize_for_match(name);
        !name.is_empty() && title.contains(&name)
    })
}

/// 维基检索词健全性门 v2（round 2——v1 一刀切拒单词元，把 `mutex` /
/// `refcount` 这类可查词也挡在外面）：ASCII 字母/数字/连字符/空格，且
/// 「≥ 2 个词元（每词元 ≥ 2 字符）」或「单词元 ≥ 5 字符」。不过门跳过
/// 直查（留痕 reason = `term_not_concept_like`）。zh 词（非 ASCII）不走
/// 本门——它们是图登记表的正名短形，相关性门另判。
fn wikipedia_term_is_concept_like(term: &str) -> bool {
    if !term
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ' ')
    {
        return false;
    }
    let tokens: Vec<&str> = term
        .split(['-', ' '])
        .filter(|token| !token.is_empty())
        .collect();
    match tokens.len() {
        0 => false,
        1 => tokens[0].chars().count() >= 5,
        _ => tokens.iter().all(|token| token.chars().count() >= 2),
    }
}

/// 剥 HTML 标签（维基 `list=search` 的 snippet 带 `<span class=
/// "searchmatch">` 高亮标记——词元可能被标签切开，门前先剥）。
fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// 百科相关性门（纯函数，票面 Q48 同一把尺适用于百科直查——真机读数
/// 《Windows 10》案：松散搜索的首位不等于相关）：标题或摘要（剥标签后）
/// 含检索词（分隔符归一化包含）才算相关。标题命中优先、摘要命中其后，
/// 各自取排名最前的第一个；返回 (命中, 命中面) 供留痕（`matched_via`）。
fn pick_relevant_wikipedia_entry<'a>(
    hits: &'a [EncyclopediaSearchHit],
    term: &str,
) -> Option<(&'a EncyclopediaSearchHit, &'static str)> {
    let term = normalize_for_match(term);
    if term.is_empty() {
        return None;
    }
    for hit in hits {
        if normalize_for_match(&hit.title).contains(&term) {
            return Some((hit, "title"));
        }
    }
    for hit in hits {
        if normalize_for_match(&strip_html_tags(&hit.snippet)).contains(&term) {
            return Some((hit, "snippet"));
        }
    }
    None
}

// ── 文件缓存 ────────────────────────────────────────────────────────────

/// 归一化缓存键：首尾空白裁掉 + 空白串折叠成单空格 + 小写（同一查询词的
/// 重写/重试/对照实验都命中同一份缓存）。
fn normalize_cache_key(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn sha256_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// 缓存信封（票面指定形状：`{key, fetched_at, payload}`）。
#[derive(serde::Serialize, serde::Deserialize)]
struct CacheEnvelope {
    key: String,
    fetched_at: String,
    payload: serde_json::Value,
}

fn cache_path(data_dir: &Path, kind: &str, key: &str) -> PathBuf {
    data_dir
        .join(LESSON_SOURCE_CACHE_DIR)
        .join(kind)
        .join(format!("{}.json", sha256_hex(key)))
}

/// 缓存读（fail-open）：命中 = 零网络；任何损坏/缺失静默视为未命中。
fn cache_get(data_dir: &Path, kind: &str, key: &str) -> Option<serde_json::Value> {
    let raw = std::fs::read_to_string(cache_path(data_dir, kind, key)).ok()?;
    let envelope: CacheEnvelope = serde_json::from_str(&raw).ok()?;
    (envelope.key == key).then_some(envelope.payload)
}

/// 缓存写（fail-open）：建目录/写盘失败静默——缓存只是复用优化。
fn cache_put(data_dir: &Path, kind: &str, key: &str, payload: serde_json::Value) {
    let path = cache_path(data_dir, kind, key);
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return;
    }
    let envelope = CacheEnvelope {
        key: key.to_owned(),
        fetched_at: chrono::Local::now().to_rfc3339(),
        payload,
    };
    if let Ok(line) = serde_json::to_string(&envelope) {
        let _ = std::fs::write(path, line);
    }
}

// ── 段落截取 ────────────────────────────────────────────────────────────

/// 匹配归一：小写 + `-_.` 折为空格 + **全角标点折半角** + 空白折叠
/// （`first-updater-wins` 与「first updater wins」同判；概念名里的全角
/// 括号 / 冒号与命中标题里的半角写法同判——round 2 评审：`两阶段锁（2PL）`
/// 与 `两阶段锁(2PL)` 不折会双双落空；markdown 记号不碍命中）。
fn normalize_for_match(raw: &str) -> String {
    let folded: String = raw
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '-' | '_' | '.' => ' ',
            '（' => '(',
            '）' => ')',
            '：' => ':',
            '；' => ';',
            '，' => ',',
            '、' => ',',
            '　' => ' ',
            other => other,
        })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按词条命中截取相关段落（票面设计第 6 步）：markdown 按空行切段，逐段
/// 计词条命中数（种类数），按得分降序收段（并列取先出现），每段带一个
/// 邻段（下一段优先，末段取上一段），原文顺序拼回；预算耗尽即停。零命中
/// 时回退开头段落（片段绝不为空——`truncate_grounding_text` 同律）。
fn cut_relevant_paragraphs(markdown: &str, terms: &[String], max_bytes: usize) -> String {
    let paragraphs: Vec<&str> = markdown
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .collect();
    if paragraphs.is_empty() {
        return String::new();
    }
    let normalized: Vec<String> = paragraphs.iter().map(|p| normalize_for_match(p)).collect();
    let terms: Vec<String> = terms
        .iter()
        .map(|t| normalize_for_match(t))
        .filter(|t| !t.is_empty())
        .collect();
    let mut scored: Vec<(usize, usize)> = normalized
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let hits = terms.iter().filter(|term| text.contains(term.as_str())).count();
            (index, hits)
        })
        .filter(|(_, hits)| *hits > 0)
        .collect();
    // 得分降序，并列按原文先后（确定性）。
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut kept: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut used = 0usize;
    for &(index, _) in &scored {
        if kept.contains(&index) || used >= max_bytes {
            continue;
        }
        if used + paragraphs[index].len() > max_bytes && !kept.is_empty() {
            break;
        }
        kept.insert(index);
        used += paragraphs[index].len();
        // 邻段：下一段优先，末段取上一段；同样过预算。
        let neighbour = if index + 1 < paragraphs.len() {
            Some(index + 1)
        } else {
            index.checked_sub(1)
        };
        if let Some(neighbour) = neighbour
            && !kept.contains(&neighbour)
            && used + paragraphs[neighbour].len() <= max_bytes
        {
            kept.insert(neighbour);
            used += paragraphs[neighbour].len();
        }
    }
    if kept.is_empty() {
        // 零命中回退：开头段落装到预算。
        let mut head = String::new();
        for paragraph in paragraphs {
            if head.len() + paragraph.len() > max_bytes && !head.is_empty() {
                break;
            }
            if !head.is_empty() {
                head.push_str("\n\n");
            }
            head.push_str(paragraph);
            if head.len() >= max_bytes {
                break;
            }
        }
        return head;
    }
    kept
        .into_iter()
        .map(|index| paragraphs[index])
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 参考来源片段预算（镜像 [`crate::generation::enforce_grounding_budget`]）：
/// 单片段 = 补充片段上限、合计 = 同一把 40 KB 预算；超限在字符边界截断并
/// 写截断标记（模型看得见「后面还有」，不是静默丢弃）。
fn enforce_reference_budget(fragments: Vec<LessonExcerpt>) -> Vec<LessonExcerpt> {
    let mut used = 0usize;
    let mut kept = Vec::with_capacity(fragments.len());
    for mut fragment in fragments {
        let remaining = GROUNDING_TOTAL_MAX_BYTES.saturating_sub(used);
        let cap = GROUNDING_SUPPLEMENT_MAX_BYTES.min(remaining);
        if cap <= GROUNDING_TRUNCATION_MARKER.len() {
            break;
        }
        if fragment.text.len() > cap {
            fragment.text = format!(
                "{}{GROUNDING_TRUNCATION_MARKER}",
                nomifun_knowledge::source_url::truncate_to_bytes(
                    &fragment.text,
                    cap - GROUNDING_TRUNCATION_MARKER.len()
                )
            );
        }
        used += fragment.text.len();
        kept.push(fragment);
    }
    kept
}

// ── 外部能力缝（测试注入 mock，生产注入真实实现）────────────────────────

/// 一条维基搜索结果（`list=search` 的 title + snippet 原文；snippet 可能
/// 带 `<span class="searchmatch">` 高亮标记——相关性门前先剥标签）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EncyclopediaSearchHit {
    pub title: String,
    pub snippet: String,
}

/// 百科直查缝（[`WikipediaLookup`] 的生产实现；测试注入罐头）。`Err` 的
/// 消息只进留痕，不做控制流——fail-open。`timeout` = 本步剩余预算封顶后
/// 的单次调用上限（实现按 min(自身上限, timeout) 执行——P2：整步预算不软）。
/// `lang` = en 主查 / zh 回退（round 2——同一 API 形状、不同主机）。
#[async_trait::async_trait]
pub trait EncyclopediaLookup: Send + Sync {
    /// `action=query&list=search&srsearch=<term>&srlimit=3` 的全部命中
    /// （按排名序；相关性门在检索步侧统一判，缝只如实带回）。
    async fn search(
        &self,
        lang: WikiLang,
        term: &str,
        timeout: Duration,
    ) -> Result<Vec<EncyclopediaSearchHit>, String>;
    /// `action=query&prop=extracts&explaintext=1&titles=<title>` 的纯文本。
    async fn extract(&self, lang: WikiLang, title: &str, timeout: Duration) -> Result<String, String>;
}

/// 维基 HTTP 客户端（LazyLock——每进程构一次；代理探测 + 描述性 UA +
/// 8 s 兜底超时。构建失败缓存为 Err——调用方 fail-open 跳过百科臂）。
static WIKIPEDIA_CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    nomifun_net::proxy::apply_detected_proxy(reqwest::Client::builder())
        .user_agent(WIKIPEDIA_USER_AGENT)
        .timeout(LESSON_SOURCE_PAGE_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to build wikipedia client: {error}"))
});

/// 维基百科直查的生产实现（描述性 UA + 代理感知 + 每请求剩余预算封顶
/// 超时——Wikimedia 政策要求 UA 带联系方式）。
pub struct WikipediaLookup;

impl WikipediaLookup {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl EncyclopediaLookup for WikipediaLookup {
    async fn search(
        &self,
        lang: WikiLang,
        term: &str,
        timeout: Duration,
    ) -> Result<Vec<EncyclopediaSearchHit>, String> {
        let client = WIKIPEDIA_CLIENT.as_ref().map_err(Clone::clone)?;
        let url = Url::parse_with_params(
            wikipedia_api(lang),
            &[
                ("action", "query"),
                ("list", "search"),
                ("srsearch", term),
                ("srlimit", "3"),
                ("format", "json"),
            ],
        )
        .map_err(|error| format!("invalid wikipedia search url: {error}"))?;
        let response = client
            .get(url)
            // 剩余预算封顶（min 兜底——调用方传入值不该超上限，防御性收口）。
            .timeout(timeout.min(LESSON_SOURCE_PAGE_TIMEOUT))
            .send()
            .await
            .map_err(|error| format!("wikipedia search failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("wikipedia search HTTP {}", response.status()));
        }
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|error| format!("wikipedia search body: {error}"))?;
        let hits = body
            .get("query")
            .and_then(|query| query.get("search"))
            .and_then(|search| search.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(hits
            .iter()
            .filter_map(|hit| {
                let title = hit.get("title")?.as_str()?.to_owned();
                let snippet = hit
                    .get("snippet")
                    .and_then(|snippet| snippet.as_str())
                    .unwrap_or_default()
                    .to_owned();
                Some(EncyclopediaSearchHit { title, snippet })
            })
            .collect())
    }

    async fn extract(
        &self,
        lang: WikiLang,
        title: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let client = WIKIPEDIA_CLIENT.as_ref().map_err(Clone::clone)?;
        let url = Url::parse_with_params(
            wikipedia_api(lang),
            &[
                ("action", "query"),
                ("prop", "extracts"),
                ("explaintext", "1"),
                ("titles", title),
                ("format", "json"),
            ],
        )
        .map_err(|error| format!("invalid wikipedia extract url: {error}"))?;
        let response = client
            .get(url)
            .timeout(timeout.min(LESSON_SOURCE_PAGE_TIMEOUT))
            .send()
            .await
            .map_err(|error| format!("wikipedia extract failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("wikipedia extract HTTP {}", response.status()));
        }
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|error| format!("wikipedia extract body: {error}"))?;
        let pages = body
            .get("query")
            .and_then(|query| query.get("pages"))
            .and_then(|pages| pages.as_object())
            .ok_or_else(|| "wikipedia extract missing pages".to_owned())?;
        for (_, page) in pages {
            if let Some(extract) = page.get("extract").and_then(|extract| extract.as_str()) {
                return Ok(extract.to_owned());
            }
        }
        Err("wikipedia extract missing extract field".to_owned())
    }
}

/// 百科搜索命中的条目名（归一前原文）：`.../wiki/<Title>` 的末段（`_` 当
/// 空格由 [`normalize_for_match`] 折叠，与原条目名同判）。非维基 URL 返回
/// `None`——只有真百科命中才进「直查已覆盖」的标题比对。
fn wikipedia_title_from_hit(hit: &SearchHit) -> Option<String> {
    let url = hit.url.trim();
    let host_is_wiki = url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
        .is_some_and(|host| host == "wikipedia.org" || host.ends_with(".wikipedia.org"));
    if !host_is_wiki {
        return None;
    }
    let (_, rest) = url.split_once("/wiki/")?;
    let title = rest.split(['#', '?']).next()?.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// 条目的可引 URL（`https://{lang}.wikipedia.org/wiki/<Title>`）。
fn wikipedia_article_url(lang: WikiLang, title: &str) -> String {
    let base = match lang {
        WikiLang::En => "https://en.wikipedia.org/wiki/",
        WikiLang::Zh => "https://zh.wikipedia.org/wiki/",
    };
    let mut url = Url::parse(base).expect("wikipedia base url");
    url.set_path(&format!(
        "wiki/{}",
        title.replace(' ', "_")
    ));
    url.to_string()
}

/// 生产页面抓取基座（LazyLock——每进程构一次。HttpFetcher 是纯配置结构
/// （连接时才建 reqwest Client），克隆近乎免费；超时在构造时定死，所以
/// 每次抓取克隆基座并按剩余步预算重定——P2：整步预算不软）。
static LESSON_SOURCE_PAGE_FETCHER: LazyLock<nomifun_knowledge::source_url::HttpFetcher> =
    LazyLock::new(|| {
        nomifun_knowledge::source_url::HttpFetcher::new()
            .timeout(LESSON_SOURCE_PAGE_TIMEOUT)
            .max_bytes(LESSON_SOURCE_PAGE_MAX_BYTES)
    });

/// 生产抓取器工厂（入参 = 本步剩余预算；超时按 min(8s, 剩余) 封顶）。
/// 复用 nomifun-knowledge 的 SSRF 护栏 HttpFetcher：连接前逐跳解析校验 +
/// 地址钉扎 + 手动重定向限数 + HTML→markdown。
pub fn production_page_fetcher_factory(
) -> impl Fn(Duration) -> Box<dyn nomifun_knowledge::source_url::PageFetcher> + Send + Sync {
    |remaining: Duration| {
        Box::new(
            LESSON_SOURCE_PAGE_FETCHER
                .clone()
                .timeout(remaining.min(LESSON_SOURCE_PAGE_TIMEOUT)),
        )
    }
}

/// 生产百科直查（service 面）：客户端构建失败 = 百科臂跳过（`None`，
/// fail-open 只留结构化日志）。
pub fn wikipedia_lookup() -> Option<Arc<dyn EncyclopediaLookup>> {
    match WIKIPEDIA_CLIENT.as_ref() {
        Ok(_) => Some(Arc::new(WikipediaLookup::new())),
        Err(error) => {
            tracing::warn!(%error, "维基客户端构建失败：百科直查跳过（fail-open）");
            None
        }
    }
}

/// 检索的外部能力（[`retrieve_lesson_reference_sources`] 的注入面；测试全
/// 部离线：罐头搜索/罐头百科/罐头取页 + 注入时钟）。
pub struct LessonSourceDeps<'a> {
    /// 搜索提供方（`None` = 无提供方跳过，照写 no-provider 留痕）。
    pub search: Option<&'a dyn SearchProvider>,
    /// 百科直查（`None` = 百科臂整体跳过）。
    pub wiki: Option<&'a dyn EncyclopediaLookup>,
    /// 页面抓取器工厂：入参 = 本步剩余预算（实现按 min(自身上限, 剩余)
    /// 执行——P2：整步预算不软）。生产实现是 SSRF 护栏 HttpFetcher。
    pub page_fetcher:
        &'a (dyn Fn(Duration) -> Box<dyn nomifun_knowledge::source_url::PageFetcher> + Send + Sync),
    /// 数据目录（`None` = 缓存与留痕无处落盘，跳过）。
    pub data_dir: Option<&'a Path>,
    /// 注入时钟。
    pub clock: LessonSourceClock,
}

// ── 留痕 ────────────────────────────────────────────────────────────────

/// 追加一行 lesson-sources.jsonl（镜像 ai-agent `append_lesson_round_sync`）：
/// 建目录/写盘失败静默——留痕绝不阻断课时生成。
fn append_lesson_sources_line(data_dir: &Path, record: &serde_json::Value) {
    use std::io::Write;
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    let dir = data_dir.join("observation").join("learning-live").join(day);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("lesson-sources.jsonl"))
    else {
        return;
    };
    if let Ok(line) = serde_json::to_string(record) {
        let _ = writeln!(file, "{line}");
    }
}

/// 页面缓存的载荷（`FetchedPage` 不带 Serialize——缓存形状自持，回放时不
/// 需 truncated 位：入缓存的页必然未超限）。
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedPage {
    final_url: String,
    title: Option<String>,
    markdown: String,
}

// ── 检索入口 ────────────────────────────────────────────────────────────

/// 检索输入（调用方从 [`crate::lesson_draft::GraphLessonContext`] 的原料取）。
pub struct LessonSourceInput<'a> {
    pub lesson_id: &'a str,
    pub course_id: &'a str,
    /// 课程标题/目标/基础声明：标题与目标只进留痕；三者里的拉丁词元是
    /// round 2 查询词的「课程语境词」来源（如 `MySQL` / `InnoDB`）。
    pub course_title: &'a str,
    pub course_goal: &'a str,
    pub learner_basis: &'a str,
    pub lesson_title: &'a str,
    /// teaches 概念（正名, 档位）。
    pub teaches_tiers: &'a [(String, String)],
    /// 概念面别名池（正名 → 活跃别名）。
    pub aliases: &'a [(String, Vec<String>)],
}

/// 一行留痕的载荷（各短臂组装一次，[`journal_and_log`] 单入口消费——
/// status/blocked/error 等短臂与成功臂共用同一形状，缺席字段可比）。
struct LessonSourceJournal<'a> {
    status: &'static str,
    /// 行级补充字段（blocked_reason / error 等；Null = 无）。
    extra: serde_json::Value,
    hits: Vec<serde_json::Value>,
    wiki: Vec<serde_json::Value>,
    pages: Vec<serde_json::Value>,
    fragments: &'a [LessonExcerpt],
    ms: u128,
    degraded: &'a [&'static str],
}

/// 写留痕 + 同口径的紧凑 tracing 行（降级理由随行）。各短臂共用。
fn journal_and_log(
    data_dir: &Path,
    input: &LessonSourceInput<'_>,
    terms: &LessonSourceTerms,
    journal: LessonSourceJournal<'_>,
) {
    let LessonSourceJournal {
        status,
        extra,
        hits,
        wiki,
        pages,
        fragments,
        ms,
        degraded,
    } = journal;
    // 读数在移交留痕行前取好（行拿走数组的所有权）。
    let hits_count = hits.len();
    let wiki_found = wiki
        .iter()
        .filter(|row| row.get("found").and_then(|found| found.as_bool()) == Some(true))
        .count();
    let pages_count = pages.len();
    let fragment_bytes: usize = fragments.iter().map(|fragment| fragment.text.len()).sum();
    let fragment_log: Vec<serde_json::Value> = fragments
        .iter()
        .map(|fragment| {
            serde_json::json!({
                "role": fragment.role_label(),
                "tier": fragment.source_tier.map(|tier| tier.label()),
                "title": fragment.source_title,
                "url": fragment.path,
                "text": fragment.text,
            })
        })
        .collect();
    let mut record = serde_json::json!({
        "ts": chrono::Local::now().to_rfc3339(),
        "kind": "lesson_sources",
        "lesson_id": input.lesson_id,
        "course_id": input.course_id,
        "course_title": input.course_title,
        "course_goal": input.course_goal,
        "lesson_title": input.lesson_title,
        "query": terms.search_query,
        "query_terms": terms.query_terms,
        "context_terms": terms.context_terms,
        "gate_terms": terms.gate_terms,
        "wiki_terms": terms.wiki_terms,
        "status": status,
        "hits": hits,
        "wiki": wiki,
        "pages": pages,
        "fragments": fragment_log,
        "totals": { "ms": ms, "fragment_bytes": fragment_bytes },
        "degraded": degraded,
    });
    if let Some(extra_object) = extra.as_object()
        && !extra_object.is_empty()
    {
        for (key, value) in extra_object {
            record[key.clone()] = value.clone();
        }
    }
    append_lesson_sources_line(data_dir, &record);
    tracing::info!(
        lesson_id = input.lesson_id,
        status,
        query = %terms.search_query,
        hits = hits_count,
        wiki_found,
        pages = pages_count,
        fragments = fragments.len(),
        fragment_bytes,
        ms = ms as u64,
        ?degraded,
        "图课参考来源检索（ac16 参考锚定，片段只进写作输入与留痕）"
    );
}

/// 抓单页并按词条截段（官方命中与百科命中两相共用；`via` 区分留痕——
/// round 2 的 `pages[].via` 字段）。PDF 预筛、缓存、超限/失败留痕都在
/// 这里——调用方只做预算重核与循环推进。
async fn fetch_page_fragment(
    url: &str,
    fallback_title: &str,
    tier: SourceTier,
    via: &'static str,
    deps: &LessonSourceDeps<'_>,
    data_dir: &Path,
    gate_terms: &[String],
    remaining: Duration,
    pages_log: &mut Vec<serde_json::Value>,
) -> Option<LessonExcerpt> {
    let fetch_started = Instant::now();
    let url = url.trim();
    // PDF 本地抽不了：按 URL 形态预筛（403/超时等在抓取层如实留痕）。
    let is_pdf = Url::parse(url)
        .ok()
        .map(|parsed| parsed.path().to_ascii_lowercase().ends_with(".pdf"))
        .unwrap_or(false);
    if is_pdf {
        pages_log.push(serde_json::json!({
            "url": url,
            "status": "skipped",
            "bytes": 0,
            "ms": 0,
            "via": via,
            "reason": "pdf_not_extractable",
        }));
        return None;
    }
    let page = match cache_get(data_dir, "page", url) {
        Some(payload) => serde_json::from_value::<CachedPage>(payload)
            .map(|cached| nomifun_knowledge::source_url::FetchedPage {
                final_url: cached.final_url,
                title: cached.title,
                markdown: cached.markdown,
                truncated: false,
            })
            .map_err(|error| format!("cached page payload: {error}")),
        None => {
            let fetcher = (deps.page_fetcher)(remaining.min(LESSON_SOURCE_PAGE_TIMEOUT));
            match fetcher.fetch_page(url).await {
                Ok(page) => {
                    cache_put(
                        data_dir,
                        "page",
                        url,
                        serde_json::to_value(&CachedPage {
                            final_url: page.final_url.clone(),
                            title: page.title.clone(),
                            markdown: page.markdown.clone(),
                        })
                        .unwrap_or(serde_json::Value::Null),
                    );
                    Ok(page)
                }
                Err(error) => Err(error.to_string()),
            }
        }
    };
    let page = match page {
        Ok(page) if page.truncated => {
            // 超限页跳过不取半页（票面：超过体积上限的页跳过并留痕）。
            pages_log.push(serde_json::json!({
                "url": url,
                "status": "skipped",
                "bytes": page.markdown.len(),
                "ms": fetch_started.elapsed().as_millis() as u64,
                "via": via,
                "reason": "oversize",
            }));
            return None;
        }
        Ok(page) => {
            pages_log.push(serde_json::json!({
                "url": url,
                "status": "ok",
                "bytes": page.markdown.len(),
                "ms": fetch_started.elapsed().as_millis() as u64,
                "via": via,
            }));
            page
        }
        Err(error) => {
            // 轻分类只进留痕（超时 / 4xx / 5xx / 其它），不做控制流。
            let lower = error.to_ascii_lowercase();
            let status = if lower.contains("timeout") || lower.contains("timed out") {
                "timeout"
            } else if lower.contains("http 5") {
                "http_5xx"
            } else if lower.contains("http 4") {
                "http_4xx"
            } else {
                "error"
            };
            pages_log.push(serde_json::json!({
                "url": url,
                "status": status,
                "bytes": 0,
                "ms": fetch_started.elapsed().as_millis() as u64,
                "via": via,
                "reason": error,
            }));
            return None;
        }
    };
    let cut = cut_relevant_paragraphs(&page.markdown, gate_terms, GROUNDING_SUPPLEMENT_MAX_BYTES);
    if cut.trim().is_empty() {
        return None;
    }
    let title = page.title.clone().unwrap_or_else(|| fallback_title.to_owned());
    Some(LessonExcerpt::reference(
        page.final_url.clone(),
        tier,
        title,
        cut,
    ))
}

/// 检索主入口（fail-open 全程）：返回注入片段（`ExcerptRole::Reference`），
/// 任何失败都更少片段而不是错误。
pub async fn retrieve_lesson_reference_sources(
    input: &LessonSourceInput<'_>,
    deps: &LessonSourceDeps<'_>,
) -> Vec<LessonExcerpt> {
    let started = Instant::now();
    let terms = derive_lesson_source_terms(input, input.teaches_tiers, input.aliases);
    let clock = &deps.clock;
    let mut degraded: Vec<&'static str> = Vec::new();

    let Some(data_dir) = deps.data_dir else {
        // 无数据目录 = 缓存与留痕都无处落——跳过并 warn（无处写留痕行）。
        tracing::warn!(
            lesson_id = input.lesson_id,
            "图课参考来源检索跳过：未注入数据目录（缓存与留痕不可用）"
        );
        return Vec::new();
    };
    let Some(search) = deps.search else {
        // 无提供方 = 跳过（fail-open），照写一行「no-provider」——缺席可见。
        journal_and_log(
            data_dir,
            input,
            &terms,
            LessonSourceJournal {
                status: "no-provider",
                extra: serde_json::Value::Null,
                hits: Vec::new(),
                wiki: Vec::new(),
                pages: Vec::new(),
                fragments: &[],
                ms: started.elapsed().as_millis(),
                degraded: &["no-provider"],
            },
        );
        return Vec::new();
    };

    // 查询词派生失败（空标题 + 零概念词）：无事可搜，照写留痕。
    if terms.search_query.is_empty() {
        journal_and_log(
            data_dir,
            input,
            &terms,
            LessonSourceJournal {
                status: "error",
                extra: serde_json::json!({ "error": "empty query" }),
                hits: Vec::new(),
                wiki: Vec::new(),
                pages: Vec::new(),
                fragments: &[],
                ms: started.elapsed().as_millis(),
                degraded: &["empty_query"],
            },
        );
        return Vec::new();
    }

    // 整步预算（票面 Q52：≤ 30 s）：clock 注入，各阶段到点降级；每次网络
    // 调用的超时按「min(自身上限, 剩余预算)」收口——整步不超预算一个调度片。
    let deadline = clock() + LESSON_SOURCE_STEP_BUDGET;

    // 搜索缓存先行（命中 = 零网络——节流不沾边：锚点只在真发搜索时占，
    // 同一查询词的第二课不等、不 paced）。缓存损坏 fail-open 为错误臂
    // （不回网、不占锚）。
    let cache_key = normalize_cache_key(&terms.search_query);
    enum SearchOutcome {
        FromCache(Vec<SearchHit>),
        Broken(String),
        NeedsNetwork,
    }
    let outcome = match cache_get(data_dir, "search", &cache_key) {
        Some(payload) => match serde_json::from_value::<SearchResult>(payload) {
            Ok(result) => SearchOutcome::FromCache(result.hits),
            Err(error) => SearchOutcome::Broken(format!("cached search payload: {error}")),
        },
        None => SearchOutcome::NeedsNetwork,
    };
    // 搜索臂的失败**不连坐百科通道**（2026-12-07 真机：DuckDuckGo 挑战页把
    // 整步短路，而百科直查不经过搜索引擎——搜索不可用时应继续直查、照出
    // 百科片段）。四个短臂只记状态与降级原因，末尾统一留痕一次。
    let mut search_status: &'static str = "ok";
    let mut search_extra: serde_json::Value = serde_json::Value::Null;
    let hits = match outcome {
        SearchOutcome::FromCache(hits) => hits,
        SearchOutcome::Broken(error) => {
            degraded.push("search_error");
            search_status = "error";
            search_extra = serde_json::json!({ "error": error });
            Vec::new()
        }
        SearchOutcome::NeedsNetwork => {
            // 节流（票面 Q52）：冷却期内不搜；间隔未满时等得下就等、等不下
            // 放弃。判定 + 占锚同一把锁内原子完成（预约即权利——两个并发
            // 课时不可能都放行；锚只在真发搜索时占——缓存命中不进本臂）。
            let mut gate_error: Option<&'static str> = None;
            let mut waits = 0usize;
            loop {
                let action = {
                    let mut state =
                        pacing().lock().expect("lesson source pacing lock poisoned");
                    reserve_send_slot(clock(), &mut state)
                };
                match action {
                    SendGate::Proceed => break, // 锚已占——下面真发
                    SendGate::Cooldown => {
                        gate_error = Some("cooldown");
                        break;
                    }
                    SendGate::Wait(wait) => {
                        waits += 1;
                        if waits > 2 || wait > deadline.saturating_duration_since(clock()) {
                            // 等两轮还在被推进（并发窗口）或预算装不下：放弃。
                            gate_error = Some("paced");
                            break;
                        }
                        tokio::time::sleep(wait).await;
                    }
                }
            }
            if let Some(reason) = gate_error {
                degraded.push(reason);
                search_status = reason;
                Vec::new()
            } else {
            // 锚已占（缓存未命中已成立，锚必然被消费）：真发。
            match search
                .search(SearchQuery {
                    query: terms.search_query.clone(),
                    count: flowy_web::MAX_SEARCH_COUNT,
                })
                .await
            {
                Ok(result) => {
                    cache_put(
                        data_dir,
                        "search",
                        &cache_key,
                        serde_json::to_value(&result).unwrap_or(serde_json::Value::Null),
                    );
                    result.hits
                }
                // 挑战页 = 「搜索不可用」不是「零结果」：进冷却（进程级），
                // 本课搜索臂降级；百科直查照常（不经过搜索引擎）。
                Err(WebError::Challenge(message)) => {
                    pacing()
                        .lock()
                        .expect("lesson source pacing lock poisoned")
                        .cooldown_until = Some(clock() + LESSON_SOURCE_COOLDOWN);
                    degraded.push("blocked");
                    search_status = "blocked";
                    search_extra = serde_json::json!({ "blocked_reason": message });
                    Vec::new()
                }
                Err(error) => {
                    degraded.push("search_error");
                    search_status = "error";
                    search_extra = serde_json::json!({ "error": error.to_string() });
                    Vec::new()
                }
            }
            }
        }
    };

    // 相关性门 + 三级分级（票面 Q48/Q54）：每一命中都留痕（保留与丢弃）。
    // round 2：百科命中不再一刀切丢弃（真机 round 1 读数：求值策略/引用
    // 计数的正身条目就排在搜索命中里，`wiki_via_direct_lookup` 整刀把它们
    // 挡在了资料之外）——留作候选，末位经取页缝抓正文；直查已覆盖同一
    // 词条才跳过（`covered_by_direct_lookup`）。
    // round 2 补丁：CJK 分支查询（概念短形，别名池全空）只认标题锚——
    // 命中标题须含任一 taught 概念短形；摘要命中不足以证明同题（一致性
    // 快照案的 SQL Server 页）。拉丁分支维持标题或摘要双通道。
    // 评审修正：门按**查询是否含 CJK** 判定，不按「别名池是否为空」——
    // 英文标题 + 空别名池的课查询仍是拉丁形态，不该吃 CJK 标题锚。
    let cjk_only_query = terms
        .search_query
        .chars()
        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        && terms.query_terms.is_empty();
    let mut official_hits: Vec<&SearchHit> = Vec::new();
    let mut encyclopedia_hit_targets: Vec<(&SearchHit, String)> = Vec::new();
    let mut hits_log: Vec<serde_json::Value> = Vec::new();
    for hit in &hits {
        let tier = classify_hit_tier(&hit.url);
        let matched = matching_gate_term(hit, &terms.gate_terms);
        let (kept, reason) = if matched.is_none() {
            (false, "irrelevant")
        } else if tier == SourceTier::General {
            // ③级一般网页不注入（实测博客会背书同款错误）。
            (false, "tier_general")
        } else if cjk_only_query && !hit_title_anchors_concept(hit, &terms.concept_short_names) {
            (false, "title_only_for_cjk")
        } else {
            // 官方与百科命中保留（百科在末位经取页缝抓正文——见下）。
            (true, "kept")
        };
        hits_log.push(serde_json::json!({
            "rank": hit.rank,
            "title": hit.title,
            "url": hit.url,
            "tier": tier.as_str(),
            "kept": kept,
            "reason": reason,
        }));
        if kept {
            match tier {
                SourceTier::Encyclopedia => {
                    encyclopedia_hit_targets
                        .push((hit, matched.expect("kept hit has a matched gate term")));
                }
                _ => official_hits.push(hit),
            }
        }
    }

    // ①级命中取全文（优先级 2：紧跟搜索之后；排名靠前的 1–3 页，按词条
    // 截段）。每次抓取前重核剩余预算，抓取超时按 min(8s, 剩余) 封顶——
    // 整步不超预算一个调度片。
    let mut official_fragments: Vec<LessonExcerpt> = Vec::new();
    let mut pages_log: Vec<serde_json::Value> = Vec::new();
    for hit in official_hits.iter().take(LESSON_SOURCE_PAGE_MAX_HITS) {
        // 步预算到点：不再开新页（已取到的片段照用）。
        let remaining = deadline.saturating_duration_since(clock());
        if remaining.is_zero() {
            degraded.push("budget_exceeded");
            break;
        }
        if let Some(fragment) = fetch_page_fragment(
            &hit.url,
            &hit.title,
            SourceTier::Official,
            "official",
            deps,
            data_dir,
            &terms.gate_terms,
            remaining,
            &mut pages_log,
        )
        .await
        {
            official_fragments.push(fragment);
        }
    }

    // 百科直查（优先级 3/4；票面 Q54 不经搜索引擎，round 2 加 zh 回退）：
    // en 直查拉丁别名（健全性 v2；多词优先），en 全部落空才逐词直查 zh
    // 正名短形（round 1 真机读数：求值策略/引用计数的正身条目在 zh wiki，
    // 概念没有拉丁别名时 en 臂整个空转）。搜索结果过相关性门（Q48 同尺，
    // 真机《Windows 10》案——首位 ≠ 相关，无贴切命中不注入）。
    let mut wiki_log: Vec<serde_json::Value> = Vec::new();
    let mut accepted_direct_terms: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    // 已被直查收为片段的**条目名**（归一）：搜索命中的同一篇文章不再经
    // 取页缝抓第二遍（评审：命中词与直查词是不同别名时，只比词会漏判）。
    let mut accepted_direct_titles: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut en_accepted = 0usize;
    if let Some(wiki) = deps.wiki {
        // en 相（拉丁别名）。
        for term in &terms.wiki_terms {
            // 步预算到点：不再发百科请求；每次网络调用的超时按
            // min(8s, 剩余) 收口（搜索与取正文之间再核一次——两段各吃一份
            // 剩余预算，整步不超预算一个调度片）。
            let remaining = deadline.saturating_duration_since(clock());
            if remaining.is_zero() {
                degraded.push("budget_exceeded");
                break;
            }
            // 检索词健全性门 v2：不像概念名的词不进直查。
            if !wikipedia_term_is_concept_like(term) {
                wiki_log.push(serde_json::json!({
                    "term": term,
                    "lang": WikiLang::En.as_str(),
                    "found": false,
                    "kept": false,
                    "reason": "term_not_concept_like",
                }));
                continue;
            }
            let search_key = format!(
                "wiki-search:{}:{}",
                WikiLang::En.as_str(),
                normalize_cache_key(term)
            );
            let search_hits: Vec<EncyclopediaSearchHit> =
                match cache_get(data_dir, "wiki", &search_key) {
                    // 缓存损坏 fail-open 为空命中（不回网）——但留一行原因，
                    // 不静默（评审：删缓存可复现）。
                    Some(payload) => match serde_json::from_value(payload) {
                        Ok(hits) => hits,
                        Err(_) => {
                            wiki_log.push(serde_json::json!({
                                "term": term,
                                "lang": WikiLang::En.as_str(),
                                "found": false,
                                "kept": false,
                                "reason": "cache_corrupt",
                            }));
                            continue;
                        }
                    },
                    None => {
                        match wiki
                            .search(WikiLang::En, term, remaining.min(LESSON_SOURCE_PAGE_TIMEOUT))
                            .await
                        {
                            Ok(hits) => {
                                cache_put(
                                    data_dir,
                                    "wiki",
                                    &search_key,
                                    serde_json::to_value(&hits)
                                        .unwrap_or(serde_json::Value::Null),
                                );
                                hits
                            }
                            Err(error) => {
                                wiki_log.push(serde_json::json!({
                                    "term": term,
                                    "lang": WikiLang::En.as_str(),
                                    "found": false,
                                    "kept": false,
                                    "error": error,
                                }));
                                continue;
                            }
                        }
                    }
                };
            let Some((entry, matched_via)) = pick_relevant_wikipedia_entry(&search_hits, term)
            else {
                wiki_log.push(serde_json::json!({
                    "term": term,
                    "lang": WikiLang::En.as_str(),
                    "found": false,
                    "kept": false,
                    "reason": "no_relevant_entry",
                }));
                continue;
            };
            let title = entry.title.clone();
            // 同一篇文章已收过（两个检索词命中同一正身条目）：不再取第二遍
            // ——8 KB 的片段预算不养重复（2026-12-07 真机：写偏斜/引用计数
            // 两课各白占 8 KB）。
            if accepted_direct_titles.contains(&normalize_for_match(&title)) {
                wiki_log.push(serde_json::json!({
                    "term": term,
                    "lang": WikiLang::En.as_str(),
                    "found": true,
                    "title": title,
                    "matched_via": matched_via,
                    "kept": false,
                    "reason": "duplicate_article",
                }));
                continue;
            }
            let extract_key = format!(
                "wiki-extract:{}:{}",
                WikiLang::En.as_str(),
                normalize_cache_key(&title)
            );
            let extract = match cache_get(data_dir, "wiki", &extract_key) {
                Some(payload) => payload.as_str().map(str::to_owned),
                None => {
                    // 取正文前重核剩余预算（P2：搜索 + 取正文两段各吃一份）。
                    let remaining = deadline.saturating_duration_since(clock());
                    if remaining.is_zero() {
                        degraded.push("budget_exceeded");
                        break;
                    }
                    match wiki
                        .extract(
                            WikiLang::En,
                            &title,
                            remaining.min(LESSON_SOURCE_PAGE_TIMEOUT),
                        )
                        .await
                    {
                        Ok(extract) => {
                            cache_put(
                                data_dir,
                                "wiki",
                                &extract_key,
                                serde_json::to_value(&extract)
                                    .unwrap_or(serde_json::Value::Null),
                            );
                            Some(extract)
                        }
                        Err(error) => {
                            wiki_log.push(serde_json::json!({
                                "term": term,
                                "lang": WikiLang::En.as_str(),
                                "found": true,
                                "title": title,
                                "kept": false,
                                "error": error,
                            }));
                            continue;
                        }
                    }
                }
            };
            let Some(extract) = extract else {
                continue;
            };
            // 条目纯文本：引言段是定义的可靠地板——截到单片段预算的事交给
            // 尾部 [`enforce_reference_budget`]（同一把 8 KB 刀 + 截断标记，
            // 不在这里重复裁）。
            let bytes = extract.len();
            wiki_log.push(serde_json::json!({
                "term": term,
                "lang": WikiLang::En.as_str(),
                "found": true,
                "title": title,
                "matched_via": matched_via,
                "bytes": bytes,
                "kept": true,
            }));
            accepted_direct_terms.insert(normalize_for_match(term));
            accepted_direct_titles.insert(normalize_for_match(&title));
            en_accepted += 1;
            official_fragments.push(LessonExcerpt::reference(
                wikipedia_article_url(WikiLang::En, &title),
                SourceTier::Encyclopedia,
                title,
                extract,
            ));
        }
        // zh 回退相（正名短形）：en 全部落空才跑——直查已见成效就不再花
        // 预算（round 2 读数：zh 条目常是 en 条目的翻译影子）。
        if en_accepted == 0 {
            for term in &terms.wiki_zh_terms {
                let remaining = deadline.saturating_duration_since(clock());
                if remaining.is_zero() {
                    degraded.push("budget_exceeded");
                    break;
                }
                let search_key = format!(
                    "wiki-search:{}:{}",
                    WikiLang::Zh.as_str(),
                    normalize_cache_key(term)
                );
                let search_hits: Vec<EncyclopediaSearchHit> =
                    match cache_get(data_dir, "wiki", &search_key) {
                        Some(payload) => match serde_json::from_value(payload) {
                            Ok(hits) => hits,
                            Err(_) => {
                                wiki_log.push(serde_json::json!({
                                    "term": term,
                                    "lang": WikiLang::Zh.as_str(),
                                    "found": false,
                                    "kept": false,
                                    "reason": "cache_corrupt",
                                }));
                                continue;
                            }
                        },
                        None => {
                            match wiki
                                .search(
                                    WikiLang::Zh,
                                    term,
                                    remaining.min(LESSON_SOURCE_PAGE_TIMEOUT),
                                )
                                .await
                            {
                                Ok(hits) => {
                                    cache_put(
                                        data_dir,
                                        "wiki",
                                        &search_key,
                                        serde_json::to_value(&hits)
                                            .unwrap_or(serde_json::Value::Null),
                                    );
                                    hits
                                }
                                Err(error) => {
                                    wiki_log.push(serde_json::json!({
                                        "term": term,
                                        "lang": WikiLang::Zh.as_str(),
                                        "found": false,
                                        "kept": false,
                                        "error": error,
                                    }));
                                    continue;
                                }
                            }
                        }
                    };
                let Some((entry, matched_via)) = pick_relevant_wikipedia_entry(&search_hits, term)
                else {
                    wiki_log.push(serde_json::json!({
                        "term": term,
                        "lang": WikiLang::Zh.as_str(),
                        "found": false,
                        "kept": false,
                        "reason": "no_relevant_entry",
                    }));
                    continue;
                };
                let title = entry.title.clone();
                if accepted_direct_titles.contains(&normalize_for_match(&title)) {
                    wiki_log.push(serde_json::json!({
                        "term": term,
                        "lang": WikiLang::Zh.as_str(),
                        "found": true,
                        "title": title,
                        "matched_via": matched_via,
                        "kept": false,
                        "reason": "duplicate_article",
                    }));
                    continue;
                }
                let extract_key = format!(
                    "wiki-extract:{}:{}",
                    WikiLang::Zh.as_str(),
                    normalize_cache_key(&title)
                );
                let extract = match cache_get(data_dir, "wiki", &extract_key) {
                    Some(payload) => payload.as_str().map(str::to_owned),
                    None => {
                        let remaining = deadline.saturating_duration_since(clock());
                        if remaining.is_zero() {
                            degraded.push("budget_exceeded");
                            break;
                        }
                        match wiki
                            .extract(
                                WikiLang::Zh,
                                &title,
                                remaining.min(LESSON_SOURCE_PAGE_TIMEOUT),
                            )
                            .await
                        {
                            Ok(extract) => {
                                cache_put(
                                    data_dir,
                                    "wiki",
                                    &extract_key,
                                    serde_json::to_value(&extract)
                                        .unwrap_or(serde_json::Value::Null),
                                );
                                Some(extract)
                            }
                            Err(error) => {
                                wiki_log.push(serde_json::json!({
                                    "term": term,
                                    "lang": WikiLang::Zh.as_str(),
                                    "found": true,
                                    "title": title,
                                    "kept": false,
                                    "error": error,
                                }));
                                continue;
                            }
                        }
                    }
                };
                let Some(extract) = extract else {
                    continue;
                };
                let bytes = extract.len();
                wiki_log.push(serde_json::json!({
                    "term": term,
                    "lang": WikiLang::Zh.as_str(),
                    "found": true,
                    "title": title,
                    "matched_via": matched_via,
                    "bytes": bytes,
                    "kept": true,
                }));
                accepted_direct_terms.insert(normalize_for_match(term));
                accepted_direct_titles.insert(normalize_for_match(&title));
                official_fragments.push(LessonExcerpt::reference(
                    wikipedia_article_url(WikiLang::Zh, &title),
                    SourceTier::Encyclopedia,
                    title,
                    extract,
                ));
            }
        }
    }

    // 百科搜索命中兜底（优先级 5，round 2 新增）：直查未覆盖的词才经取页
    // 缝抓正文——HTML→markdown + 词条截段与官方页同一把刀，片段同为
    // 「百科」级。直查已收的词跳过（covered_by_direct_lookup）。
    for (hit, matched_term) in encyclopedia_hit_targets.iter().take(LESSON_SOURCE_PAGE_MAX_HITS) {
        let matched = normalize_for_match(matched_term);
        let hit_title = wikipedia_title_from_hit(hit).map(|title| normalize_for_match(&title));
        if accepted_direct_terms.contains(&matched)
            || hit_title
                .as_deref()
                .is_some_and(|title| accepted_direct_titles.contains(title))
        {
            pages_log.push(serde_json::json!({
                "url": hit.url,
                "status": "skipped",
                "bytes": 0,
                "ms": 0,
                "via": "encyclopedia_hit",
                "reason": "covered_by_direct_lookup",
            }));
            continue;
        }
        let remaining = deadline.saturating_duration_since(clock());
        if remaining.is_zero() {
            degraded.push("budget_exceeded");
            break;
        }
        if let Some(fragment) = fetch_page_fragment(
            &hit.url,
            &hit.title,
            SourceTier::Encyclopedia,
            "encyclopedia_hit",
            deps,
            data_dir,
            &terms.gate_terms,
            remaining,
            &mut pages_log,
        )
        .await
        {
            official_fragments.push(fragment);
        }
    }

    // 片段预算（单片段 8 KB、合计 40 KB——与传统课同一把预算；百科条目的
    // 截断也在这里统一落刀）。
    let fragments = enforce_reference_budget(official_fragments);
    journal_and_log(
        data_dir,
        input,
        &terms,
        LessonSourceJournal {
            // 状态 = 搜索臂的结论（ok / blocked / cooldown / paced / error）；
            // 片段可来自百科直查（不依赖搜索引擎）——两者可同时成立。
            status: search_status,
            extra: search_extra,
            hits: hits_log,
            wiki: wiki_log,
            pages: pages_log,
            fragments: &fragments,
            ms: started.elapsed().as_millis(),
            degraded: &degraded,
        },
    );
    fragments
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 派生测试面（round 2 签名）：从 (&str) 表构造输入并派生。
    fn derive_with(
        lesson_title: &str,
        course_title: &str,
        course_goal: &str,
        learner_basis: &str,
        teaches_tiers: &[(&str, &str)],
        aliases: &[(&str, &[&str])],
    ) -> LessonSourceTerms {
        let tiers: Vec<(String, String)> = teaches_tiers
            .iter()
            .map(|(name, tier)| ((*name).to_owned(), (*tier).to_owned()))
            .collect();
        let alias_list: Vec<(String, Vec<String>)> = aliases
            .iter()
            .map(|(name, list)| {
                (
                    (*name).to_owned(),
                    list.iter().map(|alias| (*alias).to_owned()).collect(),
                )
            })
            .collect();
        let input = LessonSourceInput {
            lesson_id: "derive-test",
            course_id: "course-derive",
            course_title,
            course_goal,
            learner_basis,
            lesson_title,
            teaches_tiers: &tiers,
            aliases: &alias_list,
        };
        derive_lesson_source_terms(&input, &input.teaches_tiers, &input.aliases)
    }

    /// 派生（round 2 英文优先）：缩写弃、多词优先、中文标题让位、语境词
    /// 收课程里的拉丁词元（MVCC 课程形状——真机 round 1 查询的反面）。
    #[test]
    fn derive_terms_english_first_with_context_tokens() {
        let terms = derive_with(
            "写偏斜：构造快照隔离放行却不可串行化的双事务执行",
            "数据库事务隔离级别与 MVCC：从快照隔离到可串行化",
            "理解 MVCC 与隔离级别的机理",
            "",
            &[("写偏斜", "进阶"), ("可串行化", "进阶")],
            &[
                ("写偏斜", &["write skew", "首写获胜"][..]),
                ("可串行化", &["serializable", "SI", "snapshot isolation"][..]),
            ],
        );
        // 缩写 SI 弃（全词元 ≤ 3）；多词优先：write skew、snapshot isolation
        // 在前，单词 serializable 随后。
        assert_eq!(
            terms.query_terms,
            vec![
                "write skew".to_owned(),
                "snapshot isolation".to_owned(),
                "serializable".to_owned(),
            ]
        );
        // 语境词 = 课程标题/目标里的拉丁词元（MVCC），不在别名池、cap 2。
        assert_eq!(terms.context_terms, vec!["MVCC".to_owned()]);
        // 别名池非空：查询零中文（round 1 的全中文长标题 + 别名混拼退场）。
        assert_eq!(
            terms.search_query,
            "write skew snapshot isolation serializable MVCC"
        );
        // 相关性门不受查询收窄影响：正名 + 全部别名（含 SI 与中文别名）。
        assert!(terms.gate_terms.contains(&"SI".to_owned()));
        assert!(terms.gate_terms.contains(&"首写获胜".to_owned()));
        assert!(terms.gate_terms.contains(&"写偏斜".to_owned()));
        // en 百科直查词 = 池过健全性 v2（SI 拒），多词优先。
        assert_eq!(
            terms.wiki_terms,
            vec![
                "write skew".to_owned(),
                "snapshot isolation".to_owned(),
                "serializable".to_owned(),
            ]
        );
    }

    /// 派生（round 2 退路）：别名池全空 = 查询只是标题的概念短形（首个
    /// 「：」前），语境词也不拼（round 1 的全标题 + 语境混拼是坏形态）；
    /// 非拉丁概念的 zh 回退词 = 正名短形。
    #[test]
    fn derive_terms_fall_back_to_short_concept_part() {
        let terms = derive_with(
            "错误传播：错误沿调用路径逐层向上交回",
            "系统学习编程语言的核心机制族",
            "建立跨语言的语言设计认知框架",
            "",
            &[("错误传播", "进阶"), ("调用栈", "会用")],
            &[("调用栈", &["call stack"][..])],
        );
        assert_eq!(terms.query_terms, vec!["call stack".to_owned()]);
        // 课程字段零拉丁词元 → 语境词空。
        assert!(terms.context_terms.is_empty());
        // 别名池非空 → 查询 = 别名（无中文标题）。
        assert_eq!(terms.search_query, "call stack");
        // en 直查词 = call stack；zh 回退词 = 非拉丁正名（调用栈是概念名，
        // 但它有拉丁别名——正名仍按「非拉丁」进 zh 词表）。
        assert_eq!(terms.wiki_terms, vec!["call stack".to_owned()]);
        assert!(terms.wiki_zh_terms.contains(&"错误传播".to_owned()));
        assert!(terms.wiki_zh_terms.contains(&"调用栈".to_owned()));
    }

    /// 派生（round 2 退路的字面臂）：别名池全空 → 查询 = 概念短形，语境词
    /// 不拼；zh 回退词收正名短形。
    #[test]
    fn derive_terms_empty_pool_uses_short_title_part_only() {
        let terms = derive_with(
            "错误传播：错误沿调用路径逐层向上交回",
            "系统学习编程语言的核心机制族",
            "建立跨语言的语言设计认知框架",
            "",
            &[("错误传播", "进阶")],
            &[],
        );
        assert!(terms.query_terms.is_empty());
        assert!(terms.context_terms.is_empty(), "别名池空 = 语境词也不拼");
        assert_eq!(terms.search_query, "错误传播");
        assert_eq!(terms.wiki_zh_terms, vec!["错误传播".to_owned()]);
        // 半角冒号同判。
        let half = derive_with(
            "求值策略: 判定实参以副本还是别名进入函数",
            "课程",
            "目标",
            "",
            &[("求值策略", "进阶")],
            &[],
        );
        assert_eq!(half.search_query, "求值策略");
    }

    /// 派生（round 2 语境词边界）：cap 3（round 2 补丁：MVCC 课程标题出
    /// `MVCC`、基础声明出 `MySQL`/`InnoDB`——cap 2 会把最具体的 InnoDB
    /// 挤掉）、大小写不敏感去重、不在别名池的才收、按出现顺序（标题 →
    /// 目标 → 基础声明）；课程零拉丁词元 = 不拼。
    #[test]
    fn derive_terms_context_tokens_cap_dedup_and_exclusion() {
        // round 2 补丁的靶形：标题出 MVCC，基础声明出 MySQL/InnoDB——三个
        // 全进（cap 3）。
        let mvcc = derive_with(
            "写偏斜",
            "数据库事务隔离级别与 MVCC：从快照隔离到可串行化",
            "理解 MVCC 与隔离级别的机理",
            "已经用 MySQL 和 InnoDB 写过业务",
            &[("写偏斜", "进阶")],
            &[("写偏斜", &["write skew", "SI"][..])],
        );
        assert_eq!(mvcc.context_terms, vec!["MVCC".to_owned(), "MySQL".to_owned(), "InnoDB".to_owned()]);
        // cap 3 = 截断线：第 4 个词元不挤进来；重复（跨字段与字段内）去重；
        // 别名池成员（SI/write skew）不重复收。
        let capped = derive_with(
            "写偏斜",
            "MySQL 事务与 InnoDB 锁、Redis 锁",
            "对 InnoDB 与 Redis 的加锁路径做推理",
            "已经用 PostgreSQL 写过业务",
            &[("写偏斜", "进阶")],
            &[("写偏斜", &["write skew", "SI"][..])],
        );
        assert_eq!(
            capped.context_terms,
            vec!["MySQL".to_owned(), "InnoDB".to_owned(), "Redis".to_owned()]
        );
        // 别名池只剩 SI（纯缩写被弃）→ 查询退化为概念短形（无冒号 = 全标题），
        // 语境词不拼。
        let no_alias = derive_with(
            "按事务标识号判定行版本是否可见",
            "MySQL 事务与 InnoDB 锁",
            "对 InnoDB 的加锁路径做推理",
            "",
            &[("事务标识号", "进阶")],
            &[("事务标识号", &["SI"][..])],
        );
        assert!(no_alias.query_terms.is_empty());
        assert_eq!(no_alias.search_query, "按事务标识号判定行版本是否可见");
        // 中文别名不进拉丁池（语境词只收拉丁词元——纯中文课程零语境词）。
        let no_latin = derive_with(
            "变量绑定：把名字关联到存放数据的位置",
            "系统学习编程语言的核心机制族",
            "建立跨语言的语言设计认知框架",
            "",
            &[("变量绑定", "入门")],
            &[("变量绑定", &["名字绑定"][..])],
        );
        assert!(no_latin.query_terms.is_empty());
        assert!(no_latin.context_terms.is_empty());
        assert_eq!(no_latin.search_query, "变量绑定");
        assert_eq!(no_latin.wiki_zh_terms, vec!["变量绑定".to_owned()]);
    }

    /// 拉丁词判定：全 ASCII 且至少一个字母数字——纯标点/空白不算。
    #[test]
    fn latin_term_gate() {
        assert!(is_latin_term("first-updater-wins"));
        assert!(is_latin_term("lost update"));
        assert!(!is_latin_term("首更新者获胜"));
        assert!(!is_latin_term("---"));
        assert!(!is_latin_term("  "));
    }

    /// 三级分级：官方清单后缀边界对齐（`evil-mysql.com` 不撞 `mysql.com`），
    /// `.edu`/`.gov` 官方，wikipedia 百科，其余一般。
    #[test]
    fn tier_classification_by_host_suffix() {
        for (url, want) in [
            (
                "https://www.postgresql.org/docs/current/transaction-iso.html",
                SourceTier::Official,
            ),
            (
                "https://dev.mysql.com/doc/refman/8.0/en/innodb-locking.html",
                SourceTier::Official,
            ),
            ("https://mysql.com/", SourceTier::Official),
            ("https://evil-mysql.com/write-skew.html", SourceTier::General),
            ("https://notmysql.com/", SourceTier::General),
            ("https://docs.oracle.com/cd/E19957-01/", SourceTier::Official),
            ("https://learn.microsoft.com/en-us/sql/", SourceTier::Official),
            (
                "https://developer.mozilla.org/en-US/docs/Web/API",
                SourceTier::Official,
            ),
            ("https://doc.rust-lang.org/book/ch15.html", SourceTier::Official),
            ("https://docs.rs/tokio/latest/tokio/", SourceTier::Official),
            ("https://www.sqlite.org/lockingv3.html", SourceTier::Official),
            (
                "https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/",
                SourceTier::Official,
            ),
            ("https://web.mit.edu/6.031/www/", SourceTier::Official),
            ("https://nasa.gov/", SourceTier::Official),
            (
                "https://en.wikipedia.org/wiki/Snapshot_isolation",
                SourceTier::Encyclopedia,
            ),
            ("https://blog.example.com/write-skew-explained", SourceTier::General),
            (
                "https://stackoverflow.com/questions/123/write-skew",
                SourceTier::General,
            ),
        ] {
            assert_eq!(classify_hit_tier(url), want, "{url}");
        }
    }

    /// 相关性门：标题或摘要出现任一概念名/别名（大小写不敏感）才算相关。
    #[test]
    fn relevance_gate_matches_title_or_snippet_case_insensitively() {
        let hit = |title: &str, snippet: &str| SearchHit {
            title: title.to_owned(),
            url: "https://example.com/x".to_owned(),
            snippet: snippet.to_owned(),
            published_at: None,
            rank: 1,
        };
        let terms = vec!["首更新者获胜".to_owned(), "first-updater-wins".to_owned()];
        assert!(hit_is_relevant(
            &hit("First-Updater-Wins in Postgres", "说明"),
            &terms
        ));
        assert!(hit_is_relevant(
            &hit("并发控制杂谈", "讲到了 first-updater-wins 规则"),
            &terms
        ));
        assert!(!hit_is_relevant(
            &hit("完全无关的博客", "没有出现任何概念词"),
            &terms
        ));
    }

    /// 相关性门的分隔符归一化（ac16 加固）：检索词与命中两侧把 `-`/`_`/
    /// 空白折成等价——`write-skew` 命中「write skew」正文、带下划线形态
    /// 同判；CJK 词归一化后不变，子串语义照旧；完全无关照旧拒绝。
    #[test]
    fn relevance_gate_accepts_separator_variants_and_still_rejects_unrelated() {
        let hit = |title: &str, snippet: &str| SearchHit {
            title: title.to_owned(),
            url: "https://example.com/x".to_owned(),
            snippet: snippet.to_owned(),
            published_at: None,
            rank: 1,
        };
        let hyphen = vec!["write-skew".to_owned()];
        assert!(hit_is_relevant(
            &hit("隔离级别漫谈", "write skew occurs under snapshot isolation"),
            &hyphen
        ));
        assert!(hit_is_relevant(
            &hit("Write-Skew Explained", ""),
            &hyphen
        ));
        let underscore = vec!["write_skew".to_owned()];
        assert!(hit_is_relevant(
            &hit("", "the write skew anomaly"),
            &underscore
        ));
        let cjk = vec!["首更新者获胜".to_owned()];
        assert!(hit_is_relevant(&hit("首更新者获胜规则图解", ""), &cjk));
        assert!(!hit_is_relevant(
            &hit("writeskew 拼成一个词不算", "无关摘要"),
            &hyphen
        ));
    }

    /// 维基检索词健全性门 v2（round 2）：ASCII 字母/数字/连字符/空格 +
    /// 「≥2 词元（各 ≥2 字符）」或「单词元 ≥5 字符」——`mutex`/`refcount`
    /// 这类可查单词元不再被一刀切（round 1 读数），缩写与过短词元照拒。
    #[test]
    fn wikipedia_term_sanity_gate() {
        for good in [
            "first-updater-wins",
            "write skew",
            "lost update",
            "multiversion concurrency control",
            "mutex",            // round 2：单词元 ≥ 5 字符
            "refcount",         // 同上
            "serializable",     // 同上
        ] {
            assert!(wikipedia_term_is_concept_like(good), "{good:?} 应过门");
        }
        for bad in [
            "SI",               // 单词元 < 5 字符（纯缩写）
            "a-b",              // 多词元但词元只有 1 字符
            "a-b-c",            // 同上
            "MVCC",             // 单词元 4 字符——v2 的 ≥5 线不含
            "C++ concepts",     // 字母数字连字符空格之外的字符
            "first updater wins!", // 同上
            "首更新者获胜",     // 非拉丁（派生层不会给，健全性层兜底）
            "",                 // 空词
        ] {
            assert!(!wikipedia_term_is_concept_like(bad), "{bad:?} 应被拦");
        }
    }

    /// 百科相关性门（ac16 加固，真机《Windows 10》案的门的单元）：标题命中
    /// 优先；标题全不中时摘要命中兜底（snippet 的高亮标记剥掉后再判，
    /// 词元被标签切开也算）；全不中 = None（不注入）。
    #[test]
    fn wikipedia_relevance_gate_prefers_title_then_snippet() {
        let hit = |title: &str, snippet: &str| EncyclopediaSearchHit {
            title: title.to_owned(),
            snippet: snippet.to_owned(),
        };
        let term = "first-updater-wins";
        // (b) 连字符检索词 ↔ 空格形态标题：命中面 = title。
        let title_match = [hit("First updater wins", "a concurrency control rule")];
        let (entry, via) =
            pick_relevant_wikipedia_entry(&title_match, term).expect("空格形态标题应命中");
        assert_eq!(via, "title");
        assert_eq!(entry.title, "First updater wins");
        // (c) 标题全不中、摘要命中（高亮标记 + 分隔符变体）→ 命中面 = snippet。
        let snippet_match = [
            hit("Windows 10", "a major release of Windows NT"),
            hit(
                "Concurrency control",
                "first<span class=\"searchmatch\"> updater wins</span> is one such rule",
            ),
        ];
        let (entry, via) =
            pick_relevant_wikipedia_entry(&snippet_match, term).expect("摘要命中应兜底");
        assert_eq!(via, "snippet");
        assert_eq!(entry.title, "Concurrency control");
        // 无贴切命中 → None（真机《Windows 10》案的拒绝面）。
        let unrelated = [
            hit("Windows 10", "a major release of the Windows NT operating system"),
            hit("Update (SQL)", "an SQL statement that changes records"),
        ];
        assert!(pick_relevant_wikipedia_entry(&unrelated, term).is_none());
        // 空检索词不判（防退化包含一切）。
        let anything = [hit("anything", "")];
        assert!(pick_relevant_wikipedia_entry(&anything, "  ").is_none());
    }

    /// 百科门端到端（ac16 加固 (a)+(2) 完整臂）：真搜索 + 两个概念——
    /// `first-updater-wins` 过健全性门但搜索结果全无关（真机《Windows 10》
    /// 案）→ 留痕 `no_relevant_entry`；`a-b` 过不了健全性门 → 直查零触达、
    /// 留痕 `term_not_concept_like`。零百科片段、条目正文零触达，官方页
    /// 片段照常在位（拒绝面只作用于百科臂）。
    #[tokio::test]
    #[serial_test::serial]
    async fn wiki_gate_and_term_sanity_skip_in_full_arm() {
        reset_pacing_for_tests();
        let search = CountingSearch(std::sync::atomic::AtomicUsize::new(0));
        let dir = tempfile::tempdir().expect("tempdir");
        let now = Instant::now();
        static TIERS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
        static ALIASES: std::sync::OnceLock<Vec<(String, Vec<String>)>> = std::sync::OnceLock::new();
        let tiers = TIERS.get_or_init(|| {
            vec![
                ("首更新者获胜".to_owned(), "进阶".to_owned()),
                ("并发异常".to_owned(), "进阶".to_owned()),
            ]
        });
        let aliases = ALIASES.get_or_init(|| {
            vec![
                (
                    "首更新者获胜".to_owned(),
                    vec!["first-updater-wins".to_owned()],
                ),
                ("并发异常".to_owned(), vec!["a-b".to_owned()]),
            ]
        });
        let input = LessonSourceInput {
            lesson_id: "lesson-wiki-gate",
            course_id: "course-1",
            course_title: "并发控制",
            course_goal: "理解事务隔离",
            learner_basis: "",
            lesson_title: "首更新者获胜",
            teaches_tiers: tiers,
            aliases,
        };
        let pages = canned_pages_factory();
        let wiki_calls = Arc::new(Mutex::new(Vec::new()));
        let wiki = IrrelevantWiki(Arc::clone(&wiki_calls));
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&wiki),
            page_fetcher: &pages,
            data_dir: Some(dir.path()),
            clock: clock_at(now, Duration::ZERO),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        // 官方页片段照常在位（门的拒绝面只作用于百科臂）。
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Official))
        );
        assert!(
            fragments
                .iter()
                .all(|fragment| fragment.source_tier != Some(SourceTier::Encyclopedia)),
            "无关百科结果不得注入：{:?}",
            fragments.iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        );
        // wiki 留痕三行：en 词只有 first-updater-wins（a-b 在派生层就被
        // 健全性 v2 滤掉——不进词表）→ 相关性拒；en 全部落空 → zh 回退两词
        // （同样拒）。每行带 lang；正文零触达（取正文即 panic——
        // IrrelevantWiki::extract）。
        let rows = journal_rows(dir.path());
        let wiki_rows = rows[0]["wiki"].as_array().expect("wiki array");
        assert_eq!(
            rows[0]["wiki_terms"],
            serde_json::json!(["first-updater-wins"]),
            "a-b 过不了健全性 v2，不进直查词表"
        );
        assert_eq!(wiki_rows.len(), 3, "en 一词 + zh 回退两词：{wiki_rows:?}");
        assert_eq!(wiki_rows[0]["term"], "first-updater-wins");
        assert_eq!(wiki_rows[0]["lang"], "en");
        assert_eq!(wiki_rows[0]["found"], serde_json::json!(false));
        assert_eq!(wiki_rows[0]["kept"], serde_json::json!(false));
        assert_eq!(wiki_rows[0]["reason"], "no_relevant_entry");
        assert_eq!(wiki_rows[1]["term"], "首更新者获胜");
        assert_eq!(wiki_rows[1]["lang"], "zh");
        assert_eq!(wiki_rows[1]["reason"], "no_relevant_entry");
        assert_eq!(wiki_rows[2]["term"], "并发异常");
        assert_eq!(wiki_rows[2]["lang"], "zh");
        assert_eq!(wiki_rows[2]["reason"], "no_relevant_entry");
        // 调用序：en 先于 zh（预算优先序）；zh 只在 en 全空后进。
        assert_eq!(
            wiki.calls(),
            vec![
                ("en".to_owned(), "search".to_owned()),
                ("zh".to_owned(), "search".to_owned()),
                ("zh".to_owned(), "search".to_owned()),
            ]
        );
        // round 2：搜索里的百科命中不再一刀切丢弃——未被直查覆盖 → 经取页
        // 缝兜底（罐头 403 → http_4xx 留痕，via=encyclopedia_hit）。
        let pages = rows[0]["pages"].as_array().expect("pages array");
        assert!(
            pages
                .iter()
                .any(|page| page["via"] == "encyclopedia_hit"
                    && page["status"] == "http_4xx"
                    && page["url"]
                        .as_str()
                        .expect("url")
                        .contains("en.wikipedia.org")),
            "百科命中兜底抓取留痕：{pages:?}"
        );
        reset_pacing_for_tests();
    }

    /// round 2 直查覆盖面：en 直查已收「first-updater-wins」条目 → 搜索里
    /// 的百科命中（同一词条）跳过不抓（covered_by_direct_lookup 留痕），
    /// 不重复花预算。
    #[tokio::test]
    #[serial_test::serial]
    async fn encyclopedia_hit_skipped_when_direct_lookup_covered_the_term() {
        reset_pacing_for_tests();
        let search = CountingSearch(std::sync::atomic::AtomicUsize::new(0));
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let now = Instant::now();
        let input = sample_input("lesson-enc-covered");
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now, Duration::ZERO),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        // 直查片段（百科）在位；搜索命中的百科位被覆盖跳过。
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Encyclopedia))
        );
        let rows = journal_rows(&data_dir);
        let pages = rows[0]["pages"].as_array().expect("pages array");
        assert!(
            pages
                .iter()
                .any(|page| page["via"] == "encyclopedia_hit"
                    && page["status"] == "skipped"
                    && page["reason"] == "covered_by_direct_lookup"),
            "覆盖跳过留痕：{pages:?}"
        );
        reset_pacing_for_tests();
    }

    /// round 2 zh 回退（真机读数：求值策略/引用计数的正身条目在 zh wiki，
    /// 概念没有拉丁别名时 en 臂整个空转）：输入概念零拉丁别名 → en 臂零
    /// 词条（wiki 留痕零 en 行），zh 直查「首更新者获胜」正身条目 →
    /// 片段 lang=zh、URL zh 主机。
    #[tokio::test]
    #[serial_test::serial]
    async fn zh_fallback_looks_up_chapter_names_when_en_pool_is_empty() {
        reset_pacing_for_tests();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let now = Instant::now();
        static TIERS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
        static ALIASES: std::sync::OnceLock<Vec<(String, Vec<String>)>> = std::sync::OnceLock::new();
        let tiers = TIERS.get_or_init(|| vec![("首更新者获胜".to_owned(), "进阶".to_owned())]);
        let aliases = ALIASES.get_or_init(|| {
            vec![("首更新者获胜".to_owned(), vec!["首写获胜".to_owned()])]
        });
        let input = LessonSourceInput {
            lesson_id: "lesson-zh-fallback",
            course_id: "course-1",
            course_title: "并发控制",
            course_goal: "理解事务隔离",
            learner_basis: "",
            lesson_title: "首更新者获胜",
            teaches_tiers: tiers,
            aliases,
        };
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: Some(&UnrelatedSearch),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now, Duration::ZERO),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        let wiki_fragment = fragments
            .iter()
            .find(|fragment| fragment.source_tier == Some(SourceTier::Encyclopedia))
            .expect("zh 回退应收正身条目");
        assert!(
            wiki_fragment.path.contains("zh.wikipedia.org"),
            "zh 条目 URL：{}",
            wiki_fragment.path
        );
        let rows = journal_rows(&data_dir);
        let wiki = rows[0]["wiki"].as_array().expect("wiki array");
        assert_eq!(wiki.len(), 1, "en 臂零词条 → 零 en 行：{wiki:?}");
        assert_eq!(wiki[0]["term"], "首更新者获胜");
        assert_eq!(wiki[0]["lang"], "zh");
        assert_eq!(wiki[0]["found"], serde_json::json!(true));
        assert_eq!(wiki[0]["kept"], serde_json::json!(true));
        reset_pacing_for_tests();
    }

    /// round 2 预算优先序：预算在官方页之后耗尽 → en/zh/百科命中兜底全部
    /// 不跑（搜索 → 官方页 → en wiki → zh wiki → 命中兜底的次序不可越）。
    #[tokio::test(start_paused = true)]
    #[serial_test::serial]
    async fn budget_priority_runs_official_pages_before_wiki_phases() {
        reset_pacing_for_tests();
        let search = CountingSearch(std::sync::atomic::AtomicUsize::new(0));
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let base = Instant::now();
        let granted_pages = Arc::new(Mutex::new(Vec::new()));
        let pages = recording_pages_factory(Arc::clone(&granted_pages));
        let wiki_calls = Arc::new(Mutex::new(Vec::new()));
        let wiki = IrrelevantWiki(Arc::clone(&wiki_calls));
        let input = sample_input("lesson-budget-priority");
        // 跳步 +14 s：r1 t0（deadline t0+30）、r2 预约 t0+14、r3 页1顶
        // t0+28（授予 2s、mock 睡足）→ r4 页2顶 t0+42 ≥ deadline → 断；
        // en/zh/兜底三相的循环顶同判——全部不发生。
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&wiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: jump_clock(base, Duration::from_secs(14)),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Official))
        );
        assert!(
            fragments
                .iter()
                .all(|fragment| fragment.source_tier != Some(SourceTier::Encyclopedia))
        );
        assert!(
            wiki.calls().is_empty(),
            "预算耗尽后 en/zh 相零调用：{:?}",
            wiki.calls()
        );
        let rows = journal_rows(&data_dir);
        let pages = rows[0]["pages"].as_array().expect("pages array");
        assert!(
            pages
                .iter()
                .all(|page| page["via"] == "official"),
            "百科命中兜底未发生（预算不越序）：{pages:?}"
        );
        reset_pacing_for_tests();
    }

    /// round 2 补丁（CJK 分支标题锚，一致性快照案）：概念零拉丁别名 →
    /// 查询 = 中文短形 → ①②级命中只在**标题**含概念短形时保留；摘要命中
    /// （SQL Server 页形状）以 `title_only_for_cjk` 拒。拉丁分支维持
    /// 标题或摘要双通道——由 e2e（snippet 命中的官方页照常保留）覆盖。
    #[tokio::test]
    #[serial_test::serial]
    async fn cjk_branch_requires_title_anchor_on_kept_candidates() {
        reset_pacing_for_tests();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let now = Instant::now();
        static TIERS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
        let tiers =
            TIERS.get_or_init(|| vec![("一致性快照".to_owned(), "进阶".to_owned())]);
        let input = LessonSourceInput {
            lesson_id: "lesson-cjk-anchor",
            course_id: "course-1",
            course_title: "并发控制",
            course_goal: "理解事务隔离",
            learner_basis: "",
            lesson_title: "为一次读取固定一致性快照",
            teaches_tiers: tiers,
            aliases: &[],
        };
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: Some(&CjkAnchorSearch),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now, Duration::ZERO),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        let rows = journal_rows(&data_dir);
        let hits = rows[0]["hits"].as_array().expect("hits array");
        assert_eq!(hits.len(), 2);
        // (a) 摘要命中、标题无关（SQL Server 页形状）→ title_only_for_cjk。
        assert_eq!(hits[0]["kept"], serde_json::json!(false));
        assert_eq!(hits[0]["reason"], "title_only_for_cjk");
        // (b) 标题含概念短形 → 保留并抓取（罐头 transaction-iso 页）。
        assert_eq!(hits[1]["kept"], serde_json::json!(true));
        assert_eq!(hits[1]["reason"], "kept");
        let pages = rows[0]["pages"].as_array().expect("pages array");
        assert!(
            pages
                .iter()
                .any(|page| page["via"] == "official"
                    && page["status"] == "ok"
                    && page["url"]
                        .as_str()
                        .expect("url")
                        .contains("transaction-iso"))
        );
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Official))
        );
        reset_pacing_for_tests();
    }

    /// 归一化命中：连字符别名与空格形态同判（`first-updater-wins` ↔
    /// 「first updater wins」）；零命中段不收，命中段带邻段（下一段）。
    #[test]
    fn paragraph_cutting_matches_hyphen_and_space_forms() {
        let markdown = "Intro paragraph about databases.\n\nIn PostgreSQL the \
                        first updater wins: the first transaction to update a row \
                        takes the lock.\n\nUnrelated tail.";
        let cut = cut_relevant_paragraphs(
            markdown,
            &["first-updater-wins".to_owned()],
            4 * 1024,
        );
        assert!(cut.contains("first transaction to update"), "{cut}");
        // 零命中段不收；命中段的邻段（下一段）随行。
        assert!(!cut.contains("Intro paragraph"), "零命中段不收：{cut}");
        assert!(cut.contains("Unrelated tail"), "命中段的邻段随行：{cut}");
    }

    /// 截段（票面设计第 6 步）：按得分收段 + 邻段 + 原文顺序；预算耗尽即停。
    #[test]
    fn paragraph_cutting_keeps_top_scoring_with_neighbour_in_order() {
        let markdown = [
            "P0 完全无关的开场。",
            "P1 first-updater-wins 的正段，讲首写获胜规则。",
            "P2 邻段：与 P1 同页的上下文。",
            "P3 又一个 high scoring: first-updater-wins 再次出现且更长。",
            "P4 邻段：P3 的后续。",
            "P5 无关结尾。",
        ]
        .join("\n\n");
        let cut = cut_relevant_paragraphs(
            &markdown,
            &["first-updater-wins".to_owned()],
            4 * 1024,
        );
        let p1 = cut.find("P1 ").expect("P1 kept");
        let p2 = cut.find("P2 ").expect("P1 的邻段 kept");
        let p3 = cut.find("P3 ").expect("P3 kept");
        let p4 = cut.find("P4 ").expect("P3 的邻段 kept");
        assert!(p1 < p2 && p2 < p3 && p3 < p4, "原文顺序保留：{cut}");
        assert!(!cut.contains("P0"), "零命中段不收：{cut}");
        assert!(!cut.contains("P5"), "零命中段不收：{cut}");
    }

    /// 零命中回退：开头段落装到预算——片段绝不为空。
    #[test]
    fn paragraph_cutting_falls_back_to_head_without_hits() {
        let markdown = "A 段。\n\nB 段。\n\nC 段。";
        let cut = cut_relevant_paragraphs(markdown, &["不存在的词".to_owned()], 1024);
        assert!(cut.starts_with("A 段。"), "{cut}");
        assert!(!cut.is_empty());
    }

    /// 预算（镜像 `enforce_grounding_budget` 的单位）：单片段 8 KB、合计
    /// 40 KB，超限截断并带标记，预算耗尽即停不留空壳。
    #[test]
    fn reference_budget_caps_per_fragment_and_total() {
        let fragment = |bytes: usize| {
            LessonExcerpt::reference(
                "https://example.com/doc",
                SourceTier::Official,
                "Doc",
                "x".repeat(bytes),
            )
        };
        let kept = enforce_reference_budget(vec![fragment(20 * 1024), fragment(8 * 1024)]);
        assert_eq!(kept.len(), 2);
        assert!(
            kept[0].text.len() <= GROUNDING_SUPPLEMENT_MAX_BYTES,
            "{}",
            kept[0].text.len()
        );
        assert!(kept[0].text.ends_with(GROUNDING_TRUNCATION_MARKER));
        // 合计 40 KB：单片段 8 KB → 第 6 片段连截断标记都装不下即停（5 收 1 丢）。
        let kept = enforce_reference_budget(vec![
            fragment(20 * 1024),
            fragment(20 * 1024),
            fragment(20 * 1024),
            fragment(20 * 1024),
            fragment(20 * 1024),
            fragment(20 * 1024),
        ]);
        assert_eq!(kept.len(), 5, "合计预算耗尽即停");
        let total: usize = kept.iter().map(|fragment| fragment.text.len()).sum();
        assert!(total <= GROUNDING_TOTAL_MAX_BYTES, "{total}");
    }

    /// 缓存（票面 Q52）：同一归一化键命中同一文件；键信封形状可回读。
    #[test]
    fn cache_round_trip_and_normalized_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path();
        let key = normalize_cache_key("  首更新者获胜   FIRST-UPDATER-WINS  ");
        assert_eq!(key, "首更新者获胜 first-updater-wins");
        assert!(cache_get(data_dir, "search", &key).is_none());
        cache_put(data_dir, "search", &key, serde_json::json!({"hits": 1}));
        assert_eq!(
            cache_get(data_dir, "search", &key),
            Some(serde_json::json!({"hits": 1}))
        );
        // 不同词不串缓存；键写坏 fail-open（损坏视为未命中）。
        assert!(cache_get(data_dir, "search", "别的词").is_none());
        let path = cache_path(data_dir, "search", &key);
        std::fs::write(&path, "not json").expect("corrupt cache");
        assert!(cache_get(data_dir, "search", &key).is_none());
    }

    // ── 节流与冷却（注入时钟 + 进程状态归零——串行互斥仓库铁律）──────────

    /// 固定偏移注入时钟（`base + offset`；两臂各自造时钟互不串扰）。
    fn clock_at(base: Instant, offset: Duration) -> LessonSourceClock {
        Arc::new(move || base + offset)
    }

    fn journal_rows(data_dir: &Path) -> Vec<serde_json::Value> {
        let day = chrono::Local::now().format("%Y-%m-%d").to_string();
        let journal = data_dir
            .join("observation")
            .join("learning-live")
            .join(day)
            .join("lesson-sources.jsonl");
        std::fs::read_to_string(journal)
            .expect("journal written")
            .lines()
            .map(|line| serde_json::from_str(line).expect("jsonl row"))
            .collect()
    }

    fn sample_input(lesson_id: &'static str) -> LessonSourceInput<'static> {
        static TIERS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
        static ALIASES: std::sync::OnceLock<Vec<(String, Vec<String>)>> = std::sync::OnceLock::new();
        let tiers = TIERS.get_or_init(|| vec![("首更新者获胜".to_owned(), "进阶".to_owned())]);
        let aliases = ALIASES.get_or_init(|| {
            vec![(
                "首更新者获胜".to_owned(),
                vec!["first-updater-wins".to_owned()],
            )]
        });
        LessonSourceInput {
            lesson_id,
            course_id: "course-1",
            course_title: "并发控制",
            course_goal: "理解事务隔离",
            learner_basis: "",
            lesson_title: "首更新者获胜",
            teaches_tiers: tiers,
            aliases,
        }
    }

    /// 搜索预约（P2-2 原子面）：判定 + 占锚同一函数内完成——间隔内的两次
    /// 连续预约恰好一次 Proceed；冷却压制一切（含间隔已满），冷却过期后
    /// 重新放行。锚点只在放行时写入（Wait/Cooldown 不占锚）。
    #[test]
    #[serial_test::serial]
    fn reserve_send_slot_is_atomic_one_proceed_per_interval() {
        reset_pacing_for_tests();
        let now = Instant::now();
        let mut state = LessonSourcePacing::default();
        // 首次预约：放行（锚点已占）。
        assert_eq!(reserve_send_slot(now, &mut state), SendGate::Proceed);
        assert_eq!(state.last_search_at, Some(now));
        // 间隔内的第二次预约 = Wait（不是第二个 Proceed——门到发竞态消失）。
        assert_eq!(
            reserve_send_slot(now + Duration::from_secs(1), &mut state),
            SendGate::Wait(Duration::from_secs(19))
        );
        assert_eq!(
            reserve_send_slot(now + Duration::from_secs(19), &mut state),
            SendGate::Wait(Duration::from_secs(1))
        );
        // Wait 臂不占锚（锚点保持首预约时刻）。
        assert_eq!(state.last_search_at, Some(now));
        // 间隔已满：重新放行（锚点推进）。
        assert_eq!(
            reserve_send_slot(now + Duration::from_secs(20), &mut state),
            SendGate::Proceed
        );
        assert_eq!(state.last_search_at, Some(now + Duration::from_secs(20)));
        // 冷却压制一切（含间隔已满）；期内 Cooldown、过期后 Proceed 再占锚。
        let mut state = LessonSourcePacing {
            last_search_at: Some(now),
            cooldown_until: Some(now + LESSON_SOURCE_COOLDOWN),
        };
        assert_eq!(
            reserve_send_slot(now + Duration::from_secs(30), &mut state),
            SendGate::Cooldown
        );
        assert_eq!(state.last_search_at, Some(now), "Cooldown 臂不占锚");
        assert_eq!(
            reserve_send_slot(now + LESSON_SOURCE_COOLDOWN + Duration::from_secs(1), &mut state),
            SendGate::Proceed
        );
    }

    struct MustNotSearch;
    #[async_trait::async_trait]
    impl SearchProvider for MustNotSearch {
        fn name(&self) -> &str {
            "must-not-be-called"
        }
        async fn search(&self, _: SearchQuery) -> Result<SearchResult, WebError> {
            panic!("此臂不得发搜索");
        }
    }

    struct BlockedSearch;
    #[async_trait::async_trait]
    impl SearchProvider for BlockedSearch {
        fn name(&self) -> &str {
            "blocked"
        }
        async fn search(&self, _: SearchQuery) -> Result<SearchResult, WebError> {
            Err(WebError::Challenge(
                "duckduckgo challenge page (HTTP 202)".into(),
            ))
        }
    }

    struct CountingSearch(std::sync::atomic::AtomicUsize);
    #[async_trait::async_trait]
    impl SearchProvider for CountingSearch {
        fn name(&self) -> &str {
            "counting"
        }
        async fn search(&self, _: SearchQuery) -> Result<SearchResult, WebError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(SearchResult {
                provider: "counting".into(),
                hits: vec![
                    SearchHit {
                        title: "Transaction Isolation (PostgreSQL Docs)".into(),
                        url: "https://www.postgresql.org/docs/current/transaction-iso.html"
                            .into(),
                        snippet: "Read Committed allows first-updater-wins behaviour.".into(),
                        published_at: None,
                        rank: 1,
                    },
                    SearchHit {
                        title: "Write Skew — 一篇博客".into(),
                        url: "https://blog.example.com/write-skew".into(),
                        snippet: "first-updater-wins 也叫 first writer wins".into(),
                        published_at: None,
                        rank: 2,
                    },
                    SearchHit {
                        title: "Snapshot isolation - Wikipedia".into(),
                        url: "https://en.wikipedia.org/wiki/Snapshot_isolation".into(),
                        snippet: "snapshot isolation and the related first-updater-wins rule"
                            .into(),
                        published_at: None,
                        rank: 3,
                    },
                    SearchHit {
                        title: "PDF spec".into(),
                        url: "https://www.postgresql.org/files/spec.pdf".into(),
                        snippet: "first-updater-wins in pdf".into(),
                        published_at: None,
                        rank: 4,
                    },
                    SearchHit {
                        title: "完全无关的页".into(),
                        url: "https://www.postgresql.org/docs/current/other.html".into(),
                        snippet: "no concept words here".into(),
                        published_at: None,
                        rank: 5,
                    },
                    SearchHit {
                        title: "MariaDB KB: InnoDB locking".into(),
                        url: "https://mariadb.com/kb/en/innodb-locking/".into(),
                        snippet: "first-updater-wins also applies to MariaDB".into(),
                        published_at: None,
                        rank: 6,
                    },
                ],
            })
        }
    }

    /// 罐头取页（离线）：官方页给两段命中正文 + 无关段；其余 URL 按 403。
    struct CannedPages;
    #[async_trait::async_trait]
    impl nomifun_knowledge::source_url::PageFetcher for CannedPages {
        async fn fetch_page(
            &self,
            raw_url: &str,
        ) -> Result<nomifun_knowledge::source_url::FetchedPage, nomifun_common::AppError> {
            if raw_url.contains("transaction-iso") {
                return Ok(nomifun_knowledge::source_url::FetchedPage {
                    final_url: raw_url.to_owned(),
                    title: Some("Transaction Isolation".into()),
                    markdown: [
                        "PostgreSQL 实现了 SQL 标准里的全部隔离级别。",
                        "In PostgreSQL, first-updater-wins applies: the first \
                         transaction to update a row wins, and concurrent writers \
                         do not abort under REPEATABLE READ.",
                        "Write skew is possible under snapshot isolation in \
                         PostgreSQL; this page shows how to tell.",
                        "Unrelated footer paragraph.",
                    ]
                    .join("\n\n"),
                    truncated: false,
                });
            }
            Err(nomifun_common::AppError::BadGateway(format!(
                "fetch failed: HTTP 403 Forbidden for {raw_url}"
            )))
        }
    }

    /// 罐头取页工厂（离线；忽略预算参数——罐头页瞬时返回）。
    fn canned_pages_factory()
    -> impl Fn(Duration) -> Box<dyn nomifun_knowledge::source_url::PageFetcher> + Send + Sync {
        |_| Box::new(CannedPages)
    }

    /// 罐头百科（离线）：search → 正身条目（标题即空格形态——分隔符归一化
    /// 门的回归面），extract → 纯文本。en/zh 两语都答（zh 词表罐头词 =
    /// 「首更新者获胜」——zh 回退相的回归面）。
    struct CannedWiki;
    #[async_trait::async_trait]
    impl EncyclopediaLookup for CannedWiki {
        async fn search(
            &self,
            lang: WikiLang,
            term: &str,
            _timeout: Duration,
        ) -> Result<Vec<EncyclopediaSearchHit>, String> {
            let hit = match (lang, term) {
                (WikiLang::En, "first-updater-wins") => Some(EncyclopediaSearchHit {
                    title: "First updater wins".into(),
                    snippet: "a concurrency control rule".into(),
                }),
                (WikiLang::Zh, "首更新者获胜") => Some(EncyclopediaSearchHit {
                    title: "首更新者获胜".into(),
                    snippet: "并发控制里先写者获胜的判定规则".into(),
                }),
                _ => None,
            };
            Ok(hit.into_iter().collect())
        }
        async fn extract(
            &self,
            lang: WikiLang,
            _title: &str,
            _timeout: Duration,
        ) -> Result<String, String> {
            Ok(match lang {
                WikiLang::En => "First-updater-wins is a concurrency control rule: the first \
                    transaction to update a given data item wins; later conflicting \
                    updates are rejected."
                    .to_owned(),
                WikiLang::Zh => "首更新者获胜是并发控制的一条判定规则：先提交写操作的事务\
                    胜出，后到的冲突写在提交期被打回。"
                    .to_owned(),
            })
        }
    }

    /// 罐头百科（离线，无关结果面）：搜索结果全部不含检索词（en/zh 皆然）
    /// ——真机《Windows 10》案的复现面（门必须拒注入）；记录每次被调的
    /// (lang, op)——zh 回退相「en 全部落空才跑」与预算优先序的断言面。
    struct IrrelevantWiki(Arc<Mutex<Vec<(String, String)>>>);
    impl IrrelevantWiki {
        fn calls(&self) -> Vec<(String, String)> {
            self.0.lock().unwrap().clone()
        }
    }
    #[async_trait::async_trait]
    impl EncyclopediaLookup for IrrelevantWiki {
        async fn search(
            &self,
            lang: WikiLang,
            _term: &str,
            _timeout: Duration,
        ) -> Result<Vec<EncyclopediaSearchHit>, String> {
            self.0
                .lock()
                .unwrap()
                .push((lang.as_str().to_owned(), "search".into()));
            Ok(vec![
                EncyclopediaSearchHit {
                    title: "Windows 10".into(),
                    snippet: "a major release of the Windows NT operating system".into(),
                },
                EncyclopediaSearchHit {
                    title: "Update (SQL)".into(),
                    snippet: "an SQL statement that changes records".into(),
                },
                EncyclopediaSearchHit {
                    title: "Updater".into(),
                    snippet: "a software tool that applies updates".into(),
                },
            ])
        }
        async fn extract(
            &self,
            lang: WikiLang,
            _title: &str,
            _timeout: Duration,
        ) -> Result<String, String> {
            self.0
                .lock()
                .unwrap()
                .push((lang.as_str().to_owned(), "extract".into()));
            panic!("无贴切命中时不得取条目正文");
        }
    }

    /// 冷却臂（端到端，注入时钟）：挑战页后写冷却锚点，冷却期内的下一课
    /// 零搜索，status=cooldown 留痕；**搜索被封不连坐百科直查**——两课都
    /// 照常拿到百科片段（2026-12-07 真机：DuckDuckGo 挑战页曾把整步短路，
    /// 百科通道根本轮不到跑）。
    #[tokio::test]
    #[serial_test::serial]
    async fn cooldown_after_challenge_skips_search_and_writes_journal_line() {
        reset_pacing_for_tests();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let now = Instant::now();
        let input = sample_input("lesson-cool");
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: Some(&BlockedSearch),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now, Duration::ZERO),
        };
        // 第一课：挑战页 → blocked + 冷却；百科直查照常出片段。
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert_eq!(
            fragments.len(),
            1,
            "搜索被封不连坐百科直查（片段只可能来自百科）"
        );
        assert_eq!(fragments[0].role, crate::ExcerptRole::Reference);
        assert_eq!(fragments[0].source_tier, Some(SourceTier::Encyclopedia));
        // 冷却锚点已写。
        {
            let state = pacing().lock().unwrap();
            let cooldown_until = state.cooldown_until.expect("cooldown armed");
            assert!(cooldown_until >= now + LESSON_SOURCE_COOLDOWN - Duration::from_secs(1));
        }
        // 第二课（间隔已满也拒搜）：cooldown 臂，零搜索；百科直查照常。
        let pages2 = canned_pages_factory();
        let deps2 = LessonSourceDeps {
            search: Some(&MustNotSearch),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now + LESSON_SOURCE_SEARCH_MIN_INTERVAL, Duration::ZERO),
        };
        let input2 = sample_input("lesson-cool-2");
        let fragments = retrieve_lesson_reference_sources(&input2, &deps2).await;
        assert_eq!(fragments.len(), 1, "冷却期同样只丢搜索，不丢百科");
        // 两行留痕（blocked + cooldown），行形状可读。
        let rows = journal_rows(&data_dir);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["status"], "blocked");
        // round 2：查询 = 英文别名（多词优先），无中文标题。
        assert_eq!(rows[0]["query"], "first-updater-wins");
        assert_eq!(rows[0]["query_terms"], serde_json::json!(["first-updater-wins"]));
        assert!(rows[0]["blocked_reason"]
            .as_str()
            .expect("blocked reason")
            .contains("challenge"));
        assert_eq!(rows[1]["status"], "cooldown");
        assert_eq!(rows[1]["lesson_id"], "lesson-cool-2");
        reset_pacing_for_tests();
    }

    /// 同一条目被两个检索词命中：只注入一次（`duplicate_article`）——
    /// 2026-12-07 真机：写偏斜「write skew」与「snapshot isolation」都命中
    /// 《Snapshot isolation》，白占第二份 8 KB。
    #[tokio::test]
    #[serial_test::serial]
    async fn duplicate_article_is_injected_once() {
        reset_pacing_for_tests();
        struct SameArticleWiki;
        #[async_trait::async_trait]
        impl EncyclopediaLookup for SameArticleWiki {
            async fn search(
                &self,
                _lang: WikiLang,
                term: &str,
                _timeout: Duration,
            ) -> Result<Vec<EncyclopediaSearchHit>, String> {
                Ok(vec![EncyclopediaSearchHit {
                    title: "Shared topic".into(),
                    snippet: format!("the article about {term}"),
                }])
            }
            async fn extract(
                &self,
                _lang: WikiLang,
                _title: &str,
                _timeout: Duration,
            ) -> Result<String, String> {
                Ok("Shared topic body: one article, two terms.".to_owned())
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let tiers: Vec<(String, String)> = vec![
            ("写偏斜".to_owned(), "进阶".to_owned()),
            ("可串行化".to_owned(), "进阶".to_owned()),
        ];
        let aliases: Vec<(String, Vec<String>)> = vec![
            ("写偏斜".to_owned(), vec!["write skew".to_owned()]),
            ("可串行化".to_owned(), vec!["serializable".to_owned()]),
        ];
        let input = LessonSourceInput {
            lesson_id: "lesson-dup",
            course_id: "course-1",
            course_title: "并发控制",
            course_goal: "理解事务隔离",
            learner_basis: "",
            lesson_title: "写偏斜",
            teaches_tiers: &tiers,
            aliases: &aliases,
        };
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            // 搜索臂走挑战页（百科通道独立——本测试只关心百科去重）。
            search: Some(&BlockedSearch),
            wiki: Some(&SameArticleWiki),
            page_fetcher: &pages,
            data_dir: Some(dir.path()),
            clock: system_clock(),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert_eq!(fragments.len(), 1, "同一篇文章只注入一次");
        let rows = journal_rows(dir.path());
        let wiki = rows[0]["wiki"].as_array().expect("wiki rows");
        let duplicates = wiki
            .iter()
            .filter(|row| row["reason"] == "duplicate_article")
            .count();
        assert_eq!(duplicates, 1, "第二个检索词标 duplicate_article：{wiki:?}");
        reset_pacing_for_tests();
    }

    /// 无提供方：no-provider 留痕 + 空片段（fail-open）。
    #[tokio::test]
    async fn no_provider_writes_journal_line_and_returns_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let input = sample_input("lesson-np");
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: None,
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(dir.path()),
            clock: system_clock(),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert!(fragments.is_empty());
        let rows = journal_rows(dir.path());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "no-provider");
        assert_eq!(rows[0]["fragments"], serde_json::json!([]));
    }

    /// 端到端（mock 提供方 + 缓存复用 + 片段装配与预算 + 门与分级留痕）：
    /// 第一课搜索 + 取页 + 百科；第二课全缓存命中零网络（片段逐字一致）。
    #[tokio::test]
    #[serial_test::serial]
    async fn end_to_end_retrieval_with_cache_replay() {
        reset_pacing_for_tests();
        let search = CountingSearch(std::sync::atomic::AtomicUsize::new(0));
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let now = Instant::now();
        let input = sample_input("lesson-e2e");
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now, Duration::ZERO),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        // 第一课只发一次搜索。
        assert_eq!(
            search
                .0
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        // 片段形态：官方页截段（段落命中 first-updater-wins）+ 百科直查。
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Official)),
            "官方页片段在位：{:?}",
            fragments.iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        );
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Encyclopedia)),
            "百科片段在位"
        );
        let official = fragments
            .iter()
            .find(|fragment| fragment.source_tier == Some(SourceTier::Official))
            .expect("official fragment");
        assert_eq!(official.role, crate::lesson_draft::ExcerptRole::Reference);
        assert_eq!(
            official.path,
            "https://www.postgresql.org/docs/current/transaction-iso.html"
        );
        assert_eq!(official.source_title.as_deref(), Some("Transaction Isolation"));
        assert!(
            official.text.contains("first transaction to update")
                && !official.text.contains("Unrelated footer"),
            "截段只留相关段落（含邻段）：{}",
            official.text
        );
        // 全部片段过预算。
        let total: usize = fragments.iter().map(|fragment| fragment.text.len()).sum();
        assert!(total <= GROUNDING_TOTAL_MAX_BYTES, "{total}");
        // 第二课（间隔已满）：全缓存命中——搜索计数不再增长，片段逐字一致。
        let pages2 = canned_pages_factory();
        let deps2 = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages2,
            data_dir: Some(&data_dir),
            clock: clock_at(now + LESSON_SOURCE_SEARCH_MIN_INTERVAL, Duration::ZERO),
        };
        let replay = retrieve_lesson_reference_sources(&input, &deps2).await;
        assert_eq!(
            search
                .0
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "缓存命中 = 零网络"
        );
        let first: Vec<_> = fragments
            .iter()
            .map(|fragment| (fragment.path.clone(), fragment.text.clone()))
            .collect();
        let second: Vec<_> = replay
            .iter()
            .map(|fragment| (fragment.path.clone(), fragment.text.clone()))
            .collect();
        assert_eq!(first, second, "缓存回放片段逐字一致（真机 A/B 可复放）");
        // 留痕行：ok 状态 + 每一命中（保留与丢弃）+ 页读数 + 片段全文 +
        // round 2 的 query_terms / context_terms / wiki[].lang / pages[].via。
        let rows = journal_rows(&data_dir);
        assert_eq!(rows.len(), 2, "每课一行");
        let first_row = &rows[0];
        assert_eq!(first_row["status"], "ok");
        assert_eq!(
            first_row["query_terms"],
            serde_json::json!(["first-updater-wins"])
        );
        // 语境词 = 课程字段里的拉丁词元（并发控制/理解事务隔离均无）→ 空。
        assert_eq!(first_row["context_terms"], serde_json::json!([]));
        let hits = first_row["hits"].as_array().expect("hits array");
        assert_eq!(hits.len(), 6, "每一命中都留痕");
        assert_eq!(hits[0]["kept"], serde_json::json!(true));
        assert_eq!(hits[0]["tier"], "official");
        assert_eq!(hits[1]["kept"], serde_json::json!(false));
        assert_eq!(hits[1]["reason"], "tier_general");
        // round 2：百科命中保留（kept）——直查已覆盖同一词条，末位兜底被
        // 跳过（见 pages 的 covered_by_direct_lookup 行）。
        assert_eq!(hits[2]["kept"], serde_json::json!(true));
        assert_eq!(hits[2]["tier"], "encyclopedia");
        // 页读数：官方页 ok + PDF 跳过 + 403 如实留痕（第三页在 3 页上限内）。
        let pages = first_row["pages"].as_array().expect("pages array");
        assert!(
            pages
                .iter()
                .any(|page| page["status"] == "ok" && page["via"] == "official")
        );
        assert!(
            pages
                .iter()
                .any(|page| page["reason"] == "pdf_not_extractable"
                    && page["via"] == "official")
        );
        assert!(pages.iter().any(|page| page["status"] == "http_4xx"));
        assert!(
            pages
                .iter()
                .any(|page| page["via"] == "encyclopedia_hit"
                    && page["status"] == "skipped"
                    && page["reason"] == "covered_by_direct_lookup"),
            "直查覆盖的百科命中不重复抓：{pages:?}"
        );
        // 百科读数（连字符词 ↔ 空格标题 = title 命中面——归一化门的回归面）。
        let wiki = first_row["wiki"].as_array().expect("wiki array");
        assert_eq!(wiki[0]["found"], serde_json::json!(true));
        assert_eq!(wiki[0]["kept"], serde_json::json!(true));
        assert_eq!(wiki[0]["lang"], "en");
        assert_eq!(wiki[0]["matched_via"], "title");
        // 片段全文在留痕里（复审归属面）。
        let logged = first_row["fragments"].as_array().expect("fragments array");
        assert_eq!(logged.len(), fragments.len());
        for (logged, fragment) in logged.iter().zip(&fragments) {
            assert_eq!(logged["url"], serde_json::json!(fragment.path));
            assert_eq!(logged["text"], serde_json::json!(fragment.text));
            assert_eq!(logged["role"], "参考来源");
            assert!(
                logged["tier"] == "官方文档" || logged["tier"] == "百科",
                "{}",
                logged["tier"]
            );
        }
        reset_pacing_for_tests();
    }

    /// 间隔未满且步预算装不下等待：paced 跳过（零网络），留痕照写。
    /// 注入跳步时钟模拟「等待窗口内节流状态被并发推进」：deadline 取自
    /// 第一次读数（t0），判定读数已跳到 t0+25 s（预算只剩 5 s），而
    /// 「上次搜索」在 t0+12 s（还要等 7 s）——7 s 装不进 5 s → paced，
    /// 全程零睡眠零网络。
    #[tokio::test]
    #[serial_test::serial]
    async fn pacing_skips_when_interval_not_satisfiable_within_budget() {
        reset_pacing_for_tests();
        let dir = tempfile::tempdir().expect("tempdir");
        let base = Instant::now();
        {
            let mut state = pacing().lock().unwrap();
            state.last_search_at = Some(base + Duration::from_secs(12));
        }
        let input = sample_input("lesson-paced");
        // 跳步时钟：第 1 次读 t0（deadline = t0+30），第 2 次读 t0+25。
        let reads = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let clock: LessonSourceClock = {
            let reads = Arc::clone(&reads);
            Arc::new(move || {
                let step = reads.fetch_add(25_000, std::sync::atomic::Ordering::SeqCst);
                base + Duration::from_millis(step)
            })
        };
        let pages = canned_pages_factory();
        let deps = LessonSourceDeps {
            search: Some(&MustNotSearch),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(dir.path()),
            clock,
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert!(fragments.is_empty());
        let rows = journal_rows(dir.path());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "paced");
        // 搜索臂三次读数（deadline + 预约判定 + Wait 臂的预算重核），此后
        // 搜索放弃、百科直查照常：en 相预算核一次（已到点即 break），
        // en 全空 → zh 回退相再核一次——共五次读、每次步进 25 s
        // → 125 000 —— 零睡眠零网络。
        assert_eq!(
            reads.load(std::sync::atomic::Ordering::SeqCst),
            125_000,
            "paced 臂：三次搜索读数 + en/zh 各一次预算核（无等待无网络）"
        );
        reset_pacing_for_tests();
    }

    /// P2（缓存命中不占节流锚）：同一查询词的第二课（时钟仍在 20 s 间隔
    /// 内）走缓存——零等待、零 paced、零网络，status=ok；锚点不被第二课
    /// 推进（仍是第一课的真发时刻）。
    #[tokio::test]
    #[serial_test::serial]
    async fn cache_hit_does_not_consume_the_pacing_slot() {
        reset_pacing_for_tests();
        let search = CountingSearch(std::sync::atomic::AtomicUsize::new(0));
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let now = Instant::now();
        let input = sample_input("lesson-cache-slot");
        let pages = canned_pages_factory();
        // 第一课：真搜（锚点 = t0）。
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: clock_at(now, Duration::ZERO),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert!(!fragments.is_empty());
        assert_eq!(
            search
                .0
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(pacing().lock().unwrap().last_search_at, Some(now));
        // 第二课：时钟只走 2 s（间隔内）——缓存命中 → 不进节流、零网络。
        let pages2 = canned_pages_factory();
        let deps2 = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages2,
            data_dir: Some(&data_dir),
            clock: clock_at(now + Duration::from_secs(2), Duration::ZERO),
        };
        let replay = retrieve_lesson_reference_sources(&input, &deps2).await;
        assert_eq!(
            search
                .0
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "缓存命中 = 零网络"
        );
        let first: Vec<_> = fragments
            .iter()
            .map(|fragment| (fragment.path.clone(), fragment.text.clone()))
            .collect();
        let second: Vec<_> = replay
            .iter()
            .map(|fragment| (fragment.path.clone(), fragment.text.clone()))
            .collect();
        assert_eq!(first, second);
        // 两行留痕都是 ok；第二行零降级（无 paced / cooldown）。
        let rows = journal_rows(&data_dir);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["status"], "ok");
        assert_eq!(rows[1]["degraded"], serde_json::json!([]));
        // 锚点仍是第一课时刻（缓存臂不占锚）。
        assert_eq!(pacing().lock().unwrap().last_search_at, Some(now));
        reset_pacing_for_tests();
    }

    // ── P2（整步预算不软）：每次网络调用的超时按 min(8s, 剩余预算) 收口，
    // mock 按被给的 timeout 睡眠（tokio paused 时钟下瞬时推进——证明
    // 「被给的超时」被如实遵守；各段超时 ≤ 当时刻剩余 ⇒ 累计 ≤ 步预算）。

    /// 记录每次调用的 (语言, 操作, 授予超时) 并按超时睡眠的百科 mock。
    struct RecordingWiki {
        granted: Arc<Mutex<Vec<(&'static str, &'static str, Duration)>>>,
        relevant_title: bool,
    }
    #[async_trait::async_trait]
    impl EncyclopediaLookup for RecordingWiki {
        async fn search(
            &self,
            lang: WikiLang,
            _term: &str,
            timeout: Duration,
        ) -> Result<Vec<EncyclopediaSearchHit>, String> {
            self.granted
                .lock()
                .unwrap()
                .push((lang_tag(lang), "search", timeout));
            tokio::time::sleep(timeout).await;
            Ok(vec![EncyclopediaSearchHit {
                title: if self.relevant_title {
                    "First updater wins".into()
                } else {
                    "Windows 10".into()
                },
                snippet: String::new(),
            }])
        }
        async fn extract(
            &self,
            lang: WikiLang,
            _title: &str,
            timeout: Duration,
        ) -> Result<String, String> {
            self.granted
                .lock()
                .unwrap()
                .push((lang_tag(lang), "extract", timeout));
            tokio::time::sleep(timeout).await;
            Ok("Body text of the article.".into())
        }
    }

    /// 录制面的语言标记（短名——与留痕 `wiki[].lang` 同词表）。
    fn lang_tag(lang: WikiLang) -> &'static str {
        lang.as_str()
    }

    /// 记录授予超时并按它睡眠的取页工厂（页面 = 罐头 transaction-iso 页）。
    struct SleepingPages(Arc<Mutex<Vec<Duration>>>);
    #[async_trait::async_trait]
    impl nomifun_knowledge::source_url::PageFetcher for SleepingPages {
        async fn fetch_page(
            &self,
            raw_url: &str,
        ) -> Result<nomifun_knowledge::source_url::FetchedPage, nomifun_common::AppError> {
            let granted = self
                .0
                .lock()
                .unwrap()
                .last()
                .copied()
                .unwrap_or(Duration::ZERO);
            tokio::time::sleep(granted).await;
            Ok(nomifun_knowledge::source_url::FetchedPage {
                final_url: raw_url.to_owned(),
                title: Some("Transaction Isolation".into()),
                markdown: "PostgreSQL 隔离级别总览。\n\nfirst-updater-wins 的正段：\
                           the first transaction to update a row wins under this rule."
                    .into(),
                truncated: false,
            })
        }
    }

    /// 记录授予超时的取页工厂。
    fn recording_pages_factory(
        granted: Arc<Mutex<Vec<Duration>>>,
    ) -> impl Fn(Duration) -> Box<dyn nomifun_knowledge::source_url::PageFetcher> + Send + Sync
    {
        move |remaining: Duration| {
            granted
                .lock()
                .unwrap()
                .push(remaining);
            Box::new(SleepingPages(Arc::clone(&granted)))
        }
    }

    /// 搜索命中全部无关（零官方命中——页臂空转、门全拒）的罐头搜索。
    struct UnrelatedSearch;
    #[async_trait::async_trait]
    impl SearchProvider for UnrelatedSearch {
        fn name(&self) -> &str {
            "unrelated"
        }
        async fn search(&self, _: SearchQuery) -> Result<SearchResult, WebError> {
            Ok(SearchResult {
                provider: "unrelated".into(),
                hits: vec![SearchHit {
                    title: "完全无关的博客".into(),
                    url: "https://blog.example.com/x".into(),
                    snippet: "no concept words here".into(),
                    published_at: None,
                    rank: 1,
                }],
            })
        }
    }

    /// CJK 分支标题锚的罐头搜索（round 2 补丁，一致性快照案形状）：
    /// 第 1 命中摘要带概念词、标题无关（SQL Server 页形状）；第 2 命中
    /// 标题含概念短形。
    struct CjkAnchorSearch;
    #[async_trait::async_trait]
    impl SearchProvider for CjkAnchorSearch {
        fn name(&self) -> &str {
            "cjk-anchor"
        }
        async fn search(&self, _: SearchQuery) -> Result<SearchResult, WebError> {
            Ok(SearchResult {
                provider: "cjk-anchor".into(),
                hits: vec![
                    SearchHit {
                        title: "数据库快照（SQL Server）- Microsoft Learn".into(),
                        url: "https://learn.microsoft.com/zh-cn/sql/relational-databases/database-snapshots-ins"
                            .into(),
                        snippet: "数据库快照是一种一致性快照视图，记录某个时点的数据。"
                            .into(),
                        published_at: None,
                        rank: 1,
                    },
                    SearchHit {
                        title: "一致性快照与事务隔离的取舍".into(),
                        url: "https://www.postgresql.org/docs/current/transaction-iso.html"
                            .into(),
                        snippet: "隔离级别总览。".into(),
                        published_at: None,
                        rank: 2,
                    },
                ],
            })
        }
    }

    /// 跳步注入时钟：每次读数前进 `step`（fetch_add 返回旧值——首读取基点；
    /// 确定性推进，预算窗口跨阶段的演算面）。
    fn jump_clock(base: Instant, step: Duration) -> LessonSourceClock {
        let reads = Arc::new(std::sync::atomic::AtomicU64::new(0));
        Arc::new(move || {
            let n = reads.fetch_add(step.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
            base + Duration::from_millis(n)
        })
    }

    /// P2-3（页臂）：跳步时钟 +14 s——第 1 页的授予超时 = min(8s, 剩余 2s)
    /// = 2s；mock 睡足授予值；第 2 页顶预算到点降级，不再开新页。
    #[tokio::test(start_paused = true)]
    #[serial_test::serial]
    async fn step_budget_caps_page_fetch_timeouts() {
        reset_pacing_for_tests();
        let search = CountingSearch(std::sync::atomic::AtomicUsize::new(0));
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let base = Instant::now();
        let granted_pages = Arc::new(Mutex::new(Vec::new()));
        let pages = recording_pages_factory(Arc::clone(&granted_pages));
        let input = sample_input("lesson-budget-pages");
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&CannedWiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: jump_clock(base, Duration::from_secs(14)),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        // 第 1 页拿到 min(8s, 剩余 2s) = 2s；第 2 页预算到点不再开。
        assert_eq!(
            *granted_pages.lock().unwrap(),
            vec![Duration::from_secs(2)]
        );
        // 第 1 页片段在位；预算降级理由留痕。
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Official))
        );
        let rows = journal_rows(&data_dir);
        assert!(
            rows[0]["degraded"]
                .as_array()
                .expect("degraded array")
                .iter()
                .any(|value| value == "budget_exceeded")
        );
        reset_pacing_for_tests();
    }

    /// P2-3（维基搜索段）：跳步 +14 s——搜索授予 = min(8s, 剩余 2s) = 2s；
    /// mock 睡足授予值；搜索与取正文之间重核预算到点 → 不再取正文。
    #[tokio::test(start_paused = true)]
    #[serial_test::serial]
    async fn step_budget_caps_wiki_search_timeout() {
        reset_pacing_for_tests();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let base = Instant::now();
        let granted = Arc::new(Mutex::new(Vec::new()));
        let wiki = RecordingWiki {
            granted: Arc::clone(&granted),
            relevant_title: true,
        };
        let pages = canned_pages_factory();
        let input = sample_input("lesson-budget-wiki");
        let deps = LessonSourceDeps {
            search: Some(&UnrelatedSearch),
            wiki: Some(&wiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: jump_clock(base, Duration::from_secs(14)),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        // 搜索段拿到 min(8s, 剩余 2s) = 2s；取正文段预算到点不发生。
        assert_eq!(
            *granted.lock().unwrap(),
            vec![("en", "search", Duration::from_secs(2))]
        );
        assert!(
            fragments
                .iter()
                .all(|fragment| fragment.source_tier != Some(SourceTier::Encyclopedia))
        );
        let rows = journal_rows(&data_dir);
        assert!(
            rows[0]["degraded"]
                .as_array()
                .expect("degraded array")
                .iter()
                .any(|value| value == "budget_exceeded")
        );
        reset_pacing_for_tests();
    }

    /// P2-3（维基取正文段）：跳步 +8 s——搜索授予 min(8s, 剩余 14s) = 8s、
    /// 取正文授予 min(8s, 剩余 6s) = 6s（两段之间重核）；正身条目片段在位。
    #[tokio::test(start_paused = true)]
    #[serial_test::serial]
    async fn step_budget_caps_wiki_extract_timeout() {
        reset_pacing_for_tests();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        let base = Instant::now();
        let granted = Arc::new(Mutex::new(Vec::new()));
        let wiki = RecordingWiki {
            granted: Arc::clone(&granted),
            relevant_title: true,
        };
        let pages = canned_pages_factory();
        let input = sample_input("lesson-budget-wiki-extract");
        let deps = LessonSourceDeps {
            search: Some(&UnrelatedSearch),
            wiki: Some(&wiki),
            page_fetcher: &pages,
            data_dir: Some(&data_dir),
            clock: jump_clock(base, Duration::from_secs(8)),
        };
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        assert_eq!(
            *granted.lock().unwrap(),
            vec![
                ("en", "search", Duration::from_secs(8)),
                ("en", "extract", Duration::from_secs(6)),
            ]
        );
        // 正身条目片段在位（预算装得下——降级只发生在装不下时）。
        assert!(
            fragments
                .iter()
                .any(|fragment| fragment.source_tier == Some(SourceTier::Encyclopedia))
        );
        reset_pacing_for_tests();
    }

    // ── 真机冒烟（`#[ignore]`——普通 cargo test 不触网；ac16 探针读数）────
    // 运行：cargo test -p nomifun-learning lesson_sources_live_smoke
    //       -- --ignored --nocapture
    // 注意：DDG 反爬按 IP 计——本次会话至多跑一次（查询词缓存住，重跑只
    // 是缓存回放；换查询词 = 新的一次真搜）。维基与官方文档页可少量重跑。

    /// 端到端真机读数：一次 DDG 搜索（首更新者获胜 + 英文别名）+ 维基直查
    /// + 官方文档页取全文截段。读数进 stdout 与 lesson-sources.jsonl。
    #[tokio::test]
    #[ignore = "真机冒烟：触网（DDG 至多一次/会话，反爬按 IP 计）"]
    async fn lesson_sources_live_smoke() {
        reset_pacing_for_tests();
        let search = match flowy_web::provider::DuckDuckGoSearchProvider::try_new() {
            Ok(provider) => provider,
            Err(error) => {
                eprintln!("DDG provider unavailable: {error}");
                return;
            }
        };
        let wiki = WikipediaLookup::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let pages = production_page_fetcher_factory();
        let deps = LessonSourceDeps {
            search: Some(&search),
            wiki: Some(&wiki),
            page_fetcher: &pages,
            data_dir: Some(dir.path()),
            clock: system_clock(),
        };
        let input = LessonSourceInput {
            lesson_id: "live-smoke-lesson",
            course_id: "live-smoke-course",
            course_title: "数据库事务进阶",
            course_goal: "理解并发控制与隔离级别",
            learner_basis: "",
            lesson_title: "首更新者获胜",
            teaches_tiers: &[("首更新者获胜".to_owned(), "进阶".to_owned())],
            aliases: &[(
                "首更新者获胜".to_owned(),
                vec!["first-updater-wins".to_owned(), "lost update".to_owned()],
            )],
        };
        let started = Instant::now();
        let fragments = retrieve_lesson_reference_sources(&input, &deps).await;
        eprintln!("=== ac16 live smoke readings ===");
        eprintln!("wall ms: {}", started.elapsed().as_millis());
        for fragment in &fragments {
            eprintln!(
                "fragment: tier={:?} bytes={} url={} title={:?}",
                fragment.source_tier,
                fragment.text.len(),
                fragment.path,
                fragment.source_title,
            );
            eprintln!("  text head: {:?}…", &fragment.text.chars().take(120).collect::<String>());
        }
        let day = chrono::Local::now().format("%Y-%m-%d").to_string();
        let journal = dir
            .path()
            .join("observation")
            .join("learning-live")
            .join(day)
            .join("lesson-sources.jsonl");
        eprintln!("journal: {}", journal.display());
        eprintln!(
            "{}",
            std::fs::read_to_string(&journal).unwrap_or_else(|_| "<journal missing>".into())
        );
        reset_pacing_for_tests();
    }
}
