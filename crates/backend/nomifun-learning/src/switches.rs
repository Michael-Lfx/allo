//! 运维开关的公共取值判定（四轮吸收 k 系）：`NOMI_LEARNING_*` 系列的
//! off/0/false 语义归一住这里——各机制的公开判定函数只做委派，避免六份
//! 逐字相同的 match。
//!
//! 开关是运维级旋钮（不进 UI/用户配置面）：未设或其它取值 = 机制开启，
//! 只有明确写入 off/0/false（大小写与首尾空白宽容）才关闭。

/// 关闭取值判定：`off` / `0` / `false`（大小写与首尾空白宽容）。
pub fn is_off_switch_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false"
    )
}

/// 铸名门外部通行名证据开关（m11，ADR-0030 门内增强）：未设/其它取值 =
/// 开启；`off` = 零搜索零证据 = 现行为（证据获取器 fail-open 的总闸）。
pub const MINT_RESEARCH_SWITCH_ENV: &str = "NOMI_LEARNING_MINT_RESEARCH";

/// 铸名门外部证据开关判定（[`is_off_switch_value`] 同款语义）。
pub fn mint_research_enabled() -> bool {
    std::env::var(MINT_RESEARCH_SWITCH_ENV)
        .map(|value| !is_off_switch_value(&value))
        .unwrap_or(true)
}

/// m7 任务资源闸的开关环境变量（`NOMI_LEARNING_TASK_GATE`）：off/0/false =
/// 无上限直跑（闸前行为）；未设或其它取值 = 过闸（在跑上限 5 + FIFO 排队
/// + 排队可见/可取消）。
pub const TASK_GATE_SWITCH_ENV: &str = "NOMI_LEARNING_TASK_GATE";

/// 任务资源闸关闭判定（off/0/false，大小写与首尾空白宽容）。
pub fn is_task_gate_disabled_value(value: &str) -> bool {
    is_off_switch_value(value)
}

/// 碎片裁决阻断开关（m9 补接，learnhub `settings.review_fragment_enforce`
/// 的 allo 开关位）：**缺省关闭**——这是本仓第一个缺省关的运维开关（阻断门
/// 缺省不开：用语表 v0 未成熟前机械阻断是假阳性放大器，m4 Resolution 同
/// learnhub #176 实证）。取值语义与全仓约定**反向**：
/// - 未设 / off / 0/false = 关（v1 report-only——评审碎片面照跑，未处置
///   片段只降 findings 不打回）；
/// - 其它取值（on/1/true/…）= 开：未处置片段合成打回问题（L1 级门失败，
///   走既有评审重裁回路）。
pub const LEXICON_ENFORCE_SWITCH_ENV: &str = "NOMI_LEARNING_LEXICON_ENFORCE";

/// 碎片裁决阻断开关判定（**缺省关**——与 [`is_off_switch_value`] 的「未设
/// = 开」约定反向，见常量注记）：未设 = 关；显式非 off 取值 = 开。
pub fn lexicon_enforce_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 碎片裁决阻断开关的进程读数（[`lexicon_enforce_enabled_value`] 同款语义）。
pub fn lexicon_enforce_enabled() -> bool {
    lexicon_enforce_enabled_value(std::env::var(LEXICON_ENFORCE_SWITCH_ENV).ok().as_deref())
}

/// m10 自动补批的环境闸环境变量（`NOMI_LEARNING_AUTO_REFILL`）：off/0/false
/// = 自动补批关（verdict 恒 Disabled、端点如实读数）；未设或其它取值 = 开
/// （设置开关 `learning.autoRefillEnabled` 正常起作用）。
pub const AUTO_REFILL_SWITCH_ENV: &str = "NOMI_LEARNING_AUTO_REFILL";

/// 自动补批环境闸关闭判定（off/0/false，大小写与首尾空白宽容）。
pub fn is_auto_refill_disabled_value(value: &str) -> bool {
    is_off_switch_value(value)
}

/// verify_math 批量核验开关（u05，`NOMI_LEARNING_VERIFY_BATCH`）：未设 =
/// 开（**缺省 on（2026-11-07 真机 A/B 达标）**——收尾提交统一翻 on。票面
/// 主指标：verify_math 调用次数 / 总 LLM 调用数 / 累计输入字符；推翻条件
/// = claim 覆盖下降 >20% 或 math_verify failed 上升 → 默认 off）；显式
/// on/1/true = 开（批量面在位，单 claim 形状向后兼容照旧可用）；
/// off/0/false = 关——工具 schema/描述/R14 条款逐字节回退基线单 claim
/// 形状（同二进制对照臂）。
pub const VERIFY_BATCH_SWITCH_ENV: &str = "NOMI_LEARNING_VERIFY_BATCH";

/// verify_math 批量核验开关判定（取值注入面，纯函数——测试不触进程 env）。
/// **缺省 on（2026-11-07 真机 A/B 达标）**：未设 = 批量面；off 系 = 基线
/// 单 claim 形状。
pub fn verify_batch_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// verify_math 批量核验开关的进程读数（[`verify_batch_enabled_value`] 同款语义）。
pub fn verify_batch_enabled() -> bool {
    verify_batch_enabled_value(std::env::var(VERIFY_BATCH_SWITCH_ENV).ok().as_deref())
}

/// 课时历史压缩实验开关（u06，`NOMI_LEARNING_LESSON_HISTORY_COMPACT`）：
/// **缺省 off**——高风险项（压缩后模型看不到自己写过的正文，可能伤跨节
/// 一致性），与碎片裁决闸同款「缺省关、显式开」反向语义：未设 / off / 0 /
/// false = 关（历史逐字节重发，基线行为）；其它取值（on/1/true/…）= 开
/// （已落库正文在历史中换摘要 + ls_inspect 可取回原文）。缺省值待真机
/// A/B（输入字符降 ≥40% 且护栏全过）才翻 on。
pub const LESSON_HISTORY_COMPACT_SWITCH_ENV: &str = "NOMI_LEARNING_LESSON_HISTORY_COMPACT";

/// 课时历史压缩开关判定（**缺省关**——取值语义与 [`verify_batch_enabled_value`]
/// 反向，见常量注记）：未设 = 关；显式非 off 取值 = 开。
pub fn lesson_history_compact_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 课时历史压缩开关的进程读数（[`lesson_history_compact_enabled_value`] 同款语义）。
pub fn lesson_history_compact_enabled() -> bool {
    lesson_history_compact_enabled_value(std::env::var(LESSON_HISTORY_COMPACT_SWITCH_ENV).ok().as_deref())
}

/// 调用留痕挂载开关（o2，`NOMI_LEARNING_CALL_ARCHIVE`）：未设/off/0/false =
/// 关（生产缺省——挂载面零改动）；显式其它取值 = 开。开 = 生产/dev 接线把
/// LiveLearningCompleter 包进 ArchivingCompleter（`observation/learning-dev/
/// run-*/calls.jsonl` 逐调用一行，system/user/response 全文 + per-call
/// usage）。与 learning-smoke 的挂载（必挂）同机制不同目录，互不混写。
pub const CALL_ARCHIVE_SWITCH_ENV: &str = "NOMI_LEARNING_CALL_ARCHIVE";

/// 调用留痕开关判定（取值注入面，纯函数——测试不触进程 env）。
pub fn call_archive_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 调用留痕开关的进程读数（[`call_archive_enabled_value`] 同款语义）。
pub fn call_archive_enabled() -> bool {
    call_archive_enabled_value(std::env::var(CALL_ARCHIVE_SWITCH_ENV).ok().as_deref())
}

/// live 调用档案开关（rs1，`NOMI_LEARNING_LIVE_ARCHIVE`）：行内含 prompt/
/// 回包全文，隐私面要求关臂零写入零建目录（不是只不落盘不采集）。按日
/// 目录（`observation/learning-live/YYYY-MM-DD/`，live 无 run 概念）。取值
/// 三臂：显式 off/0/false = 关（任何渠道缺省之上的隐私总闸——dev 渠道
/// 缺省 on 也压不住显式 off）；显式其它取值 = 开；未设 = 调用方注入的
/// 渠道缺省（渠道判定缝在 app 层 `crate::channel`，stable 缺省关、dev
/// 渠道缺省 on 供真机法证随开随查——env 名与取值语义单源住址仍在本
/// 文件，app 层只注入缺省值）。与 o2 的 [`CALL_ARCHIVE_SWITCH_ENV`]（按
/// run，learning-dev/）同缝不同目录：接线处本开关优先，二者皆开不双层
/// 包（写放大）。
pub const LIVE_ARCHIVE_SWITCH_ENV: &str = "NOMI_LEARNING_LIVE_ARCHIVE";

/// live 档案开关判定（取值注入面，纯函数——测试不触进程 env）。`value`
/// = None 是「未设」臂，返回调用方按渠道注入的 `unset_default`。
pub fn live_archive_enabled_value(value: Option<&str>, unset_default: bool) -> bool {
    match value {
        Some(value) => !is_off_switch_value(value),
        None => unset_default,
    }
}

/// live 档案开关的进程读数：`unset_default` 由调用方按渠道注入
/// （stable = false；dev 渠道 = true）。
pub fn live_archive_enabled_with_unset_default(unset_default: bool) -> bool {
    live_archive_enabled_value(
        std::env::var(LIVE_ARCHIVE_SWITCH_ENV).ok().as_deref(),
        unset_default,
    )
}

/// 开放题评审执行器开关（n5 机制面开关臂，`NOMI_LEARNING_OPEN_JUDGE`）：
/// 未设或其它取值 = 新评审链（重试环 N=2 带原因回灌 + 90s 显式超时 +
/// complete_json_with_thinking 通道 + schema 互斥校验）；off/0/false =
/// 旧 `grade_open_answer` 单次裸调路径（同二进制对照臂——双臂验证用，
/// off 臂缺 missing_points 语义，对照卡按此读数）。
pub const OPEN_JUDGE_SWITCH_ENV: &str = "NOMI_LEARNING_OPEN_JUDGE";

/// 开放题评审执行器开关判定（取值注入面，纯函数——测试不触进程 env）。
pub fn open_judge_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 开放题评审执行器开关的进程读数（[`open_judge_enabled_value`] 同款语义）。
pub fn open_judge_enabled() -> bool {
    open_judge_enabled_value(std::env::var(OPEN_JUDGE_SWITCH_ENV).ok().as_deref())
}

// ── 模型可用性修复波（u 系）与同形相邻开关的三件套收拢 ─────────────────
// u01 REDRAFT_SPLICE / u03 REVIEW_CONTEXT_V2 / u04 ANTI_LOOP / u07
// TIER_PRIORITY / u10 VARIANT_V2 五个本波开关与同形相邻的 EST_BUDGET
//（k03）原散在 learning_graph/mod.rs、lesson_draft.rs、
// generation/activities.rs 各自维护三件套（ENV 常量 + 进程读数 + 取值
// 判定）；本文件是唯一住址，原模块以 `pub(crate) use`（或既有 `pub use`
// 链）再导出保持旧路径，调用点零改动。取值面统一肯定式命名
// `*_enabled_value(Option<&str>)`（纯函数——测试不触进程 env）。

/// 测试级 env 窗口守卫：`NOMI_LEARNING_*` 开关是进程全局态——写 env 的
/// 测试必须 `#[serial_test::serial]` 互斥，Drop 时恢复原值（非串行的
/// save/restore 会泄漏进并行测试）；`value = None` = 移除该变量（「未设」
/// 缺省臂）。此前 growth_retry.rs / learning_graph/mod.rs /
/// lesson_draft.rs / nomifun-ai-agent lesson_content_loop.rs 四份逐字
/// 重复的脚手架合并为这一份（ai-agent 经 `nomifun_learning::` 引用同一
/// 份）。测试辅助面：产品代码不写 env。
pub fn switch_env_guard(env_var: &'static str, value: Option<&str>) -> impl Drop {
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
    match value {
        Some(value) => unsafe { std::env::set_var(env_var, value) },
        None => unsafe { std::env::remove_var(env_var) },
    }
    Restore(env_var, previous)
}

/// 点修回填的运维开关（u01，模型可用性修复波）：置 off/0/false = 回填臂
/// 休眠——重裁候选稿不回填、守卫文案与修订纪律逐字回基线形（off 臂）；
/// 未设 = 开（**缺省 on（2026-11-07 真机 A/B 达标）**——收尾提交统一翻
/// on）；显式非 off 取值 = 开。on 臂三件：①重裁解析
/// 后守卫前，上一稿中不在点名集、候选稿同标题仍在的节点整对象回填（抹掉
/// 标点/措辞漂移——真机 run-1793951137445：重裁把未点名节点 purpose
/// 「粗/中/细」写成「粗、中、细」→ 守卫拦 → 原地重试又改另一节点 → 二次
/// 越权耗轮）；②守卫文案改指令式并给「从上一稿复制该节点 JSON」的可执行
/// 出口；③修订纪律补回填句（改了也白改，模型不再被要求搬运未点名节点）。
pub const REDRAFT_SPLICE_SWITCH_ENV: &str = "NOMI_LEARNING_REDRAFT_SPLICE";

/// 点修回填开关判定（取值注入面，纯函数——测试不触进程 env）。缺省
/// on（2026-11-07 真机 A/B 达标）。
pub fn redraft_splice_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 点修回填是否开启（未设 = 开；显式非 off 取值 = 开）。
pub fn redraft_splice_enabled() -> bool {
    redraft_splice_enabled_value(std::env::var(REDRAFT_SPLICE_SWITCH_ENV).ok().as_deref())
}

/// 评审输入补全的运维开关（u03，模型可用性修复波）：置 off/0/false = 补全
/// 臂休眠——评审 user 不渲染候选词块、系统提示词不织两条款（off 臂逐字节
/// 回基线）；未设 = 开（**缺省 on（2026-11-07 真机 A/B 达标）**——收尾提
/// 交统一翻 on）；显式非 off 取值 = 开。on 臂三件：
/// ①评审 user 每条提名下渲染「挂号表候选词」——定义原文的连续 CJK 片段
/// 机械切出（不掩码），常识/缺失行的 term 逐字照抄有源（真机两次挂号表
/// 违约都死在机械层只给掩码残片、模型凭记忆复述定义：滤杯循环自证、
/// 「可溶物质」案）；②一条 problem 的 issue 可并列指名多词（顿号分隔），
/// 名词裁决按词核验不受 8 条上限约束（run-1793859632428：判 11 个名词时
/// 7 个无法逐条指名的算术死结）；③「宁放勿错」与碎片「拿不准按名词」两
/// 类不确定默认的分工厘清。
pub const REVIEW_CONTEXT_V2_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_CONTEXT_V2";

/// 评审输入补全开关判定（取值注入面，纯函数——测试不触进程 env）。
pub fn review_context_v2_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 评审输入补全是否开启（未设 = 开；显式非 off 取值 = 开）。
pub fn review_context_v2_enabled() -> bool {
    review_context_v2_enabled_value(std::env::var(REVIEW_CONTEXT_V2_SWITCH_ENV).ok().as_deref())
}

/// 反循环臂的运维开关（u04，模型可用性修复波）：置 off/0/false = 三件全
/// 休眠、提示词逐字节回基线；未设 = 开（**缺省 on（2026-11-07 真机 A/B
/// 达标）**——收尾提交统一翻 on）；显式非 off
/// 取值 = 开。on 臂三件：①课程语境词——课程标题 + 学习目标的确定性切片（复用
/// generation 的 term_slices）渲染为「可作定义的背景用语，不单独要求挂
/// 号；作为本节点教学对象（teaches）时照常挂号」，进教练首批块与评审
/// user，并加入点名清单已知面（这些词不再作为碎片下发）——空已教账 +
/// 判据①要求每个领域词有出处的死结由此解开（「手冲咖啡」课的入门定义不
/// 可能不用「手冲/冲煮/咖啡粉」）；②评审翻案锁——有状态复审时前轮意见
/// 随评审 user 回灌并锁定「按前轮意见做出的修改本身不得再判为问题；对
/// 同一词源的前轮判定（如已判常识/已判缺失），无新证据不得改判——认为
/// 前轮判定有误时写进 findings 说明，不得以改判方式打回」（w04 补全；
/// 反乒乓纪律此前只约束教练，评审不受约束才有了跨轮翻案）；③教练声
/// 明面条款补「边界只写一次」——『不教 X / 留待后续』只写 scope，intent
/// 只写角色，不再两字段各写一遍（5 节点 4 个重复的边界声明）。
pub const ANTI_LOOP_SWITCH_ENV: &str = "NOMI_LEARNING_ANTI_LOOP";

/// 反循环臂开关判定（取值注入面，纯函数——测试不触进程 env）。缺省
/// on（2026-11-07 真机 A/B 达标）。
pub fn anti_loop_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 反循环臂是否开启（未设 = 开；显式非 off 取值 = 开）。
pub fn anti_loop_enabled() -> bool {
    anti_loop_enabled_value(std::env::var(ANTI_LOOP_SWITCH_ENV).ok().as_deref())
}

/// 图课时「时长预算」行与超容自报的运维开关（k03，learnhub #154）：
/// 置 off/0/false 时不注入预算行、计划工具的自报键按缺席处理（=旧行为）。
/// 与 `NOMI_LEARNING_SOURCE_PLAN` 同款进程内运维开关，不进 UI/用户配置面。
pub const EST_BUDGET_SWITCH_ENV: &str = "NOMI_LEARNING_EST_BUDGET";

/// 时长预算开关判定（取值注入面，纯函数——测试不触进程 env）。
pub fn est_budget_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 时长预算机制是否开启（未设/其它值 = 开启）。
pub fn est_budget_enabled() -> bool {
    est_budget_enabled_value(std::env::var(EST_BUDGET_SWITCH_ENV).ok().as_deref())
}

/// 档位优先序运维开关（u07，`NOMI_LEARNING_TIER_PRIORITY`）：只管两项
/// 模型可见面——①生成系统提示词的「档位优先序」条款（ai-agent 面）；
/// ②本面审计的节长上限 warning（`section_over_budget`）。未设 = 开（
/// **缺省 on（2026-11-07 真机 A/B 达标）**——收尾提交统一翻 on；票面推
/// 翻条件：on 臂知道档出现「只剩定义、无情境
/// 引入」类空心化 → 默认 off）；显式非 off 取值 = 开；off/0/false = 关
///（两处逐字节回基线）。修复轮上下文注入与发布前数学失败回给模型两项为
/// 机械正确性补全，**不挂本开关**（票面明示）。
pub const TIER_PRIORITY_SWITCH_ENV: &str = "NOMI_LEARNING_TIER_PRIORITY";

/// 档位优先序开关判定（取值注入面，纯函数——测试不触进程 env）。缺省
/// on（2026-11-07 真机 A/B 达标）。
pub fn tier_priority_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 档位优先序开关的进程读数（[`tier_priority_enabled_value`] 同款语义）。
pub fn tier_priority_enabled() -> bool {
    tier_priority_enabled_value(std::env::var(TIER_PRIORITY_SWITCH_ENV).ok().as_deref())
}

/// 变式链 V2 开关（u10，正优化验收协议）：`NOMI_LEARNING_VARIANT_V2`——on
/// 臂装配变式判底（有正文才装、缺席如实跳过）、证据逐字核、按题型契约、
/// 变式指令独立段；off 臂与基线逐字节一致（单测钉住）。未设 = 开（**缺省
/// on（2026-11-07 真机 A/B 达标）**——变式成功率/违约重试/证据逐字命中
/// 改善且护栏不劣化，收尾提交统一翻 on）。
pub const VARIANT_V2_SWITCH_ENV: &str = "NOMI_LEARNING_VARIANT_V2";

/// 变式链 V2 开关判定（取值注入面，纯函数——测试不触进程 env）。
pub fn variant_v2_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 自动补批墙钟预算的秒数开关（rs8，learnhub #257
/// `AUTO_REFILL_GROW_BUDGET_SECS` 同款语义）：从自动补批任务起算的墙钟
/// 上界，到点后不再发起新的起草/评审/重裁——已过全部门的批本尝试照常
/// 落位，未过门的批可见失败（缺口点名）。预算只注入自动补批臂
/// （settlement / auto_refill 两个触发源）的 `run_growth`；手动 grow 不
/// 注入——上游同款区分：自动触发的无界尾巴发生在用户不在场的后台，
/// 可预测性比完成率重要。取值：未设 = **关**（预算不注入——见下）；设正
/// 整数秒 = 该预算窗口；`0` = 关；非法值（非数字/负数）回退「关」并 warn
/// 一次留痕（与 rs7 就绪目标开关同律）。
///
/// **缺省关的依据（2026-11-24 真机 A/B，rs8 票 Resolution）**：600s 缺省在
/// allo 上把一轮「慢但能成」的自动补批截成了失败（起草 252s + 评审 301s +
/// 重裁 145s 即到点，3 个在途节点作废）。allo 单次评审思考 ~5 分钟，一次
/// 返工就吃满 10 分钟——上游 #257 的 600 建立在他们批次更小、单次评审更快
/// 的形态上。预算的收益（给无界尾巴设上界）尚无数据证明，故缺省不设；
/// 开关保留为运维面，缺省值待 ADR-0018 落地后（评审输入减约三分之一）的
/// 新数据再定。
pub const AUTO_REFILL_BUDGET_SECS_ENV: &str = "NOMI_LEARNING_AUTO_REFILL_BUDGET_SECS";

/// 预算缺省：关（`None`——预算不注入）。曾为 600（learnhub #257 同款），
/// 2026-11-24 真机读数后改关，依据见环境变量常量文档。
pub const AUTO_REFILL_BUDGET_DEFAULT_SECS: Option<u64> = None;

/// 非法取值的 warn 一次性留痕（进程级一次——逐次 warn 会在每次读数刷日
/// 志；多份不同非法值只记首份，运维面足够定位。与
/// [`warn_invalid_ready_target_once`] 同律同形）。
fn warn_invalid_auto_refill_budget_secs_once(raw: &str) {
    static WARN_ONCE: std::sync::Once = std::sync::Once::new();
    WARN_ONCE.call_once(|| {
        tracing::warn!(
            raw,
            "NOMI_LEARNING_AUTO_REFILL_BUDGET_SECS 非法（合法域：非负整数的秒数），回退缺省（关）"
        );
    });
}

/// 预算秒数判定（取值注入面，纯函数——测试不触进程 env）：`None` = 关
/// （预算不注入），`Some(secs)` = 预算窗口秒数；未设与非法值同为缺省
/// （关；非法值留痕见 [`warn_invalid_auto_refill_budget_secs_once`]）。
pub fn auto_refill_budget_secs_value(value: Option<&str>) -> Option<u64> {
    match value {
        None => AUTO_REFILL_BUDGET_DEFAULT_SECS,
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(secs) => Some(secs),
            // 非法值回退缺省（与「未设」同窗——返回值面不漂）并 warn 一次
            // 留痕：坏配置可定位，不静默。
            Err(_) => {
                warn_invalid_auto_refill_budget_secs_once(raw);
                AUTO_REFILL_BUDGET_DEFAULT_SECS
            }
        },
    }
}

/// 自动补批墙钟预算秒数（未设 = 关；设正整数秒 = 该窗口；`0` = 关；非法值
/// 回退关并 warn 一次留痕）。
pub fn auto_refill_budget_secs() -> Option<u64> {
    auto_refill_budget_secs_value(std::env::var(AUTO_REFILL_BUDGET_SECS_ENV).ok().as_deref())
}

/// 变式链 V2 是否开启（未设 = 开；显式非 off 取值 = 开）。
pub fn variant_v2_enabled() -> bool {
    variant_v2_enabled_value(std::env::var(VARIANT_V2_SWITCH_ENV).ok().as_deref())
}

// ── rs7 就绪目标单旋钮（learning-review-subtraction 波）────────────────────

/// rs7 就绪目标开关环境变量（`NOMI_LEARNING_READY_TARGET`）：单旋钮联动调
/// 学习图的节奏常数——未设 = 5/3 现行为（零变化）；设 N（合法域 2-5）→
/// 就绪目标 = N、触发水位 = max(N-2, 1)（保持 trigger = target − 2 的既有
/// 水位关系，单开关不双调）；越界/非法 → 回退缺省并 warn 一次留痕。批上限
/// MAX_BATCH_NODES 不联动（rs7 不碰批上限：批大小由缺口决定，目标小了批
/// 自然小）。
pub const READY_TARGET_SWITCH_ENV: &str = "NOMI_LEARNING_READY_TARGET";

/// 就绪节点补货目标的缺省值（learnhub 的「7」→ allo 吸收时降至 5，门与
/// 提示词同源的唯一数字，ADR-0009；rs7 真机 A/B 若 3 档胜出按 R-c 改此处
/// 并续写调参史）。
pub const DEFAULT_READY_TARGET: usize = 5;

/// 水位联动规则单源（rs7）：trigger = max(target − 2, 1)——target=5 得
/// 历史常数 3；target=2 时下限 1 兜底（0 水位 = 永不自动补批，禁之）。
pub fn ready_trigger_for_target(target: usize) -> usize {
    target.saturating_sub(2).max(1)
}

/// 非法/越界取值的 warn 一次性留痕（进程级一次——逐次 warn 会在每次读数
/// 刷日志；多份不同非法值只记首份，运维面足够定位）。
fn warn_invalid_ready_target_once(raw: &str) {
    static WARN_ONCE: std::sync::Once = std::sync::Once::new();
    WARN_ONCE.call_once(|| {
        tracing::warn!(
            raw,
            "NOMI_LEARNING_READY_TARGET 非法/越界（合法域：2-5 的整数），回退缺省 5/3"
        );
    });
}

/// 就绪目标开关判定（取值注入面，纯函数——测试不触进程 env）：未设 =
/// [`DEFAULT_READY_TARGET`]；合法域 2-5（首尾空白宽容）照设；越界/非法
/// 回退缺省（留痕见 [`warn_invalid_ready_target_once`]）。
pub fn ready_target_value(value: Option<&str>) -> usize {
    let Some(raw) = value else {
        return DEFAULT_READY_TARGET;
    };
    match raw.trim().parse::<usize>() {
        Ok(target) if (2..=5).contains(&target) => target,
        _ => {
            warn_invalid_ready_target_once(raw);
            DEFAULT_READY_TARGET
        }
    }
}

/// 就绪目标的进程读数（[`ready_target_value`] 同款语义）。
pub fn ready_target() -> usize {
    ready_target_value(std::env::var(READY_TARGET_SWITCH_ENV).ok().as_deref())
}

/// 触发水位的进程读数（联动 [`ready_trigger_for_target`]——单旋钮不双调）。
pub fn ready_trigger() -> usize {
    ready_trigger_for_target(ready_target())
}

// ── m3 概念缺口回灌教练（learning-maintenance-loop 波）────────────────────

/// 概念缺口回灌开关（m3，`NOMI_LEARNING_COACH_FINDINGS_INPUT`）：**缺省
/// on**——真机 A/B（2026-11-26，同一门课十二轮配对快照）通过后才翻：开臂
/// 4/6 轮补出了缺口概念（24 个「轮 × 概念」格中 10 个），关臂 0/6，两模型
/// 方向一致；评审打回率 6/10 对 5/9 持平，重裁各 2 次，无跑偏节点。显式
/// off / 0 / false = 关（教练上下文不读评审留痕，提示词逐字节回基线）；其它
/// 取值（on/1/true/…）= 开（service 装配教练上下文时从 findings 表取概念缺口，
/// 渲染为教练面专属的【未处置概念缺口（评审留痕）】块）。回退：置
/// `NOMI_LEARNING_COACH_FINDINGS_INPUT=off`。
pub const COACH_FINDINGS_INPUT_SWITCH_ENV: &str = "NOMI_LEARNING_COACH_FINDINGS_INPUT";

/// 概念缺口回灌开关判定（**缺省开**——取值语义与 [`verify_batch_enabled_value`]
/// 反向，见常量注记；取值注入面，纯函数——测试不触进程 env）：未设 = 开；
/// 显式 off 取值 = 关。
pub fn coach_findings_input_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 概念缺口回灌开关的进程读数（[`coach_findings_input_enabled_value`] 同款语义）。
pub fn coach_findings_input_enabled() -> bool {
    coach_findings_input_enabled_value(std::env::var(COACH_FINDINGS_INPUT_SWITCH_ENV).ok().as_deref())
}

/// 挂号表循环自证行作废开关（sf13，`NOMI_LEARNING_PROVENANCE_VOID_CIRCULAR`）：
/// **缺省 on（机械必然项）**——真机 pg1 第 1 批评审回包里一行 term≠concept
/// 循环自证把 24 行整表打废（带死因重试模型原样保留该行 → Degraded 放行且
/// 评审实际没做），行级作废是评审链能做实事的前提；执法档改动，留可回退面。
/// 取值三态（[`verify_batch_enabled_value`] 同款 DEFAULT 常量形态）：未设 =
/// 缺省 on；显式 on/1/true/… = 开（永远生效）；显式 off/0/false = 关——
/// 循环自证/自落行回到整表 Err 基线（逐字节，测试钉），伪已教 staged 档
/// report-only 一并收回。off 臂回退条件见票面（「该打不打」的放行即回放臂
/// 方向锚翻转时置 off）。
pub const PROVENANCE_VOID_CIRCULAR_SWITCH_ENV: &str = "NOMI_LEARNING_PROVENANCE_VOID_CIRCULAR";

/// 循环自证行作废开关判定（取值注入面，纯函数——测试不触进程 env）。缺省
/// on（机械必然项）：未设 = 作废出口；显式 off 取值 = 基线逐字节。
pub fn provenance_void_circular_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(true)
}

/// 循环自证行作废开关的进程读数（[`provenance_void_circular_enabled_value`]
/// 同款语义）。
pub fn provenance_void_circular_enabled() -> bool {
    provenance_void_circular_enabled_value(
        std::env::var(PROVENANCE_VOID_CIRCULAR_SWITCH_ENV).ok().as_deref(),
    )
}

/// 禁换指与修法排序的提示词开关（sf14，`NOMI_LEARNING_NO_REFERENCE_SWAP`）：
/// **缺省 on（sf14 正式 A/B 达标——收尾提交统一翻 on，只改
/// [`NO_REFERENCE_SWAP_DEFAULT`]）**。取值三态：未设 = 走缺省（on）；
/// 显式 on/1/true/… = 开（永远生效）；显式 off/0/false = 关（永远生效）。
/// on 臂三件（模型可见面，全部提示词，探针已真模型验证的候选文本）：
/// ①评审面「裁名词」的修法菜单改「教 ≻ 用语表 ≻ 改写（末位，不得换指）」
///（[`crate::learning_graph::concept_review_system`] 碎片契约的名词行）；
/// ②合成 advice（未处置碎片 report-only / enforce 两档）同步排序并禁换指
///（「移出本批」四字两臂都不得出现——t9 机械摘节点触发词）；
/// ③教练面「铸名≠供给」条尾新增两条——改写定义绕开出处不得换指 +
/// scope/intent 承诺动作的批内兄弟禁供给（[`crate::learning_graph::coach_system`]）。
/// off 臂 = 三处逐字节基线（差分型测试钉）。
pub const NO_REFERENCE_SWAP_SWITCH_ENV: &str = "NOMI_LEARNING_NO_REFERENCE_SWAP";

/// 禁换指开关缺省：**on（sf14 正式 A/B 达标，2026-11-30 收尾提交翻 on）**。
/// 依据 = 正式 A/B（40 次真模型调用，读数 `sf-probe/logs/sf14-formal-ab.md`）：
/// M3 方向锚 11/15 vs off 10/15 且逐夹具 on ≥ off−1；M4 护栏全守（放行锚
/// 打回率、降级率、「移出本批」计数均不升，elapsed 均值 −13%）；M1 方向性
/// 达标（on 臂 problems 全部「教」居首、改写居首归零）。票面 Resolution 见
/// `docs/tracker/learning-stability-foundation/tickets/sf14-no-reference-swap.md`。
pub const NO_REFERENCE_SWAP_DEFAULT: bool = true;

/// 禁换指开关判定（取值注入面，纯函数——测试不触进程 env）：未设 =
/// [`NO_REFERENCE_SWAP_DEFAULT`]；显式非 off 取值 = 开；显式 off 取值 = 关。
pub fn no_reference_swap_enabled_value(value: Option<&str>) -> bool {
    value
        .map(|value| !is_off_switch_value(value))
        .unwrap_or(NO_REFERENCE_SWAP_DEFAULT)
}

/// 禁换指开关的进程读数（[`no_reference_swap_enabled_value`] 同款语义）。
pub fn no_reference_swap_enabled() -> bool {
    no_reference_swap_enabled_value(
        std::env::var(NO_REFERENCE_SWAP_SWITCH_ENV).ok().as_deref(),
    )
}

/// 评审碎片切词压缩开关（ac6-2，`NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT`）：
/// **缺省 off**——点名清单是模型可见输入，真机配对 A/B（off vs on，同冻结
/// 二进制）验收前默认关闭。取值语义（同 `LESSON_HISTORY_COMPACT` 缺省关）：
/// - 未设 / off / 0 / false = 关（现行 `grounding_runs` + `normalize_run`
///   逐字节一致，基线对照臂）；
/// - 其它取值（on / 1 / true / …）= 开（提取侧切词掩码补充领域无关的
///   元语言/教学框架粘连词、修正 `LEAD` 剥「来」伤「来流」、剥除 ≥3 字片段
///   尾随方位助词「中/内/上/下」与声明面范围动词前缀「教/做/判」，消灭
///   「流动压算出」「辨认纹影图中」等跨词脏片并压缩碎片数，零真术语丢失）。
pub const REVIEW_FRAGMENT_COMPACT_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT";

/// 评审碎片切词压缩开关判定（**缺省关**；取值注入面，纯函数——测试不触进程 env）。
pub fn review_fragment_compact_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 评审碎片切词压缩开关的进程读数（[`review_fragment_compact_enabled_value`] 同款语义）。
pub fn review_fragment_compact_enabled() -> bool {
    review_fragment_compact_enabled_value(
        std::env::var(REVIEW_FRAGMENT_COMPACT_SWITCH_ENV).ok().as_deref(),
    )
}

/// 挂号表候选名词细粒度抽取开关（ac6-2，`NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS`）：
/// **缺省 off**——评审 user 的【挂号表候选词】块是模型可见输入，真机配对 A/B
/// 验收前默认关闭。取值语义：
/// - 未设 / off / 0 / false = 关（现行 `verbatim_cjk_candidates` 仅按标点切整句
///   分句，与基线逐字节一致）；
/// - 其它取值（on / 1 / true / …）= 开（在 `NOMI_LEARNING_REVIEW_CONTEXT_V2`
///   开启前提下，改用机械切分的定义原文原子候选词——按虚字与领域无关元语言动词
///   拆开长句，每条候选严格为定义原文逐字子串、过 `term_grounded`，让模型直接
///   点选而非凭语义复述组词）。
pub const REVIEW_CANDIDATE_NOUNS_SWITCH_ENV: &str = "NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS";

/// 挂号表候选名词细粒度抽取开关判定（**缺省关**；纯函数——测试不触进程 env）。
pub fn review_candidate_nouns_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 挂号表候选名词细粒度抽取开关的进程读数（[`review_candidate_nouns_enabled_value`] 同款语义）。
pub fn review_candidate_nouns_enabled() -> bool {
    review_candidate_nouns_enabled_value(
        std::env::var(REVIEW_CANDIDATE_NOUNS_SWITCH_ENV).ok().as_deref(),
    )
}

// ── ac6-1 基础语域条件化（learning-advanced-course-probe 波）──────────────
// 两开关都**缺省 off**（取值语义与 [`lexicon_enforce_enabled_value`] 同款
// 反向：未设 = 关；显式非 off 取值 = 开）。缺省值待真机 A/B（零基础课
// off/on 双臂逐字节回放 + 研究生课切口语法改善）达标才翻 on——翻缺省
// 只改这里，不在本票范围。

/// 基础语域开关（ac6-1，`NOMI_LEARNING_BASIS_REGISTER`）：课程行基础声明
/// 非空且本开关开时，**语域三处同开同关**——①教练 `COACH_SYSTEM` 的
/// 「日常经验切口」要求换成领域切口（purpose 从学习者已熟悉的本领域现象/
/// 公式/工程场景/实验事实引入，不要求课程外日常经验，找不到领域切口不视为
/// 不合格）；②课时 R11 受众语域换成基础语域（直接用领域语言，举例取该
/// 领域已熟悉的现象）；③基础声明进课时上下文一行。开关 off **或基础声明
/// 未声明**时三处逐字节回基线（零基础课不回归的机械保证）。
pub const BASIS_REGISTER_SWITCH_ENV: &str = "NOMI_LEARNING_BASIS_REGISTER";

/// 基础语域开关判定（**缺省关**——取值注入面，纯函数，测试不触进程 env）：
/// 未设 / off / 0 / false = 关；其它取值（on/1/true/…）= 开。
pub fn basis_register_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 基础语域开关的进程读数（[`basis_register_enabled_value`] 同款语义）。
pub fn basis_register_enabled() -> bool {
    basis_register_enabled_value(std::env::var(BASIS_REGISTER_SWITCH_ENV).ok().as_deref())
}

/// scope 自洽条款开关（ac6-1 Q31，`NOMI_LEARNING_SCOPE_SELF_CONSISTENT`）：
/// on 臂在教练提示词的 scope 规则处（声明面条款与道位配平条之间）织入一条
/// scope 自洽条款——排除项不得是本节点正面内容绕不开的近邻概念；绕不开的
/// 概念写进正向范围，排除只写真正不教的侧面。**与基础语域开关相互独立**：
/// 条款是 scope 卫生，不随基础声明在场与否分叉（有基础/无基础、语域开关
/// on/off 都照开关本臂生效）。off 臂提示词逐字节基线。
pub const SCOPE_SELF_CONSISTENT_SWITCH_ENV: &str = "NOMI_LEARNING_SCOPE_SELF_CONSISTENT";

/// scope 自洽条款开关判定（**缺省关**——取值注入面，纯函数，测试不触进程
/// env）：未设 / off / 0 / false = 关；其它取值（on/1/true/…）= 开。
pub fn scope_self_consistent_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// scope 自洽条款开关的进程读数（[`scope_self_consistent_enabled_value`]
/// 同款语义）。
pub fn scope_self_consistent_enabled() -> bool {
    scope_self_consistent_enabled_value(
        std::env::var(SCOPE_SELF_CONSISTENT_SWITCH_ENV).ok().as_deref(),
    )
}

/// goal-decomposition 地板相对措辞开关（ac5-2，`NOMI_LEARNING_STRUCTURE_FLOOR_WORDING`）：
/// **缺省 off**——这是措辞自洽修复（grill Q24：有基础声明时「basic 档从零
/// 基础起步」与门位口径的地板句相抵），不指望改变模型行为，A/B 的作用是
/// 证明无回归，故不缺省开（与 m9/u06 同款「缺省关、显式开」反向语义）：
/// - 未设 / off / 0 / false = 关（结构装配逐字节回基线资产——零基础行为
///   机械不变）；
/// - 其它取值（on/1/true/…）= 开：**且仅当**课程声明了基础声明（learner_basis
///   非空）时，结构装配改用 `goal-decomposition-floor` 地板相对措辞变体；
///   未声明基础的课程在任何开关状态下逐字节不变（双保险：选材缝在
///   `learning_graph::structure_gen::goal_decomposition_spec`）。
pub const STRUCTURE_FLOOR_WORDING_SWITCH_ENV: &str = "NOMI_LEARNING_STRUCTURE_FLOOR_WORDING";

/// 地板相对措辞开关判定（**缺省关**——取值语义与 [`verify_batch_enabled_value`]
/// 反向，见常量注记；取值注入面，纯函数——测试不触进程 env）：未设 = 关；
/// 显式非 off 取值 = 开。
pub fn structure_floor_wording_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 地板相对措辞开关的进程读数（[`structure_floor_wording_enabled_value`]
/// 同款语义）。
pub fn structure_floor_wording_enabled() -> bool {
    structure_floor_wording_enabled_value(
        std::env::var(STRUCTURE_FLOOR_WORDING_SWITCH_ENV).ok().as_deref(),
    )
}

/// verify_math 开写前核算自旋提示开关（ac12，`NOMI_LEARNING_VERIFY_SPIN_HINT`）：
/// **缺省 off**——「只调 verify_math 且零写入」的连打是 ~6% 罕见形态（ac9
/// Run 5《雷诺数》38 连击是档案 16 次里的唯一一次），按探针先行纪律缺省
/// 关、显式开：未设 / off / 0 / false = 关（工具结果逐字节基线——提示句
/// 零出现）；其它取值（on/1/true/…）= 开（verify-only 连击第 6、12、…
/// 轮的 verify_math 工具结果尾部追加一句机械批量提示）。缺省值待真机
/// A/B（自旋连击长度缩短 + 非数值课时轮数不变）达标才翻 on。
pub const VERIFY_SPIN_HINT_SWITCH_ENV: &str = "NOMI_LEARNING_VERIFY_SPIN_HINT";

/// 核算自旋提示开关判定（**缺省关**——取值注入面，纯函数，测试不触进程
/// env）：未设 / off / 0 / false = 关；其它取值 = 开。
pub fn verify_spin_hint_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 核算自旋提示开关的进程读数（[`verify_spin_hint_enabled_value`] 同款语义）。
pub fn verify_spin_hint_enabled() -> bool {
    verify_spin_hint_enabled_value(
        std::env::var(VERIFY_SPIN_HINT_SWITCH_ENV).ok().as_deref(),
    )
}

/// 提示词内部标记泄露门开关（ac14 item 1，`NOMI_LEARNING_INTERNAL_MARKER_
/// GATE`）：**缺省 off**——ac7 样本《读写反依赖》s1 实证系统提示词写作
/// 纪律编号「R16 分项落点」整句漏进学习者可见正文
///（`docs/tracker/learning-advanced-course-probe/assets/ac7-sample-set1-
/// mvcc-2026-12-04.md`），但本门是新内容闸（danger 挡发布面），按探针
/// 先行纪律缺省关、显式开：未设 / off / 0 / false = 关（审计 findings
/// 逐字节基线——零扫描零 finding）；其它取值（on/1/true/…）= 开（节正文、
/// 整课文档与题面/选项/解析命中内部标记签名即发 danger
/// `internal_marker_leak`）。缺省值待真机 A/B（泄露课时被拦下 + 正常课时
/// 零误报——签名表刻意保守，见 `lesson_draft::INTERNAL_MARKER_LITERALS`）
/// 达标才翻 on。**刻意不入生成环粘滞白名单**（ai-agent
/// `GENERATE_STICKY_FINDING_KINDS`）：该白名单坚持循证收口，本门尚无真机
/// 死磕实证——danger 挡 finish 闸已驱动修复环自修，待实测观察到「泄露在
/// 别的进展中持续 ≥5 份 patch 报告」再增补。
pub const INTERNAL_MARKER_GATE_SWITCH_ENV: &str = "NOMI_LEARNING_INTERNAL_MARKER_GATE";

/// 内部标记泄露门开关判定（**缺省关**——取值注入面，纯函数，测试不触
/// 进程 env）：未设 / off / 0 / false = 关；其它取值 = 开。
pub fn internal_marker_gate_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 内部标记泄露门开关的进程读数（[`internal_marker_gate_enabled_value`]
/// 同款语义）。
pub fn internal_marker_gate_enabled() -> bool {
    internal_marker_gate_enabled_value(
        std::env::var(INTERNAL_MARKER_GATE_SWITCH_ENV).ok().as_deref(),
    )
}

/// 适用域声明条款开关（ac7 Q34，`NOMI_LEARNING_APPLICABILITY_CLAUSE`）：
/// **缺省 off**——模型可见面（写作成色块追加一行），按探针先行纪律缺省
/// 关、显式开。取值语义（与 [`LESSON_HISTORY_COMPACT_SWITCH_ENV`] 同款
/// 缺省关）：未设 / off / 0 / false = 关（写作成色块逐字节基线——适用域
/// 条款零出现）；其它取值（on/1/true/…）= 开（且仅当节点行难度 ≥ 3 时，
/// 写作成色块末尾追加一行适用域声明条款——难度门槛见 ai-agent 面
/// `lesson_generate_system` 的取臂，读数单源为节点行难度列
/// `learning_lessons.difficulty`（输入字段
/// `GraphLessonContext::node_difficulty`））。真机 A/B 已跑（2026-12-04，
/// 两域配对）：MVCC 同五节前提省略 69% → 42%、边缘自洽 43% → 82%，编程
/// 语言课五节则 60% → 53%、97% → 79%，两联都新出「格式正确、内容错误的
/// 适用域声明」——读数相反、收益不稳定，**缺省保持 off**；后续候选（声明
/// 域抽查闸 / 声明须带例子背书）见
/// `docs/tracker/learning-advanced-course-probe/tickets/ac7-complex-content-accuracy-and-edge-cases.md`。
pub const APPLICABILITY_CLAUSE_SWITCH_ENV: &str = "NOMI_LEARNING_APPLICABILITY_CLAUSE";

/// 适用域声明条款开关判定（**缺省关**——取值注入面，纯函数，测试不触
/// 进程 env）：未设 / off / 0 / false = 关；其它取值（on/1/true/…）= 开。
pub fn applicability_clause_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 适用域声明条款开关的进程读数（[`applicability_clause_enabled_value`]
/// 同款语义）。
pub fn applicability_clause_enabled() -> bool {
    applicability_clause_enabled_value(
        std::env::var(APPLICABILITY_CLAUSE_SWITCH_ENV).ok().as_deref(),
    )
}

/// 别名措辞开关（ac14 item 2，`NOMI_LEARNING_ALIAS_WORDING`）：**缺省
/// off**——概念面「本课现用名」行是模型可见输入，真机 ac7 样本《读写反
/// 依赖》实证模型把「旧称：」标签格式照抄进正文（「旧称 write skew /
/// first-updater-wins」），改措辞后需配对探针验证才翻缺省。取值语义
/// （[`LESSON_HISTORY_COMPACT_SWITCH_ENV`] 同款缺省关）：未设 / off / 0 /
/// false = 关（别名行逐字节基线——「现用名 X（旧称：a/b）」+「必要时括注
/// 一次」指令）；其它取值（on/1/true/…）= 开（别名行改「现用名 X（别处
/// 也叫 a / b）」+ 指令改「正文只用现用名……不要把别名清单抄进正文」——
/// on 臂全段零「旧称」子串）。装配面见 `lesson_draft::GraphConceptFaces::
/// render_text`（进程读数）/ `render_text_with_alias_wording`（纯函数臂）。
pub const ALIAS_WORDING_SWITCH_ENV: &str = "NOMI_LEARNING_ALIAS_WORDING";

/// 别名措辞开关判定（**缺省关**——取值注入面，纯函数，测试不触进程 env）：
/// 未设 / off / 0 / false = 关；其它取值（on/1/true/…）= 开。
pub fn alias_wording_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 别名措辞开关的进程读数（[`alias_wording_enabled_value`] 同款语义）。
pub fn alias_wording_enabled() -> bool {
    alias_wording_enabled_value(std::env::var(ALIAS_WORDING_SWITCH_ENV).ok().as_deref())
}

/// 图课课时联网参考来源开关（ac16，ADR-0021，`NOMI_LEARNING_LESSON_WEB_
/// SOURCES`）：**缺省 off**——模型可见输入（课时上下文多一块参考来源），
/// 按探针先行纪律缺省关、显式开，off 臂与今天逐字节一致（builder 侧
/// Vec::new + 提示词零追加，回归钉见 tests）。取值语义（ac 系缺省关
/// 同款）：未设 / off / 0 / false = 关（图课课时零检索、零缓存、零留痕
/// ——生产缺省即今天的「学习图节点不读库」）；其它取值（on/1/true/…）
/// = 开（动笔前检索 DuckDuckGo + 维基百科 + 官方文档页，片段按
/// 「参考来源」注入）。缺省是否翻转只看 ac16 探针 Q56 达标结果，翻前
/// 报用户（只改本判定，不动装配）。
pub const LESSON_WEB_SOURCES_SWITCH_ENV: &str = "NOMI_LEARNING_LESSON_WEB_SOURCES";

/// 图课联网参考来源开关判定（**缺省关**——取值注入面，纯函数，测试不触
/// 进程 env）：未设 / off / 0 / false = 关；其它取值 = 开。
pub fn lesson_web_sources_enabled_value(value: Option<&str>) -> bool {
    value.map(|value| !is_off_switch_value(value)).unwrap_or(false)
}

/// 图课联网参考来源开关的进程读数（[`lesson_web_sources_enabled_value`]
/// 同款语义）。
pub fn lesson_web_sources_enabled() -> bool {
    lesson_web_sources_enabled_value(
        std::env::var(LESSON_WEB_SOURCES_SWITCH_ENV).ok().as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_switch_values_are_strict() {
        for value in ["off", "OFF", "Off", "0", "false", "False", " off "] {
            assert!(is_off_switch_value(value), "{value:?} 关闭");
        }
        for value in ["on", "1", "true", "yes", "", " disable"] {
            assert!(!is_off_switch_value(value), "{value:?} 不关闭");
        }
    }

    #[test]
    fn task_gate_switch_delegates_to_off_values() {
        for value in ["off", "0", "false", " OFF ", "False"] {
            assert!(
                is_task_gate_disabled_value(value),
                "{value:?} = 闸关（直跑）"
            );
        }
        for value in ["on", "1", "true", ""] {
            assert!(
                !is_task_gate_disabled_value(value),
                "{value:?} = 闸开（cap 5 + 排队）"
            );
        }
    }

    /// 碎片裁决阻断开关（m9 补接）：**缺省关**（未设 = report-only，不阻断
    /// ——缺省关是本开关与全仓约定的唯一反向点）；显式非 off 取值 = 阻断。
    /// 纯函数面测试（不触进程 env——env 窗口会泄漏进并行生长测试）。
    #[test]
    fn lexicon_enforce_switch_defaults_off_and_blocks_only_when_explicit() {
        // 未设 = 关（v1 report-only 缺省臂）。
        assert!(!lexicon_enforce_enabled_value(None), "未设 = 关（阻断门缺省不开）");
        // 显式 off 取值 = 关。
        for value in ["off", "OFF", "0", "false", " False "] {
            assert!(!lexicon_enforce_enabled_value(Some(value)), "{value:?} = 关");
        }
        // 显式非 off 取值 = 开（L1 阻断臂）。
        for value in ["on", "1", "true", "yes"] {
            assert!(lexicon_enforce_enabled_value(Some(value)), "{value:?} = 开（L1 阻断）");
        }
    }

    /// m10 自动补批环境闸：off 系 = 关（verdict 恒 Disabled）；on 系/未设
    /// 面的宽容值 = 开。
    #[test]
    fn auto_refill_switch_delegates_to_off_values() {
        for value in ["off", "0", "false", " OFF ", "False"] {
            assert!(
                is_auto_refill_disabled_value(value),
                "{value:?} = 自动补批关"
            );
        }
        for value in ["on", "1", "true", ""] {
            assert!(
                !is_auto_refill_disabled_value(value),
                "{value:?} = 自动补批开"
            );
        }
    }

    /// 开放题评审执行器开关（n5）：未设 = 开（新评审链缺省在位）；off 系 =
    /// 关（旧单次裸调对照臂）。
    #[test]
    fn open_judge_switch_defaults_on_and_off_arm_is_explicit() {
        assert!(open_judge_enabled_value(None), "未设 = 新评审链");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!open_judge_enabled_value(Some(value)), "{value:?} = 旧路径对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(open_judge_enabled_value(Some(value)), "{value:?} = 新评审链");
        }
    }

    /// verify_math 批量核验开关（u05）：未设 = 开（**缺省 on（2026-11-07
    /// 真机 A/B 达标）**）；显式 on = 批量面在位；off 系 = 关（工具面/R14
    /// 条款逐字节回退基线的对照臂）。纯函数面测试（不触进程 env）。
    #[test]
    fn verify_batch_switch_defaults_on_and_off_disables() {
        assert!(verify_batch_enabled_value(None), "未设 = 批量面——缺省 on（2026-11-07 真机 A/B 达标）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!verify_batch_enabled_value(Some(value)), "{value:?} = 基线对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(verify_batch_enabled_value(Some(value)), "{value:?} = 批量面");
        }
    }

    /// 调用留痕挂载开关（o2）：**缺省 off**（生产缺省——正式包挂载面零
    /// 改动）；显式非 off 取值 = 开。纯函数面测试（不触进程 env）。
    #[test]
    fn call_archive_switch_defaults_off_and_requires_explicit_on() {
        assert!(!call_archive_enabled_value(None), "未设 = 关（生产缺省——挂载面零改动）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!call_archive_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(call_archive_enabled_value(Some(value)), "{value:?} = 开（挂 ArchivingCompleter）");
        }
    }

    /// live 调用档案开关（rs1）：显式 off 系 = 关（任何渠道缺省之上都是
    /// 隐私总闸——行内含 prompt/回包全文，off 时必须零写入）；显式其它
    /// 取值 = 开；未设 = 调用方注入的渠道缺省（stable 缺省关，dev 渠道
    /// 缺省 on——渠道判定缝在 app 层，本文件只单源管取值语义）。
    /// 纯函数面测试（不触进程 env）。
    #[test]
    fn live_archive_switch_explicit_off_wins_and_unset_takes_injected_default() {
        // 未设臂：渠道缺省注入面（两臂都钉——stable=off / dev=on）。
        assert!(!live_archive_enabled_value(None, false), "未设 + stable 缺省 = 关");
        assert!(live_archive_enabled_value(None, true), "未设 + dev 渠道缺省 = on");
        // 显式 off 取值 = 关（dev 缺省 on 也压不住显式 off——隐私总闸）。
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(
                !live_archive_enabled_value(Some(value), true),
                "{value:?} = 关（显式 off 压过渠道缺省）"
            );
        }
        // 显式非 off 取值 = 开（stable 缺省 off 也压不住显式 on——取证总闸）。
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                live_archive_enabled_value(Some(value), false),
                "{value:?} = 开（显式 on 压过 stable 缺省）"
            );
        }
    }

    /// 课时历史压缩开关（u06）：**缺省 off**（高风险项——压缩伤跨节一致性
    /// 的风险未证伪前不缺省开）；显式非 off 取值 = 开。与 u05 同为纯函数面
    /// 测试（不触进程 env）。
    #[test]
    fn lesson_history_compact_switch_defaults_off_and_requires_explicit_on() {
        assert!(!lesson_history_compact_enabled_value(None), "未设 = 关（缺省 off）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!lesson_history_compact_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes"] {
            assert!(lesson_history_compact_enabled_value(Some(value)), "{value:?} = 开");
        }
    }

    /// 概念缺口回灌开关（m3）：**缺省 on**（真机 A/B 通过后才翻——缺口概念
    /// 覆盖率 4/6 轮对 0/6，打回率不升）；显式 off 取值 = 关。与 u06 同为
    /// 纯函数面测试（不触进程 env）。
    #[test]
    fn coach_findings_input_switch_defaults_on_and_can_be_turned_off() {
        assert!(
            coach_findings_input_enabled_value(None),
            "未设 = 开（缺省 on，A/B 通过）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(
                !coach_findings_input_enabled_value(Some(value)),
                "{value:?} = 关（显式关闭，回到改动前行为）"
            );
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                coach_findings_input_enabled_value(Some(value)),
                "{value:?} = 开（设了但非 off 取值即算显式开——与 o2 同款语义）"
            );
        }
    }

    /// 循环自证行作废开关（sf13）：**缺省 on（机械必然项）**；显式 off 取值
    /// = 关（基线逐字节回退臂）。纯函数面测试（不触进程 env）。
    #[test]
    fn provenance_void_circular_switch_defaults_on_and_off_restores_baseline() {
        assert!(
            provenance_void_circular_enabled_value(None),
            "未设 = 作废出口（缺省 on，机械必然项）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(
                !provenance_void_circular_enabled_value(Some(value)),
                "{value:?} = 关（显式 off 永远生效——基线逐字节回退臂）"
            );
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                provenance_void_circular_enabled_value(Some(value)),
                "{value:?} = 开（显式 on 永远生效）"
            );
        }
    }

    /// 禁换指开关（sf14）：**缺省 on（正式 A/B 达标——收尾提交翻 on）**；
    /// 显式 on/off 永远生效（三态判定）。纯函数面测试（不触进程 env）。
    #[test]
    fn no_reference_swap_switch_defaults_on_and_explicit_values_always_win() {
        assert!(
            no_reference_swap_enabled_value(None),
            "未设 = 缺省 on（sf14 正式 A/B 达标——收尾提交翻 on）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(
                !no_reference_swap_enabled_value(Some(value)),
                "{value:?} = 关（显式 off 永远生效——基线逐字节回退臂）"
            );
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                no_reference_swap_enabled_value(Some(value)),
                "{value:?} = 开（显式 on 永远生效）"
            );
        }
    }

    /// 地板相对措辞开关（ac5-2，grill Q24）：**缺省 off**（措辞自洽修复不
    /// 指望改变模型行为——A/B 只为证明无回归，有数据前不缺省开）；显式非
    /// off 取值 = 开。纯函数面测试（不触进程 env）。
    #[test]
    fn structure_floor_wording_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !structure_floor_wording_enabled_value(None),
            "未设 = 关（缺省 off——基线逐字节对照臂）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!structure_floor_wording_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(structure_floor_wording_enabled_value(Some(value)), "{value:?} = 开");
        }
    }

    /// 地板相对措辞开关的进程读数（env 是进程全局态：`#[serial]` + Drop 恢复
    /// 守卫——仓库铁律）。
    #[test]
    #[serial_test::serial]
    fn structure_floor_wording_env_reader_follows_switch() {
        let _on = switch_env_guard(STRUCTURE_FLOOR_WORDING_SWITCH_ENV, Some("on"));
        assert!(structure_floor_wording_enabled(), "on = 开");
        drop(_on);
        let _unset = switch_env_guard(STRUCTURE_FLOOR_WORDING_SWITCH_ENV, None);
        assert!(!structure_floor_wording_enabled(), "未设 = 关（缺省 off）");
    }

    // ── 收拢面（u 系五开关 + EST_BUDGET）：三件套的纯函数取值判定统一住
    // 本文件；缺省臂断言与收尾口径一致（收尾提交已统一翻 on——缺省
    // on（2026-11-07 真机 A/B 达标））。
    // 纯函数面（不触进程 env）。

    /// 点修回填开关（u01）：未设 = 开（缺省 on（2026-11-07 真机 A/B 达
    /// 标））；显式 on = 开；off 系 = 关。
    #[test]
    fn redraft_splice_switch_defaults_on_and_off_disables() {
        assert!(redraft_splice_enabled_value(None), "未设 = 回填臂——缺省 on（2026-11-07 真机 A/B 达标）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!redraft_splice_enabled_value(Some(value)), "{value:?} = 基线对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(redraft_splice_enabled_value(Some(value)), "{value:?} = 回填臂");
        }
    }

    /// 评审输入补全开关（u03）：未设 = 开（缺省 on（2026-11-07 真机 A/B
    /// 达标））；显式 on = 开；off 系 = 关。
    #[test]
    fn review_context_v2_switch_defaults_on_and_off_disables() {
        assert!(review_context_v2_enabled_value(None), "未设 = 补全臂——缺省 on（2026-11-07 真机 A/B 达标）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!review_context_v2_enabled_value(Some(value)), "{value:?} = 基线对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(review_context_v2_enabled_value(Some(value)), "{value:?} = 补全臂");
        }
    }

    /// 反循环臂开关（u04）：未设 = 开（缺省 on（2026-11-07 真机 A/B 达
    /// 标））；显式 on = 开；off 系 = 关。
    #[test]
    fn anti_loop_switch_defaults_on_and_off_disables() {
        assert!(anti_loop_enabled_value(None), "未设 = 反循环臂——缺省 on（2026-11-07 真机 A/B 达标）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!anti_loop_enabled_value(Some(value)), "{value:?} = 基线对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(anti_loop_enabled_value(Some(value)), "{value:?} = 反循环臂");
        }
    }

    /// 时长预算开关（k03）：未设 = 开（默认开）；off 系 = 关。
    #[test]
    fn est_budget_switch_defaults_on_and_off_values_disable() {
        assert!(est_budget_enabled_value(None), "未设 = 预算行在位（默认开）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!est_budget_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(est_budget_enabled_value(Some(value)), "{value:?} = 开");
        }
    }

    /// 档位优先序开关（u07）：未设 = 开（缺省 on（2026-11-07 真机 A/B 达
    /// 标））；显式 on = 开；off 系 = 关。
    #[test]
    fn tier_priority_switch_defaults_on_and_off_disables() {
        assert!(tier_priority_enabled_value(None), "未设 = 条款在位——缺省 on（2026-11-07 真机 A/B 达标）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!tier_priority_enabled_value(Some(value)), "{value:?} = 基线对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(tier_priority_enabled_value(Some(value)), "{value:?} = 条款在位");
        }
    }

    /// 变式链 V2 开关（u10）：未设 = 开（缺省 on（2026-11-07 真机 A/B 达
    /// 标））；显式 on = 开；off 系 = 关。
    #[test]
    fn variant_v2_switch_defaults_on_and_off_disables() {
        assert!(variant_v2_enabled_value(None), "未设 = 变式 V2——缺省 on（2026-11-07 真机 A/B 达标）");
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!variant_v2_enabled_value(Some(value)), "{value:?} = 基线对照臂");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(variant_v2_enabled_value(Some(value)), "{value:?} = 变式 V2");
        }
    }

    /// rs7 就绪目标开关（纯函数面——不触进程 env）：未设 = 缺省 5；合法域
    /// 2-5 照设（首尾空白宽容）；越界（0/1/6/7/大数）与非法（"abc"/空串/
    /// 负数）一律回退缺省 5 并 warn 一次留痕。
    #[test]
    fn ready_target_switch_value_domain_and_fallback() {
        // 未设 = 缺省 5（零变化臂）。
        assert_eq!(ready_target_value(None), 5, "未设 = 缺省 5/3 现行为");
        // 合法域 2-5 照设。
        for (raw, want) in [("2", 2), ("3", 3), ("4", 4), ("5", 5), (" 3 ", 3)] {
            assert_eq!(ready_target_value(Some(raw)), want, "{raw:?} = 合法域照设");
        }
        // 越界/非法 → 回退缺省 5。
        for raw in ["0", "1", "6", "7", "-1", "abc", "", "  ", "5.5", "٣"] {
            assert_eq!(
                ready_target_value(Some(raw)),
                5,
                "{raw:?} = 越界/非法回退缺省"
            );
        }
    }

    /// rs7 水位联动规则单源：trigger = max(target − 2, 1)——5 → 3（历史
    /// 常数逐字节）、4 → 2、3 → 1、2 → 1（下限兜底：0 水位 = 永不自动补批，
    /// 禁之）；缺省目标铸出的水位必须等于历史常数 3。
    #[test]
    fn ready_trigger_linkage_is_target_minus_two_floored_at_one() {
        for (target, want) in [(2, 1), (3, 1), (4, 2), (5, 3)] {
            assert_eq!(
                ready_trigger_for_target(target),
                want,
                "target={target} → trigger=max(target−2, 1)"
            );
        }
        assert_eq!(
            ready_trigger_for_target(DEFAULT_READY_TARGET),
            3,
            "缺省目标 5 → 历史水位常数 3（未设开关 = 零变化）"
        );
    }

    /// rs7 进程读数三件套（env 是进程全局态：`#[serial]` + Drop 恢复守卫
    /// ——写 env 的测试必须串行，仓库铁律）：未设 = 5/3；设 3 → 3/1；设
    /// 2 → 2/1；设 4 → 4/2；越界 7 / 非法 "abc" → 回退 5/3。
    #[test]
    #[serial_test::serial]
    fn ready_target_env_reader_follows_switch_with_fallback() {
        let cases: &[(&str, usize, usize)] = &[
            ("3", 3, 1),
            ("2", 2, 1),
            ("4", 4, 2),
            ("5", 5, 3),
            ("7", 5, 3),
            ("abc", 5, 3),
        ];
        for (raw, want_target, want_trigger) in cases {
            let _guard = switch_env_guard(READY_TARGET_SWITCH_ENV, Some(raw));
            assert_eq!(ready_target(), *want_target, "{raw:?} → target");
            assert_eq!(ready_trigger(), *want_trigger, "{raw:?} → trigger 联动");
        }
        // 未设臂：5/3 历史常数（零变化）。
        let _guard = switch_env_guard(READY_TARGET_SWITCH_ENV, None);
        assert_eq!(ready_target(), 5, "未设 → 缺省 target 5");
        assert_eq!(ready_trigger(), 3, "未设 → 缺省 trigger 3");
    }

    /// 自动补批墙钟预算秒数（rs8）：未设 = **关**（None——2026-11-24 真机
    /// A/B 后缺省改关，依据见环境变量常量文档）；`0` = 关；非法值回退关；
    /// 设正整数秒 = 直通。纯函数面测试（不触进程 env——env 窗口会泄漏进
    /// 并行生长测试）。
    #[test]
    fn auto_refill_budget_secs_defaults_to_off_and_positive_values_pass_through() {
        assert_eq!(
            auto_refill_budget_secs_value(None),
            None,
            "未设 = 关（预算不注入）——600 缺省曾把慢而能成的自动补批截成失败"
        );
        assert_eq!(auto_refill_budget_secs_value(Some("0")), None, "0 = 关");
        assert_eq!(auto_refill_budget_secs_value(Some(" 0 ")), None, "空白宽容的 0 同样 = 关");
        for bad in ["abc", "-1", "1.5", "600s", ""] {
            assert_eq!(
                auto_refill_budget_secs_value(Some(bad)),
                None,
                "{bad:?} 非法 = 回退关（与未设同窗）"
            );
        }
        for good in ["1", "600", "1200", " 1800 "] {
            assert_eq!(
                auto_refill_budget_secs_value(Some(good)),
                Some(good.trim().parse::<u64>().unwrap()),
                "{good:?} 合法 = 直通"
            );
        }
    }

    /// ac6-2 评审碎片切词压缩开关：**缺省 off**（模型可见输入，真机 A/B 验收前
    /// 保持默认关闭）；显式非 off 取值 = 开。纯函数面测试（不触进程 env）。
    #[test]
    fn review_fragment_compact_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !review_fragment_compact_enabled_value(None),
            "未设 = 关（缺省 off，基线逐字节）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!review_fragment_compact_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(review_fragment_compact_enabled_value(Some(value)), "{value:?} = 开");
        }
    }

    /// ac6-2 挂号表候选名词抽取开关：**缺省 off**（模型可见输入，真机 A/B 验收前
    /// 保持默认关闭）；显式非 off 取值 = 开。纯函数面测试（不触进程 env）。
    #[test]
    fn review_candidate_nouns_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !review_candidate_nouns_enabled_value(None),
            "未设 = 关（缺省 off，基线逐字节）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!review_candidate_nouns_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(review_candidate_nouns_enabled_value(Some(value)), "{value:?} = 开");
        }
    }

    /// 基础语域开关（ac6-1）：**缺省 off**（零基础课不回归是机械保证——
    /// 未设时语域三处必须逐字节基线）；显式非 off 取值 = 开（语域三处
    /// 同开同关共用本开关）。纯函数面测试（不触进程 env）。
    #[test]
    fn basis_register_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !basis_register_enabled_value(None),
            "未设 = 关（缺省 off——零基础课不回归）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!basis_register_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(basis_register_enabled_value(Some(value)), "{value:?} = 开（语域三处同开）");
        }
    }

    /// scope 自洽条款开关（ac6-1 Q31）：**缺省 off**；显式非 off 取值 = 开。
    /// 纯函数面测试（不触进程 env）。
    #[test]
    fn scope_self_consistent_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !scope_self_consistent_enabled_value(None),
            "未设 = 关（缺省 off——提示词逐字节基线）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!scope_self_consistent_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(scope_self_consistent_enabled_value(Some(value)), "{value:?} = 开（scope 自洽条款在位）");
        }
    }

    /// verify_math 开写前核算自旋提示开关（ac12）：**缺省 off**（38 连击是
    /// ~6% 罕见形态——探针先行，缺省关、显式开）；显式非 off 取值 = 开。
    /// 纯函数面测试（不触进程 env）。
    #[test]
    fn verify_spin_hint_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !verify_spin_hint_enabled_value(None),
            "未设 = 关（缺省 off——工具结果逐字节基线）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!verify_spin_hint_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(verify_spin_hint_enabled_value(Some(value)), "{value:?} = 开（自旋提示在位）");
        }
    }

    /// 提示词内部标记泄露门开关（ac14 item 1）：**缺省 off**（发布面新内容
    /// 闸——探针先行，缺省关、显式开）；显式非 off 取值 = 开。纯函数面测试
    /// （不触进程 env）。
    #[test]
    fn internal_marker_gate_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !internal_marker_gate_enabled_value(None),
            "未设 = 关（缺省 off——findings 逐字节基线）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!internal_marker_gate_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(internal_marker_gate_enabled_value(Some(value)), "{value:?} = 开（泄露门在位）");
        }
    }

    /// 适用域声明条款开关（ac7 Q34）：**缺省 off**（模型可见面——探针先行，
    /// 缺省关、显式开）；显式非 off 取值 = 开（装配另受节点难度 ≥ 3 门槛
    /// 约束——门槛在 ai-agent 取臂面，不在本判定）。纯函数面测试（不触
    /// 进程 env）。
    #[test]
    fn applicability_clause_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !applicability_clause_enabled_value(None),
            "未设 = 关（缺省 off——写作成色块逐字节基线）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!applicability_clause_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                applicability_clause_enabled_value(Some(value)),
                "{value:?} = 开（条款在位——难度门槛另判）"
            );
        }
    }

    /// 适用域声明条款开关的进程读数（env 是进程全局态：`#[serial]` + Drop
    /// 恢复守卫——仓库铁律）。
    #[test]
    #[serial_test::serial]
    fn applicability_clause_env_reader_follows_switch() {
        let _on = switch_env_guard(APPLICABILITY_CLAUSE_SWITCH_ENV, Some("on"));
        assert!(applicability_clause_enabled(), "on = 开");
        drop(_on);
        let _off = switch_env_guard(APPLICABILITY_CLAUSE_SWITCH_ENV, Some("off"));
        assert!(!applicability_clause_enabled(), "显式 off = 关");
        drop(_off);
        let _unset = switch_env_guard(APPLICABILITY_CLAUSE_SWITCH_ENV, None);
        assert!(!applicability_clause_enabled(), "未设 = 关（缺省 off）");
    }

    /// 别名措辞开关（ac14 item 2）：**缺省 off**（模型可见输入——真机
    /// ac7 样本「旧称」标签照抄病灶，改措辞配对探针验收前不缺省开）；
    /// 显式非 off 取值 = 开。纯函数面测试（不触进程 env）。
    #[test]
    fn alias_wording_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !alias_wording_enabled_value(None),
            "未设 = 关（缺省 off——别名行逐字节基线）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!alias_wording_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                alias_wording_enabled_value(Some(value)),
                "{value:?} = 开（别名行改「别处也叫」措辞）"
            );
        }
    }

    /// 别名措辞开关的进程读数（env 是进程全局态：`#[serial]` + Drop 恢复
    /// 守卫——仓库铁律）。
    #[test]
    #[serial_test::serial]
    fn alias_wording_env_reader_follows_switch() {
        let _on = switch_env_guard(ALIAS_WORDING_SWITCH_ENV, Some("on"));
        assert!(alias_wording_enabled(), "on = 开");
        drop(_on);
        let _off = switch_env_guard(ALIAS_WORDING_SWITCH_ENV, Some("off"));
        assert!(!alias_wording_enabled(), "显式 off = 关");
        drop(_off);
        let _unset = switch_env_guard(ALIAS_WORDING_SWITCH_ENV, None);
        assert!(!alias_wording_enabled(), "未设 = 关（缺省 off）");
    }

    /// 图课联网参考来源开关（ac16）：**缺省 off**（off 臂与今天逐字节
    /// 一致——零检索零缓存零留痕是机械保证）；显式非 off 取值 = 开。
    /// 纯函数面测试（不触进程 env）。
    #[test]
    fn lesson_web_sources_switch_defaults_off_and_requires_explicit_on() {
        assert!(
            !lesson_web_sources_enabled_value(None),
            "未设 = 关（缺省 off——学习图节点不读库基线）"
        );
        for value in ["off", "OFF", "0", "false", " False ", " off "] {
            assert!(!lesson_web_sources_enabled_value(Some(value)), "{value:?} = 关");
        }
        for value in ["on", "1", "true", "yes", ""] {
            assert!(
                lesson_web_sources_enabled_value(Some(value)),
                "{value:?} = 开（动笔前联网检索）"
            );
        }
    }

    /// 图课联网参考来源开关的进程读数（env 是进程全局态：`#[serial]` +
    /// Drop 恢复守卫——仓库铁律）。
    #[test]
    #[serial_test::serial]
    fn lesson_web_sources_env_reader_follows_switch() {
        let _on = switch_env_guard(LESSON_WEB_SOURCES_SWITCH_ENV, Some("on"));
        assert!(lesson_web_sources_enabled(), "on = 开");
        drop(_on);
        let _off = switch_env_guard(LESSON_WEB_SOURCES_SWITCH_ENV, Some("off"));
        assert!(!lesson_web_sources_enabled(), "显式 off = 关");
        drop(_off);
        let _unset = switch_env_guard(LESSON_WEB_SOURCES_SWITCH_ENV, None);
        assert!(!lesson_web_sources_enabled(), "未设 = 关（缺省 off）");
    }
}
