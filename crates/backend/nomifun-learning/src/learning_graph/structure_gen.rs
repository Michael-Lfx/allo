//! 知识结构生成门面（wayfinder 票 g2/g4）：① 前置地形 ② structure 串行双
//! 调用（json 接缝、thinking ON；e2 判定输入通道：地形先产出，门口清单注入
//! 结构装配——door_refs 门位标签的判定源），任一产物违反契约或门口对账失
//! 败，两份**一起**重新生成并把逐条款违规报告注入重试装配，≤3 轮，全成才返
//! 回快照信封（service 层单 UPDATE 原子落列）。provider 不支持 json_object
//! 即整轮失败并明示原因（fail loud，不降级）——重试不耗时：provider 在流入
//! 口即拒。

use serde_json::Value;

use nomifun_common::AppError;

use super::name_adjudication::{Adjudication, NameAdjudicator};
use super::{structure_contract, structure_prompts};
use crate::completer::LearningCompleter;
use crate::generation::AttemptFailure;

/// 整批重试预算（g2 裁决：learnhub MAX_ATTEMPTS 同款）。
pub(crate) const MAX_ATTEMPTS: usize = 3;

/// 会话级系统行（任务与纪律全部住提示词资产；这里只固定输出通道的基调）。
const STRUCTURE_SYSTEM: &str =
    "你是学习课程的知识结构生成引擎：严格按任务说明输出一个 JSON 对象，不输出任何其他字符。";

/// 建课三项输入（目标必填；程度/基础可选——缺省值在装配时映射成扩写/纯零
/// 基础指令，g2 输入最小化）。
#[derive(Debug, Clone)]
pub struct StructureInput {
    pub goal: String,
    pub proficiency_statement: Option<String>,
    pub learner_basis: Option<String>,
}

impl StructureInput {
    /// 归一构造：trim 后空串视为未提供。
    pub fn new(
        goal: &str,
        proficiency_statement: Option<&str>,
        learner_basis: Option<&str>,
    ) -> Self {
        let trim = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        Self {
            goal: goal.trim().to_owned(),
            proficiency_statement: trim(proficiency_statement),
            learner_basis: trim(learner_basis),
        }
    }
}

/// 一轮成功的双产物（未落盘的中间值；落盘 = service 层快照原子更新）。
#[derive(Debug, Clone)]
pub(crate) struct StructureArtifacts {
    pub structure: Value,
    pub terrain: Value,
}

/// 运行结构生成：双调用 + 契约门 + 门口对账 + 整批重试带反馈。
/// 返回 Err = 预算耗尽（消息携带最后一轮的逐条款报告或 LLM 错误）。
/// 重试机制（二轮 t1）：同指纹早停——连败两次的逐条款报告相同即判「反馈
/// 回灌已无法改变结果」，立即耗尽（LLM 调用数 2 非 3）。真取消（三轮 t2）：
/// `cancel` 令牌在循环头检查、并与两次 LLM 调用 `select!` 竞速（中断 =
/// 断 HTTP）；快照落列前的取消检查在 service 层（写前取消 = 零快照）。
/// attempt 回调（v1 机器面）：每轮开始时以轮次（1 起，含首轮）调用——
/// 调用侧经它把轮次回写注册表（`task.set_attempt`），UI 快照面据此读数。
/// `Send + Sync` 约束非装饰：本函数是 async fn，future 持有该引用跨
/// `.await`，调用面经 `tokio::spawn` 派生——无界 `&dyn Fn` 会让 future
/// 变 `!Send`，spawn 点全数炸开。
pub(crate) async fn generate_structure_artifacts(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    input: &StructureInput,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    on_attempt: &(dyn Fn(u32) + Send + Sync),
) -> Result<StructureArtifacts, AppError> {
    let cancellation = cancel
        .map(|token| crate::service::CancellationCompleter::new(completer, token.clone()));
    let completer: &dyn LearningCompleter = match &cancellation {
        Some(wrapper) => wrapper,
        None => completer,
    };
    let mut feedback = "(无:首次)".to_owned();
    let mut last = String::from("(未执行)");
    let mut prev_fingerprint: Option<String> = None;
    // L2 批量裁决器（y01）：跨 attempt 复用——同名同标在 memo 内，重试环不
    // 重复付费（成本杠杆的另一半是「红条为空且 L1 非空才调用」）。
    let mut adjudicator = NameAdjudicator::new(completer, model_override);
    // 提前停战轮次（e1 D2）：消息面如实区分「预算耗尽」与「同指纹早停」——
    // 早停后仍报满预算轮数是撒谎，读数与排障都依赖真实轮数。
    let mut early_stop: Option<usize> = None;
    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return Err(crate::conflict::cancelled());
        }
        // 轮次回写（v1 机器面）：每轮（含首轮 1）开始即上报——取消检查之后，
        // 被取消的轮次不上报（任务随即终态，读数冻结在最后完整轮）。
        on_attempt(attempt as u32);
        match attempt_once(
            completer,
            model_override,
            input,
            &feedback,
            attempt,
            &mut adjudicator,
        )
        .await
        {
            Ok(artifacts) => return Ok(artifacts),
            // 传输失败（模型没收到）与取消：立即上抛原错误——不写反馈、
            // 不占契约轮次、不进同指纹早停（y02 分流不变量）。调用点已按
            // terrain/structure 精确 stage 记失败日志，此处不再重复。
            Err(AttemptFailure::Transport(error)) => {
                return Err(error);
            }
            Err(AttemptFailure::Rejected(report)) => {
                tracing::warn!(
                    failure_kind = "parse",
                    attempt,
                    stage = "structure",
                    report_head = %report.chars().take(400).collect::<String>(),
                    "structure generation rejected — regenerating both artifacts with clause feedback"
                );
                // 同指纹早停（e1 D2 通用化：判据走 growth_retry::
                // should_stop_early 单源——「两个循环共用指纹与判别口径」从
                // 注释约定升为代码事实）。上一轮也是这份逐条款报告 → 反馈回
                // 灌已无法改变结果（同装配同输出），立即耗尽不烧剩余轮次——
                // 省掉 E2E 实录的 4 分钟白跑。守卫豁免随共享判据自带；结构
                // 侧当前没有机械守卫失败面（attempt_once 的失败全是生成面：
                // 解析/契约/LLM 错误），guard 恒 false——判据先行统一，将来
                // 加守卫面时早停语义零改动。
                let fingerprint = super::growth_retry::normalize_report(&report);
                if super::growth_retry::should_stop_early(
                    attempt,
                    &fingerprint,
                    prev_fingerprint.as_deref(),
                    false,
                ) {
                    tracing::warn!(
                        attempt,
                        "structure generation produced the same violations twice — stopping early"
                    );
                    last = report;
                    early_stop = Some(attempt);
                    break;
                }
                prev_fingerprint = Some(fingerprint);
                last = report;
                // 重试反馈（契约 v2.1 §0 同款）：违规报告注入重试装配——无
                // 反馈的盲目重试零收敛。两产物共用同一份报告，各自认领本产
                // 的条款行。
                feedback = format!("上一轮产物违反契约,逐条修正后重新生成:\n{last}");
            }
        }
    }
    let message = match early_stop {
        Some(attempt) => format!(
            "知识结构生成连续两轮产出相同违约报告（重试反馈已无法收敛），\
             在第 {attempt}/{MAX_ATTEMPTS} 轮提前停止；课程已保留，可重试生成：\n{last}"
        ),
        None => format!(
            "知识结构生成 {MAX_ATTEMPTS} 轮均未通过（最后一轮原因见下）；课程已保留，可重试生成：\n{last}"
        ),
    };
    Err(AppError::UnprocessableEntity(message))
}

/// 门口清单装配（纯函数，learnhub `door_list_markdown` 域中立移植）：每门一行
/// `- [编号]（hard=硬前置/self_check=可自检）判据`，编号与判据逐字取自前置地形
/// 产物——结构侧课程门「逐字全收」与 door_refs 门位标签覆盖判定的判定源。
/// 行措辞与已会声明的 terrain_reference 同族（[编号]（语义）判据）。
pub(crate) fn door_list_markdown(terrain: &Value) -> String {
    let doors = terrain
        .get("doors")
        .and_then(Value::as_array)
        .map(|doors| doors.as_slice())
        .unwrap_or_default();
    if doors.is_empty() {
        return "（无：前置地形未产出门口清单）".to_owned();
    }
    doors
        .iter()
        .filter_map(|door| {
            let id = door.get("id").and_then(Value::as_str)?.trim();
            let criterion = door.get("criterion").and_then(Value::as_str)?.trim();
            let kind = match door.get("kind").and_then(Value::as_str).unwrap_or_default() {
                "hard" => "硬前置",
                "self_check" => "可自检",
                _ => "门口",
            };
            Some(format!("- [{id}]（{kind}）{criterion}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 门位标签读数（e2 单源）：带**非空** `door_refs` 的块数——生成门面落库后
/// 的零标注 warn/info 读数与 smoke structure 档 OK 行共用本函数（读数数字
/// 逐字一致，零第二真相）；改口径只动这里。
pub fn count_door_labeled_blocks(structure: &Value) -> usize {
    structure
        .get("blocks")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| {
                    block
                        .get("door_refs")
                        .and_then(Value::as_array)
                        .is_some_and(|refs| !refs.is_empty())
                })
                .count()
        })
        .unwrap_or(0)
}

/// 结构 prompt 选材缝（ac5-2，grill Q24 措辞条件化）：地板相对变体仅在
/// 措辞开关 on **且**课程声明了基础声明（learner_basis 非空）时装配；开关
/// off 或未声明 → 基线资产（未声明面逐字节，零基础行为机械不变）。
/// `floor_wording_enabled` = 措辞开关进程读数注入面（纯函数——测试不触进程
/// env；读数与 off 系取值语义单源在 `crate::switches`）。
pub(crate) fn goal_decomposition_spec(
    floor_wording_enabled: bool,
    learner_basis: Option<&str>,
) -> &'static structure_prompts::PromptSpec {
    let basis_declared = learner_basis
        .map(str::trim)
        .is_some_and(|basis| !basis.is_empty());
    if basis_declared && floor_wording_enabled {
        &structure_prompts::GOAL_DECOMPOSITION_FLOOR
    } else {
        &structure_prompts::GOAL_DECOMPOSITION
    }
}

/// 单次尝试：地形 → 结构 串行（e2 判定输入通道：结构生成必须看见门口清单
/// ——编号+判据是 door_refs 门位标签与课程门逐字全收的判定源，learnhub #161
/// 同构），双契约门 + 门口对账，全成才算过。失败分桶（y02）：LLM 调用/
/// 超时/网关 = [`AttemptFailure::Transport`]，解析/形状/契约 =
/// [`AttemptFailure::Rejected`]。
async fn attempt_once(
    completer: &dyn LearningCompleter,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    input: &StructureInput,
    feedback: &str,
    attempt: usize,
    adjudicator: &mut NameAdjudicator<'_>,
) -> Result<StructureArtifacts, AttemptFailure> {
    let basis = match input.learner_basis.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => "（未提供——按纯零基础处理）".to_owned(),
    };
    let terrain_prompt = structure_prompts::assemble(
        &structure_prompts::PREREQUISITE_TERRAIN,
        &[
            ("goal", input.goal.as_str()),
            ("learner_basis", basis.as_str()),
            ("retry_feedback", feedback),
        ],
    )
    .map_err(|error| AttemptFailure::Rejected(error.to_string()))?;
    let terrain_raw = match crate::generation::complete_json_coach(
        completer,
        model_override,
        "structure_terrain",
        STRUCTURE_SYSTEM,
        &terrain_prompt.text,
        crate::generation::STRUCTURE_MAX_TOKENS,
        Some(structure_prompts::PREREQUISITE_TERRAIN.temperature),
    )
    .await
    {
        Ok(raw) => raw,
        Err(error) => {
            let failure = AttemptFailure::from_app_error(error);
            failure.log(attempt, "terrain");
            return Err(failure);
        }
    };
    let terrain = parse_artifact(&terrain_raw, "前置地形")?;

    let proficiency = match input.proficiency_statement.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => "（未提供——请依据目标扩写一句可检验的程度声明，写进 proficiency_statement）".to_owned(),
    };
    let door_list = door_list_markdown(&terrain);
    let structure_prompt = structure_prompts::assemble(
        goal_decomposition_spec(
            crate::switches::structure_floor_wording_enabled(),
            input.learner_basis.as_deref(),
        ),
        &[
            ("goal", input.goal.as_str()),
            ("proficiency_statement", proficiency.as_str()),
            ("door_list", door_list.as_str()),
            ("retry_feedback", feedback),
        ],
    )
    .map_err(|error| AttemptFailure::Rejected(error.to_string()))?;
    let structure_raw = match crate::generation::complete_json_coach(
        completer,
        model_override,
        "structure_artifact",
        STRUCTURE_SYSTEM,
        &structure_prompt.text,
        crate::generation::STRUCTURE_MAX_TOKENS,
        Some(structure_prompts::GOAL_DECOMPOSITION.temperature),
    )
    .await
    {
        Ok(raw) => raw,
        Err(error) => {
            let failure = AttemptFailure::from_app_error(error);
            failure.log(attempt, "structure");
            return Err(failure);
        }
    };
    let mut structure = parse_artifact(&structure_raw, "知识结构")?;
    // 机械归一（x08）：模型仍可吐中文/旧词，契约门前收编为落库码。
    let vocab_rewrites = structure_contract::normalize_structure_vocab(&mut structure);
    if vocab_rewrites > 0 {
        tracing::info!(rewrites = vocab_rewrites, "structure vocab normalized to stored codes");
    }
    // 门前删键（p2，病历 2026-11-09 attempt1）：白名单外的顶层键机械删除
    // 放行 + 每键一行 warn 留痕（并入下方违约表，随 warnings 透出）——
    // 不再因多吐键整份两产物打回重烧。
    let dropped_keys = structure_contract::drop_unknown_top_keys(&mut structure);
    // 门前消歧（sf18，上游 #255 同款）：块 slug 撞名机械改名放行——首现
    // 保留、后者改名；warn 留痕随 warnings 透出、不进重试反馈。消歧后过门
    // 已无重复，红条不触发；修补路径两条调用点不消歧，校验器红条兜底不变。
    let slug_dedupes = structure_contract::dedupe_block_slugs(&mut structure);

    // 契约门：双产物逐条款执法 + 门口对账（g2：structure 的门口只准引用
    // 地形门口）。警告级只透出，不触发重试。豁免源并课程声明的基础声明
    // （ac13，grill Q39 定案 A）：声明里的领域词（进度条 / 执行计划…）与
    // 目标原句豁免同构地逐 marker 并入豁免源；未声明 → 空表，与旧门行为
    // 逐字节一致。
    let basis_exemptions: &[&str] = match input.learner_basis.as_deref().map(str::trim) {
        Some(basis) if !basis.is_empty() => &[basis],
        _ => &[],
    };
    let mut violations = structure_contract::validate_structure_with_exemptions(&structure, basis_exemptions);
    violations.extend(dropped_keys);
    violations.extend(slug_dedupes);
    violations.extend(structure_contract::validate_terrain(&terrain));
    violations.extend(structure_contract::reconcile_doors(&structure, &terrain));
    let warnings: Vec<String> = violations
        .iter()
        .filter(|violation| violation.warning)
        .map(|violation| format!("[{}] {}", violation.code, violation.message))
        .collect();
    let name_hints = violations
        .iter()
        .filter(|violation| violation.code == "gd.blocks.name_hint")
        .count();
    if !warnings.is_empty() {
        tracing::info!(
            warnings = ?warnings,
            name_hints,
            "structure generation warnings (non-rejecting)"
        );
    }
    // L1 点名清单（y01）：L2 裁决的输入面——L0 命中已归红条、不进清单；
    // 「」段内豁免。这里只派生不调用：红条非空时裁决永不触发（成本杠杆）。
    let suspects = structure_contract::collect_name_suspects(&structure);
    if !suspects.is_empty() {
        tracing::info!(
            attempt,
            name_suspects = suspects.len(),
            name_hints,
            "structure name suspects detected (L1)"
        );
    }
    let red: Vec<&structure_contract::ContractViolation> =
        violations.iter().filter(|violation| !violation.warning).collect();
    if !red.is_empty() {
        let owned: Vec<structure_contract::ContractViolation> =
            red.into_iter().cloned().collect();
        return Err(AttemptFailure::Rejected(
            structure_contract::format_violations(&owned),
        ));
    }
    // L2 批量中立裁决（y01，learnhub #199）：唯一阻断面只剩 L1 形态时才付
    // 费——一次小调用批量裁全部命中。bundle=true → 红条（带理由）进既有重
    // 试机制；false → 放行；Degraded → 放行 + hint 日志（裁决器错误不进重
    // 试反馈，绝不因裁决器死亡杀运行）。
    if !suspects.is_empty() {
        match adjudicator.adjudicate(&suspects).await {
            Adjudication::Resolved(verdicts) => {
                let bundles: Vec<&super::name_adjudication::NameVerdict> = verdicts
                    .iter()
                    .filter(|verdict| verdict.bundle)
                    .collect();
                tracing::info!(
                    attempt,
                    name_suspects = suspects.len(),
                    name_hints,
                    bundles = bundles.len(),
                    adjudication = "ok",
                    "name adjudication completed"
                );
                if !bundles.is_empty() {
                    let red_rows: Vec<structure_contract::ContractViolation> = bundles
                        .iter()
                        .map(|verdict| {
                            structure_contract::ContractViolation::red(
                                "gd.blocks.one_name",
                                format!(
                                    "块名「{}」被裁为多个主题捆绑：{}——拆成多条，或改用无并列的规范名",
                                    verdict.name, verdict.reason
                                ),
                            )
                        })
                        .collect();
                    return Err(AttemptFailure::Rejected(
                        structure_contract::format_violations(&red_rows),
                    ));
                }
            }
            Adjudication::Degraded(reason) => {
                tracing::warn!(
                    attempt,
                    name_suspects = suspects.len(),
                    name_hints,
                    adjudication = "degraded",
                    reason = %reason,
                    "name adjudicator unavailable — suspects released as hints (no retry feedback)"
                );
            }
        }
    }
    Ok(StructureArtifacts { structure, terrain })
}

/// 解析一份模型回包为 JSON 对象（json 模式保证合法性；这里再兜一层剥围栏
/// 解析，防御忽略 response_format 的怪癖 provider）。解析/形状失败 =
/// 收到但不可用（[`AttemptFailure::Rejected`]）。
fn parse_artifact(raw: &str, label: &str) -> Result<Value, AttemptFailure> {
    let value = crate::generation::parse_json_object::<Value>(raw)
        .map_err(|error| AttemptFailure::Rejected(format!("{label}解析失败（非合法 JSON 对象）：{error}")))?;
    if !value.is_object() {
        let head: String = raw.trim().chars().take(200).collect();
        return Err(AttemptFailure::Rejected(format!(
            "{label}必须是单个 JSON 对象，得到：{head}"
        )));
    }
    Ok(value)
}

/// 快照信封（契约 §5）：version + generated_at + 双产物，单 UPDATE 原子写列。
/// structure_json 信封代际：2 = 落库码取值集（x08 起）；1 = 中文字面量旧档
/// （读侧视图归一，不落盘）。x19 的懒再生按此判定。
pub const STRUCTURE_ENVELOPE_VERSION: i64 = 2;

pub(crate) fn snapshot_envelope(structure: &Value, terrain: &Value, generated_at: i64) -> Value {
    serde_json::json!({
        "version": STRUCTURE_ENVELOPE_VERSION,
        "generated_at": generated_at,
        "structure": structure,
        "terrain": terrain,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// 最小过门样本（与 structure_contract 测试同款构型，供门面回路测试）。
    /// `pub(crate)`：service 级声明链路测试（ac10，ADR-0020）复用同一过门
    /// 样本，不复制第二份会漂移的黄金 JSON。
    pub(crate) fn golden_structure() -> Value {
        let spine_names = ["主干一", "主干二", "主干三", "主干四", "主干五", "主干六"];
        let mut blocks = Vec::new();
        for (spine_index, spine) in spine_names.iter().enumerate() {
            for block_index in 0..7 {
                let ordinal = spine_index * 7 + block_index;
                let stage = ["basic", "advanced", "expert"][ordinal % 3];
                blocks.push(json!({
                    "name": format!("块{ordinal:02}"),
                    "slug": format!("block-{ordinal:02}"),
                    "spine": spine,
                    "stage": stage,
                    "note": format!("第 {ordinal} 个主题的一句话描述"),
                }));
            }
        }
        json!({
            "goal": "能独立完成一元二次方程的求解与检验",
            "goal_type": "capability",
            "proficiency_statement": "达成后能独立解任意一元二次方程并讲解每一步依据",
            "domain_type": "theory",
            "form_reference": "Flowy 学习结构模板 v1",
            "source_tier": "catalog",
            "generated_by": "test-model",
            "disclaimer": "快照为生成时点参考地图，可能存在盲区",
            "domain": {
                "core_definition": "一元二次方程的代数求解体系",
                "includes": ["方程变形", "求根公式", "判别式"],
                "excludes": ["三次方程", "复数域", "数值分析"],
                "prerequisite_doors": ["G1"],
                "audience": "零基础成年学习者",
                "scenarios": ["解题应用", "讲解他人"],
                "granularity": "每块一个可独立教学的解题动作"
            },
            "spines": spine_names.iter().map(|spine| json!({
                "name": spine,
                "definition": format!("{spine}的一句话定义"),
                "key_points": ["要点一"],
                "instance": format!("达标{spine}时能独立完成一次求解"),
            })).collect::<Vec<_>>(),
            "blocks": blocks,
            "edges": [
                { "source": "块01", "target": "块00", "type": "assumes", "tier": "know", "note": "先认后用" }
            ],
            "gaps": [
                { "item": "应用题情境覆盖不足", "direction": "补行程类情境" },
                { "item": "图像法未展开", "direction": "补抛物线图像判读" },
                { "item": "近似解法缺位", "direction": "补估算策略" }
            ],
            "quality": [
                { "check": "主干数在 6–12 档", "status": "met" },
                { "check": "块名一物一名", "status": "met" },
                { "check": "边端点全部可解析", "status": "met" },
                { "check": "无顺序承诺", "status": "met" },
                { "check": "盲区已标注", "status": "unmet", "reason": "应用情境块待补" }
            ]
        })
    }

    pub(crate) fn golden_terrain() -> Value {
        json!({
            "goal": "能独立完成一元二次方程的求解与检验",
            "learner_basis_assumed": "纯零基础（未声明）",
            "generated_by": "test-model",
            "disclaimer": "门口判据为生成时点快照，供自检参考",
            "doors": [
                { "id": "G1", "criterion": "能用配方法解形如 x²=p 的方程", "kind": "hard" }
            ]
        })
    }

    /// 脚本 completer：按序吐回包并留存每次收到的 prompt 全文（e2 判定输入
    /// 通道的断言面），只走 json 接缝；脚本耗尽即报错。留存的 prompt 数
    /// （= json 接缝调用次数）供早停红绿样断言「剩余预算没烧」。
    /// 步骤可携带 `Err(AppError)`（y02 传输失败分流红绿样）。
    struct Scripted(
        std::sync::Mutex<Vec<Result<String, nomifun_common::AppError>>>,
        std::sync::Mutex<Vec<String>>,
    );

    impl Scripted {
        fn new(steps: Vec<Result<String, nomifun_common::AppError>>) -> Self {
            Self(
                std::sync::Mutex::new(steps),
                std::sync::Mutex::new(Vec::new()),
            )
        }

        fn calls(&self) -> usize {
            self.1.lock().unwrap().len()
        }
    }

    #[async_trait::async_trait]
    impl LearningCompleter for Scripted {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("structure pipeline only uses the json seam")
        }
        async fn complete_json(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            prompt: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            let mut prompts = self.1.lock().unwrap();
            prompts.push(prompt.to_owned());
            drop(prompts);
            let mut replies = self.0.lock().unwrap();
            if replies.is_empty() {
                return Err(nomifun_common::AppError::Internal("script exhausted".into()));
            }
            replies.remove(0)
        }
    }

    fn scripted(replies: Vec<Value>) -> Scripted {
        Scripted::new(
            replies
                .into_iter()
                .map(|value| Ok(serde_json::to_string(&value).unwrap()))
                .collect(),
        )
    }

    /// 过门回路：双产物契约全绿 + 门口对账通过，门面一轮即成功；且结构装配
    /// 收到的 prompt 携带门口清单（e2 判定输入通道：地形先行、编号+判据注入）。
    #[tokio::test]
    async fn golden_artifacts_pass_in_one_attempt() {
        let completer = scripted(vec![golden_terrain(), golden_structure()]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "能独立完成一元二次方程的求解与检验".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("golden artifacts pass");
        assert_eq!(artifacts.structure["goal_type"], json!("capability"));
        assert_eq!(artifacts.terrain["doors"][0]["id"], json!("G1"));
        // 判定输入通道：第一次调用 = 地形，第二次 = 结构且带门口清单原文。
        let prompts = completer.1.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[0].contains("前置地形"), "{:#}", prompts[0]);
        assert!(
            prompts[1].contains("知识结构") && prompts[1].contains("门口清单"),
            "{:#}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("能用配方法解形如 x²=p 的方程"),
            "结构装配必须携带门口判据原文（door_refs 判定源）：{:#}",
            prompts[1]
        );
        assert!(prompts[1].contains("- [G1]（硬前置）"), "{:#}", prompts[1]);
    }

    /// p2 红绿样（病历 2026-11-09 attempt1）：structure 多吐一个顶层键
    /// `type` → 门前机械删键放行 + warn 留痕，**一轮过门**不再整份两产物
    /// 重生成（terrain + structure 白烧 122.7s 的全部来源就此消除）；放行
    /// 快照不得残留未知键。缺键/类型错等硬伤仍拒（见
    /// `structure_contract::tests::gd_keys_missing_required_still_red`）。
    /// 评审修复补盲：warn 留痕在生成级输出直断——留痕只走日志通道
    /// （返回值仅双产物，`structure_contract` 级已断返回值形态），这里捕获
    /// tracing 面，票面验收「findings 有行」在生成级点名：非拒绝 warnings
    /// 行在场，且删键 findings 行（`[gd.keys]` 点名键与「删除」）在场。
    #[tokio::test]
    async fn unknown_top_key_passes_in_one_attempt_with_key_dropped() {
        // 生成级输出捕获（tracing 面）：SharedBuf + fmt Subscriber（与
        // nomifun-ai-agent acp.rs 同款捕获形状）。线程局部默认订阅跨 .await
        // 存活（current_thread 测试运行时全程同线程轮询），只覆盖本测试线程，
        // 不惊扰并行用例。
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        let make_writer = {
            let buffer = Arc::clone(&buffer);
            move || SharedBuf(Arc::clone(&buffer))
        };
        let subscriber = tracing_subscriber::fmt::Subscriber::builder()
            .with_max_level(tracing::Level::INFO)
            .with_writer(make_writer)
            .with_ansi(false)
            .finish();
        let _log_guard = tracing::subscriber::set_default(subscriber);
        // 捕获面免疫（s6 票）：tracing 的 callsite interest 是**进程级**缓存，
        // 且在「首个触发该 callsite 的线程」的可见分发面上计算——那个线程若
        // 没有存活的 set_default 守卫（多数测试不设守卫），interest 按全局
        // 空表算成 Never 并永久缓存（tracing-core `NoSubscriber::
        // register_callsite` 返回 never），此后连本用例自己的订阅者也收不到
        // 该行——全套并行偶发挂捕获断言的根因。进程级一次性垫一个写进
        // `io::sink` 的 TRACE 全局订阅者（set_global_default 首个成功者定，
        // 后续调用 Err 被忽略）：此后任何线程注册任何 callsite 都算出
        // Always；事件有守卫走线程局部订阅（捕获成立），无守卫落 sink
        // （与原 no-dispatcher 同为丢弃，其它用例零行为变化）。
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt::Subscriber::builder()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(std::io::sink)
                .finish(),
        );

        let mut structure = golden_structure();
        structure.as_object_mut().unwrap().insert("type".into(), json!("quiz"));
        let completer = scripted(vec![golden_terrain(), structure]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("unknown top key must be dropped at the door, not rejected");
        assert!(
            artifacts.structure.get("type").is_none(),
            "放行快照不得残留未知键: {:?}",
            artifacts.structure.as_object().unwrap().keys().collect::<Vec<_>>()
        );
        assert_eq!(
            completer.calls(),
            2,
            "一轮过门（terrain + structure 各一次）——不再整份两产物重生成"
        );
        // 生成级直断（findings 有行）：warn 留痕必须离开生成管道——删键行随
        // 非拒绝 warnings 透出，措辞与留痕行同源（code 点名 + 处置点名）。
        let captured = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(
            captured.contains("structure generation warnings (non-rejecting)"),
            "非拒绝 warnings 的生成级留痕行必须在场: {captured}"
        );
        assert!(
            captured.contains("[gd.keys]") && captured.contains("未知顶层键「type」已删除放行"),
            "删键 findings 行必须在生成级 warnings 在场（点名键与处置）: {captured}"
        );
    }

    /// sf18 红绿样：块 slug 撞名不再整份重生成——生成门前机械消歧放行（首现
    /// 保留、后者改名），warn 留痕随非拒绝 warnings 透出（不进重试反馈——
    /// 一轮过门，调用数 2）。消歧只动 slug 键：块名、边（按块名）与
    /// door_refs（按编号）零触碰。校验器红条不动：消歧后过门已无重复，红
    /// 条不触发；修补路径两条调用点不消歧，仍以红条兜底（票面订正节）。
    #[tokio::test]
    async fn duplicate_block_slug_passes_the_gate_disambiguated_without_regen() {
        // 生成级输出捕获（与 p2 用例同款捕获形状 + s6 进程级垫订阅者）。
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        let make_writer = {
            let buffer = Arc::clone(&buffer);
            move || SharedBuf(Arc::clone(&buffer))
        };
        let subscriber = tracing_subscriber::fmt::Subscriber::builder()
            .with_max_level(tracing::Level::INFO)
            .with_writer(make_writer)
            .with_ansi(false)
            .finish();
        let _log_guard = tracing::subscriber::set_default(subscriber);
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt::Subscriber::builder()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(std::io::sink)
                .finish(),
        );

        let mut duplicated = golden_structure();
        // blocks[1]（块01）撞 blocks[0] 的 slug（block-00）；名字与边/门位引用不动。
        duplicated["blocks"][1]["slug"] = json!("block-00");
        duplicated["blocks"][1]["door_refs"] = json!(["G1"]);
        duplicated["blocks"][2]["door_refs"] = json!(["G1"]);
        let completer = scripted(vec![
            golden_terrain(),
            duplicated.clone(),
            golden_terrain(),
            duplicated, // 消歧落地前：第二轮同指纹撞名报告 → 早停（红样面）
        ]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("slug 撞名必须门前机械消歧放行，不再整份两产物重生成");
        // 一轮过门：terrain + structure 各一次——消歧 warn 不触发重试反馈。
        assert_eq!(
            completer.calls(),
            2,
            "一轮过门——slug 消歧 warn 不进重试反馈"
        );
        // 首现保留、后者消歧。
        assert_eq!(artifacts.structure["blocks"][0]["slug"], json!("block-00"));
        assert_eq!(
            artifacts.structure["blocks"][1]["slug"],
            json!("block-00-2"),
            "撞名者按第一个空位编号消歧"
        );
        // 消歧后 slug 全集唯一且匹配 ^[a-z0-9-]+$（票面验收）。
        let slugs: Vec<&str> = artifacts.structure["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["slug"].as_str().unwrap())
            .collect();
        let mut unique = slugs.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), slugs.len(), "slug 全集唯一: {slugs:?}");
        for slug in &slugs {
            assert!(
                !slug.is_empty()
                    && slug
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "slug 必须匹配 ^[a-z0-9-]+$: {slug}"
            );
        }
        // 边按块名、门位按编号——消歧零触碰。
        assert_eq!(
            artifacts.structure["blocks"][1]["name"],
            json!("块01"),
            "块名不动"
        );
        assert_eq!(
            artifacts.structure["edges"][0],
            golden_structure()["edges"][0],
            "边引用按块名，消歧零触碰"
        );
        assert_eq!(
            artifacts.structure["blocks"][1]["door_refs"],
            json!(["G1"]),
            "door_refs 按编号，消歧零触碰"
        );
        assert_eq!(artifacts.structure["blocks"][2]["door_refs"], json!(["G1"]));
        // 生成级直断（findings 有行）：消歧 warn 随非拒绝 warnings 透出。
        let captured = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(
            captured.contains("structure generation warnings (non-rejecting)"),
            "非拒绝 warnings 的生成级留痕行必须在场: {captured}"
        );
        assert!(
            captured.contains("[gd.blocks.slug]") && captured.contains("block-00-2"),
            "slug 消歧 findings 行必须在生成级 warnings 在场（点名新旧 slug）: {captured}"
        );
    }

    /// 门口清单装配（纯函数）：判据逐字、kind 双档措辞、空清单防御回退。
    #[test]
    fn door_list_markdown_renders_ids_kinds_and_criteria() {
        let two_doors = json!({
            "doors": [
                { "id": "G1", "criterion": "能用配方法解形如 x²=p 的方程", "kind": "hard" },
                { "id": "G2", "criterion": "可辨认等式两边同乘同除的合法性", "kind": "self_check" }
            ]
        });
        let list = door_list_markdown(&two_doors);
        assert!(
            list.contains("- [G1]（硬前置）能用配方法解形如 x²=p 的方程"),
            "{list}"
        );
        assert!(
            list.contains("- [G2]（可自检）可辨认等式两边同乘同除的合法性"),
            "{list}"
        );
        assert_eq!(door_list_markdown(&json!({ "doors": [] })), "（无：前置地形未产出门口清单）");
        assert_eq!(door_list_markdown(&json!({})), "（无：前置地形未产出门口清单）");
    }

    // ── ac5-2 地板相对措辞（basic 档排序纪律首句按基础声明条件化）──────────

    /// 结构装配四值（与金样同源）：两臂逐字节对比的公共装配面。
    fn floor_wording_prompt_values() -> Vec<(&'static str, &'static str)> {
        vec![
            ("goal", "能独立完成一元二次方程的求解与检验"),
            (
                "proficiency_statement",
                "达成后能独立解任意一元二次方程并讲解每一步依据",
            ),
            ("door_list", "- [G1]（硬前置）能用配方法解形如 x²=p 的方程"),
            ("retry_feedback", "(无:首次)"),
        ]
    }

    /// ac5-2 红①②（纯函数选材面，不触进程 env）：开关关（进程读数 false
    /// ——未设/显式 off 系的取值语义单源钉在 switches）或基础声明未声明
    /// （None/空白）→ 选材恒基线资产，装配文本与基线逐字节一致——零基础
    /// 行为任何开关状态机械不变。
    #[test]
    fn floor_wording_off_or_undeclared_selects_baseline_byte_identical() {
        let values = floor_wording_prompt_values();
        let baseline = structure_prompts::assemble(&structure_prompts::GOAL_DECOMPOSITION, &values)
            .expect("baseline values assemble")
            .text;
        for enabled in [false, true] {
            for basis in [None, Some(""), Some("   ")] {
                let spec = goal_decomposition_spec(enabled, basis);
                let text = structure_prompts::assemble(spec, &values)
                    .expect("values assemble")
                    .text;
                assert_eq!(text, baseline, "enabled={enabled} basis={basis:?} 必须逐字节回基线");
                assert_eq!(spec.id, "goal-decomposition", "观测面任务名不因选材漂移");
            }
        }
        // 开关关 + 已声明 = 基线（对照臂——声明了基础也不走地板变体）。
        for basis in [Some("工科本科，已会理论力学"), Some("  ")] {
            let spec = goal_decomposition_spec(false, basis);
            let text = structure_prompts::assemble(spec, &values)
                .expect("values assemble")
                .text;
            assert_eq!(text, baseline, "enabled=false basis={basis:?} 必须逐字节回基线");
        }
    }

    /// ac5-2 红③（纯函数选材面）：开关 on + 已声明基础声明 → 装配文本恰差
    /// basic 档排序纪律首句——地板句在场、基线句缺席，句区换回基线句后与
    /// 基线装配逐字节一致（其余全文零漂移）。
    #[test]
    fn floor_wording_on_with_declared_basis_swaps_only_the_sentence() {
        let values = floor_wording_prompt_values();
        let baseline = structure_prompts::assemble(&structure_prompts::GOAL_DECOMPOSITION, &values)
            .expect("baseline values assemble")
            .text;
        let spec = goal_decomposition_spec(true, Some(" 工科本科，已会理论力学 "));
        let floor = structure_prompts::assemble(spec, &values)
            .expect("floor values assemble")
            .text;
        assert!(
            floor.contains(structure_prompts::BASIC_TIER_SENTENCE_FLOOR),
            "地板句必须在场"
        );
        assert!(
            !floor.contains(structure_prompts::BASIC_TIER_SENTENCE_BASELINE),
            "基线句必须缺席"
        );
        assert_eq!(
            floor.replace(
                structure_prompts::BASIC_TIER_SENTENCE_FLOOR,
                structure_prompts::BASIC_TIER_SENTENCE_BASELINE,
            ),
            baseline,
            "唯一差异必须是那一句；句区外逐字节一致"
        );
    }

    /// ac5-2 门面回路（选材点 = `attempt_once` 的结构装配行；env 是进程全局
    /// 态：`#[serial]` + 守卫恢复——仓库铁律）。同一脚本四跑：未设开关 +
    /// 已声明 = 基线逐字节；开关 on + 已声明 = 恰差一句；开关 on + 未声明 =
    /// 基线逐字节；显式 off + 已声明 = 基线逐字节。Scripted 留存的 prompt
    /// 全文（第 2 次 json 调用 = 结构装配）为断言面。
    #[tokio::test]
    #[serial_test::serial]
    async fn floor_wording_facade_selection_matrix() {
        async fn run_once(basis: Option<&str>) -> String {
            let completer = scripted(vec![golden_terrain(), golden_structure()]);
            generate_structure_artifacts(
                &completer,
                None,
                &StructureInput {
                    goal: "能独立完成一元二次方程的求解与检验".into(),
                    proficiency_statement: None,
                    learner_basis: basis.map(str::to_owned),
                },
                None,
                &|_| {},
            )
            .await
            .expect("golden artifacts pass");
            completer.1.lock().unwrap()[1].clone()
        }
        let baseline_assembled = structure_prompts::assemble(
            &structure_prompts::GOAL_DECOMPOSITION,
            &[
                ("goal", "能独立完成一元二次方程的求解与检验"),
                (
                    "proficiency_statement",
                    "（未提供——请依据目标扩写一句可检验的程度声明，写进 proficiency_statement）",
                ),
                ("door_list", "- [G1]（硬前置）能用配方法解形如 x²=p 的方程"),
                ("retry_feedback", "(无:首次)"),
            ],
        )
        .expect("baseline values assemble")
        .text;

        // 未设开关 + 已声明基础声明 = 缺省臂：基线逐字节（选材点不生效）。
        let unset_declared = run_once(Some("工科本科，已会理论力学")).await;
        assert_eq!(
            unset_declared, baseline_assembled,
            "未设开关 = 结构装配逐字节基线（含已声明基础声明）"
        );

        // 开关 on + 已声明 = 恰差一句；句区换回基线句后逐字节一致。
        let on_guard = crate::switches::switch_env_guard(
            crate::switches::STRUCTURE_FLOOR_WORDING_SWITCH_ENV,
            Some("on"),
        );
        let on_declared = run_once(Some("工科本科，已会理论力学")).await;
        drop(on_guard);
        assert!(on_declared.contains(structure_prompts::BASIC_TIER_SENTENCE_FLOOR));
        assert!(!on_declared.contains(structure_prompts::BASIC_TIER_SENTENCE_BASELINE));
        assert_eq!(
            on_declared.replace(
                structure_prompts::BASIC_TIER_SENTENCE_FLOOR,
                structure_prompts::BASIC_TIER_SENTENCE_BASELINE,
            ),
            unset_declared,
            "on 臂唯一差异 = basic 档排序纪律首句"
        );

        // 开关 on + 未声明 = 基线逐字节（零基础行为任何开关状态机械不变）。
        let on_guard = crate::switches::switch_env_guard(
            crate::switches::STRUCTURE_FLOOR_WORDING_SWITCH_ENV,
            Some("on"),
        );
        let on_undeclared = run_once(None).await;
        drop(on_guard);
        assert_eq!(
            on_undeclared, unset_declared,
            "未声明基础声明 = 任何开关状态逐字节基线"
        );

        // 显式 off + 已声明 = 基线逐字节（对照臂锁死）。
        let off_guard = crate::switches::switch_env_guard(
            crate::switches::STRUCTURE_FLOOR_WORDING_SWITCH_ENV,
            Some("off"),
        );
        let off_declared = run_once(Some("工科本科，已会理论力学")).await;
        drop(off_guard);
        assert_eq!(off_declared, unset_declared, "显式 off = 基线对照臂逐字节");
    }

    /// 首轮门口对账失败（结构引用了地形未定义的 G9）→ 报告进反馈 → 第二轮
    /// 脚本给出对齐产物 → 成功，且第二轮收到的装配值带反馈。
    #[tokio::test]
    async fn door_mismatch_triggers_feedback_retry() {
        let mut bad_structure = golden_structure();
        bad_structure["domain"]["prerequisite_doors"] = json!(["G1", "G9"]);
        let completer = scripted(vec![
            golden_terrain(),
            bad_structure,
            golden_terrain(),
            golden_structure(),
        ]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("second attempt aligns the doors");
        assert_eq!(artifacts.structure["domain"]["prerequisite_doors"], json!(["G1"]));
    }

    /// v1 attempt 回调（红绿样）：每轮回调且携带轮次（含首轮 1）——拒收重试
    /// 路径逐轮上报 1→2，注册表据此 `set_attempt`（UI 机器面的数据源）。
    #[tokio::test]
    async fn attempt_callback_fires_each_round_with_the_round_number() {
        let mut bad_structure = golden_structure();
        bad_structure["domain"]["prerequisite_doors"] = json!(["G1", "G9"]); // 门口对账红 → 首轮拒收
        let completer = scripted(vec![
            golden_terrain(),
            bad_structure, // 第 1 轮（拒收）
            golden_terrain(),
            golden_structure(), // 第 2 轮（过门）
        ]);
        let attempts: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|attempt| attempts.lock().unwrap().push(attempt),
        )
        .await
        .expect("second attempt aligns the doors");
        assert_eq!(*attempts.lock().unwrap(), vec![1, 2], "每轮回调（含首轮 1），拒收重试路径 1→2");
    }

    /// m1 叉积核验走既有反馈重试回路（零新机制）：块 door_refs 引用了地形
    /// 未定义的 G9 → 首轮打回（gd.blocks.door_refs 进逐条款报告）→ 第二轮
    /// 对齐产物过门。
    #[tokio::test]
    async fn dangling_block_door_refs_triggers_feedback_retry() {
        let mut bad_structure = golden_structure();
        bad_structure["blocks"][0]["door_refs"] = json!(["G1", "G9"]);
        let mut aligned = golden_structure();
        aligned["blocks"][0]["door_refs"] = json!(["G1"]);
        let completer = scripted(vec![
            golden_terrain(),
            bad_structure,
            golden_terrain(),
            aligned,
        ]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("second attempt aligns the block door refs");
        assert_eq!(artifacts.structure["blocks"][0]["door_refs"], json!(["G1"]));
    }

    /// 预算耗尽（全预算路径）：每轮**不同**违约（指纹永不重复）= 早停不
    /// 触发，明示失败烧满 3 轮（6 次调用），消息携带最后一轮逐条款报告。
    #[tokio::test]
    async fn exhausted_budget_fails_loud_with_clause_report() {
        let mut bad_a = golden_structure();
        bad_a["blocks"] = json!([]); // gd.blocks.count 红
        let mut bad_b = golden_structure();
        bad_b["domain"]["prerequisite_doors"] = json!(["G1", "G9"]); // 门口对账红
        let mut bad_c = golden_structure();
        bad_c["blocks"][0]["door_refs"] = json!(["G1", "G9"]); // gd.blocks.door_refs 红
        let completer = scripted(vec![
            golden_terrain(), bad_a, // 第 1 轮
            golden_terrain(), bad_b, // 第 2 轮（违约互异 → 早停不触发）
            golden_terrain(), bad_c, // 第 3 轮
        ]); // 3 轮 ×（地形 + 结构），每轮违约不同 = 指纹永不重复
        let error = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("3 轮"), "{message}");
        assert!(message.contains("gd.blocks.door_refs"), "{message}");
        assert_eq!(completer.calls(), 6, "three full rounds x (structure + terrain)");
    }

    /// e1 D2 红绿样（早停臂）：同一违约报告连败两次 = 反馈回灌已无法改变
    /// 结果 → 第 2 轮即提前停止，剩余轮次不烧（4 次调用非 6）；消息如实
    /// 报「提前停止」并携带违约报告。
    #[tokio::test]
    async fn same_fingerprint_stops_early_and_saves_the_remaining_budget() {
        let mut bad = golden_structure();
        bad["blocks"] = json!([]); // gd.blocks.count 红，永不修正
        let completer = scripted(vec![
            golden_terrain(), bad.clone(), // 第 1 轮
            golden_terrain(), bad.clone(), // 第 2 轮（同指纹 → 早停）
            golden_terrain(), bad, // 不应到达（预算 proof：脚本有余量）
        ]);
        let error = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("提前停止"), "{message}");
        assert!(message.contains("2/3"), "{message}");
        assert!(message.contains("gd.blocks.count"), "{message}");
        assert_eq!(
            completer.calls(),
            4,
            "early stop after the second identical fingerprint: 2 rounds x 2 calls, not 6"
        );
    }

    /// y02 红绿样（传输失败）：Timeout / BadGateway → 生成调用**恰 1 次**、
    /// 不写重试反馈、原样返回传入的 `AppError`（不是「3 轮均未通过」的
    /// `UnprocessableEntity`）。
    #[tokio::test]
    async fn transport_failure_propagates_after_a_single_call() {
        let cases: Vec<(nomifun_common::AppError, fn(&nomifun_common::AppError) -> bool)> = vec![
            (
                nomifun_common::AppError::Timeout("coach call timed out".into()),
                |error| matches!(error, nomifun_common::AppError::Timeout(_)),
            ),
            (
                nomifun_common::AppError::BadGateway(
                    "LLM provider error: API error 502: bad gateway".into(),
                ),
                |error| matches!(error, nomifun_common::AppError::BadGateway(_)),
            ),
        ];
        for (error, is_case) in cases {
            let completer = Scripted::new(vec![Err(error)]);
            let error = generate_structure_artifacts(
                &completer,
                None,
                &StructureInput {
                    goal: "目标".into(),
                    proficiency_statement: None,
                    learner_basis: None,
                },
                None,
                &|_| {},
            )
            .await
            .unwrap_err();
            assert!(is_case(&error), "必须原样返回传入的 AppError：{error:?}");
            assert_eq!(
                completer.calls(),
                1,
                "传输失败立即上抛，不占契约轮次（零重试反馈）"
            );
            assert!(
                !error.to_string().contains("3 轮"),
                "不得伪装成预算耗尽：{error}"
            );
        }
    }

    /// y02 红绿样（取消）：调用面自行返回 `Conflict(CANCELLED_MESSAGE)`
    /// 时原样上抛——不误报传输失败、不变成契约耗尽。
    #[tokio::test]
    async fn cancellation_is_propagated_unchanged() {
        let completer = Scripted::new(vec![Err(nomifun_common::AppError::Conflict(
            crate::service::CANCELLED_MESSAGE.to_owned(),
        ))]);
        let error = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                &error,
                nomifun_common::AppError::Conflict(message)
                    if message.contains(crate::service::CANCELLED_MESSAGE)
            ),
            "取消必须原样返回：{error:?}"
        );
        assert_eq!(completer.calls(), 1);
    }

    /// y02 红绿样（parse 失败）：非法 JSON 仍占契约轮次并回灌——首轮地形
    /// 坏对象 → 第二轮地形+结构成功；重试反馈携带 line/column 与出错窗口。
    #[tokio::test]
    async fn invalid_json_still_retries_and_feeds_the_failure_window() {
        let broken_terrain = r#"{"doors": [{"id": "G1" "criterion": "能用配方法解形如 x²=p 的方程", "kind": "hard"}]}"#;
        let completer = Scripted::new(vec![
            Ok(broken_terrain.to_owned()),
            Ok(serde_json::to_string(&golden_terrain()).unwrap()),
            Ok(serde_json::to_string(&golden_structure()).unwrap()),
        ]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("second attempt passes");
        assert_eq!(artifacts.terrain["doors"][0]["id"], json!("G1"));
        let prompts = completer.1.lock().unwrap();
        assert_eq!(
            prompts.len(),
            3,
            "parse 失败占轮：首轮地形失败，次轮地形+结构"
        );
        assert!(
            prompts[1].contains("window:"),
            "重试反馈必须带出错窗口：{:#}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("line 1 column"),
            "重试反馈必须带行列出错位置：{:#}",
            prompts[1]
        );
    }

    /// 门位标签读数（e2 单源）：只计带非空 door_refs 的块——空数组、缺键、
    /// 非 door_refs 键一律不计；无 blocks 键 = 0（与快照 info/warn 与 smoke
    /// OK 行共用的同一读数口径）。
    #[test]
    fn count_door_labeled_blocks_counts_only_non_empty_refs() {
        let structure = json!({
            "blocks": [
                { "name": "块A", "slug": "block-a", "spine": "s", "stage": "basic", "note": "n", "door_refs": ["G1"] },
                { "name": "块B", "slug": "block-b", "spine": "s", "stage": "basic", "note": "n", "door_refs": ["G1", "G2"] },
                { "name": "块C", "slug": "block-c", "spine": "s", "stage": "basic", "note": "n", "door_refs": [] },
                { "name": "块D", "slug": "block-d", "spine": "s", "stage": "basic", "note": "n" }
            ]
        });
        assert_eq!(count_door_labeled_blocks(&structure), 2);
        assert_eq!(count_door_labeled_blocks(&json!({})), 0);
        assert_eq!(count_door_labeled_blocks(&golden_structure()), 0);
    }

    /// 快照信封：version/generated_at/双产物成形，且是 JSON 对象（列 CHECK）。
    #[test]
    fn envelope_carries_both_artifacts() {
        let envelope = snapshot_envelope(&golden_structure(), &golden_terrain(), 1000);
        assert!(envelope.is_object());
        assert_eq!(envelope["version"], json!(2));
        assert_eq!(envelope["generated_at"], json!(1000));
        assert!(envelope["structure"].is_object());
        assert!(envelope["terrain"].is_object());
    }

    // ── y01：名字三层分工（L0 硬门 / L1 提示 / L2 批量裁决）───────────────

    fn adjudication_reply(rows: &[(&str, bool, &str)]) -> String {
        serde_json::json!({
            "verdicts": rows
                .iter()
                .map(|(name, bundle, reason)| serde_json::json!({
                    "name": name,
                    "bundle": bundle,
                    "reason": reason,
                }))
                .collect::<Vec<_>>()
        })
        .to_string()
    }

    fn structure_with_name(name: &str) -> Value {
        // 改名块[2]（边不引用它——边端点解析是另一条款，不判据混）。
        let mut structure = golden_structure();
        structure["blocks"][2]["name"] = json!(name);
        structure
    }

    /// y01 验收：`求和公式` → L0 无红、L1 有 hint、L2 裁 `bundle=false`
    /// → 生成一次通过（恰 1 次裁决调用，输入只含名字+被点字符）。
    #[tokio::test]
    async fn soft_suspect_adjudicated_single_term_passes_in_one_attempt() {
        let completer = scripted(vec![
            golden_terrain(),
            structure_with_name("求和公式"),
            json!({ "verdicts": [{ "name": "求和公式", "bundle": false, "reason": "固定术语" }] }),
        ]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("single-topic term is released by L2");
        assert_eq!(artifacts.structure["blocks"][2]["name"], json!("求和公式"));
        assert_eq!(completer.calls(), 3, "地形 + 结构 + 裁决各一次");
        let prompts = completer.1.lock().unwrap();
        assert!(
            prompts[2].contains("求和公式") && prompts[2].contains("「和」"),
            "裁决输入只给名字 + 被点字符: {:#}",
            prompts[2]
        );
        assert!(
            !prompts[2].contains("blocks[2]") && !prompts[2].contains("gd.blocks.one_name"),
            "位置与机械门结论不进裁决输入: {:#}",
            prompts[2]
        );
    }

    /// y01 验收：`百分数与利率的对应` → L2 `bundle=true` → 红条进重试反馈
    /// （带裁决理由）→ 下一轮改名过门。
    #[tokio::test]
    async fn bundled_name_is_rejected_with_the_verdict_reason_and_retried() {
        let completer = scripted(vec![
            golden_terrain(),
            structure_with_name("百分数与利率的对应"),
            json!({
                "verdicts": [{
                    "name": "百分数与利率的对应",
                    "bundle": true,
                    "reason": "百分数与利率是两个可独立成条的主题"
                }]
            }),
            golden_terrain(),
            structure_with_name("百分数的意义"),
        ]);
        let artifacts = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .expect("second attempt renames the bundled block");
        assert_eq!(artifacts.structure["blocks"][2]["name"], json!("百分数的意义"));
        let prompts = completer.1.lock().unwrap();
        assert_eq!(prompts.len(), 5, "2 轮 × 2 次生成 + 1 次裁决");
        assert!(
            prompts[4].contains("gd.blocks.one_name")
                && prompts[4].contains("百分数与利率是两个可独立成条的主题"),
            "重试反馈必须带红条与裁决理由: {:#}",
            prompts[4]
        );
    }

    /// y01 验收：`、`/`，` 是 L0 硬门——不触发 L2（不付费）；同名硬标点连
    /// 败两轮走同指纹早停（证明裁决从未被调用）。
    #[tokio::test]
    async fn hard_mark_names_never_pay_for_adjudication() {
        let hard = structure_with_name("百分数、利率");
        let completer = scripted(vec![
            golden_terrain(),
            hard.clone(),
            golden_terrain(),
            hard,
        ]);
        let error = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("gd.blocks.one_name"), "{error}");
        assert_eq!(completer.calls(), 4, "只有两轮地形+结构，无裁决调用");
        let prompts = completer.1.lock().unwrap();
        assert!(
            prompts.iter().all(|prompt| !prompt.contains("术语判定员")),
            "L0 红条不得触发 L2 裁决"
        );
    }

    /// y01 验收：L2 输出缺名/未知/重复/空理由/传输失败 → Degraded，生成
    /// 照常通过（命中降为提示）。
    #[tokio::test]
    async fn degraded_adjudication_releases_the_generation() {
        let suspects = ["求和公式", "双进程与窗口"];
        let cases: Vec<(&str, Result<String, nomifun_common::AppError>)> = vec![
            ("空表", Ok(serde_json::json!({ "verdicts": [] }).to_string())),
            (
                "未提交名",
                Ok(adjudication_reply(&[("别的名字", false, "x")])),
            ),
            (
                "重复",
                Ok(adjudication_reply(&[
                    ("求和公式", false, "a"),
                    ("求和公式", true, "b"),
                    ("双进程与窗口", false, "c"),
                ])),
            ),
            (
                "空理由",
                Ok(adjudication_reply(&[
                    ("求和公式", false, " "),
                    ("双进程与窗口", false, "c"),
                ])),
            ),
            (
                "传输失败",
                Err(nomifun_common::AppError::BadGateway(
                    "LLM provider error: API error 502".into(),
                )),
            ),
        ];
        for (label, reply) in cases {
            let mut structure = golden_structure();
            structure["blocks"][2]["name"] = json!(suspects[0]);
            structure["blocks"][5]["name"] = json!(suspects[1]);
            let completer = Scripted::new(vec![
                Ok(serde_json::to_string(&golden_terrain()).unwrap()),
                Ok(serde_json::to_string(&structure).unwrap()),
                reply,
            ]);
            let artifacts = generate_structure_artifacts(
                &completer,
                None,
                &StructureInput {
                    goal: "目标".into(),
                    proficiency_statement: None,
                    learner_basis: None,
                },
                None,
                &|_| {},
            )
            .await
            .unwrap_or_else(|error| panic!("{label}: 降级必须放行: {error}"));
            assert_eq!(artifacts.structure["blocks"][2]["name"], json!(suspects[0]), "{label}");
            assert_eq!(completer.calls(), 3, "{label}: 一次裁决失败后不再重试同轮");
        }
    }

    /// y01 验收（memo + 成本杠杆）：同一捆绑名跨 attempt 只裁一次——第二轮
    /// 走 memo 直接维持红条，2 轮同指纹早停（5 次调用 = 2×2 生成 + 1 裁决）。
    #[tokio::test]
    async fn adjudication_memo_spans_attempts() {
        let bundled = structure_with_name("双进程与窗口");
        let completer = scripted(vec![
            golden_terrain(),
            bundled.clone(),
            json!({
                "verdicts": [{
                    "name": "双进程与窗口",
                    "bundle": true,
                    "reason": "两个可独立成条的主题"
                }]
            }),
            golden_terrain(),
            bundled,
        ]);
        let error = generate_structure_artifacts(
            &completer,
            None,
            &StructureInput {
                goal: "目标".into(),
                proficiency_statement: None,
                learner_basis: None,
            },
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("提前停止"), "{error}");
        assert_eq!(
            completer.calls(),
            5,
            "同名跨 attempt 只裁一次（memo），第二轮不重复付费"
        );
    }
}
