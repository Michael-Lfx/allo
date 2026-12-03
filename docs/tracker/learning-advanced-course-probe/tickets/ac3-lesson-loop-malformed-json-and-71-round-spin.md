---
id: ac3
title: 课时生成 ls_patch_activities 大 JSON 损坏、71 轮滚雪球失控与生产观测盲区
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

2026-12-03 生成 SWBLI 首节课《边界层：无滑移与黏性主导的贴壁薄层》耗时 **239 秒（3分59秒）**，触发 **71 次 LLM 请求**、消耗 **2,271,407 输入字符**（对比 2026-12-01 正常编程课时仅 `51.4 秒 / 12 次调用 / 191,833 输入字符`，请求数膨胀 6 倍、输入膨胀 12 倍）。

### 已核验的现场证据

1. **正文其实 32 秒就写完了**：
   - `nomi.log` 精确时间轴：`09:52:42 → 09:53:14`（#01–#09，9 次调用，32s）完成建草稿 + 节清单 + 5 节正文（4,632 字 + 3 张 SVG）。
2. **第 10 轮 `ls_patch_activities` 连续两次坏 JSON**：
   - `diagnostics/failed-provider-sse/1796262807450-*.json` 与 `1796262808546-*.json`：
     `OpenAI-compatible provider returned malformed JSON arguments for tool ls_patch_activities: key must be a string at line 1 column 7477`（SSE 抓包满 262KB 截断）。
   - `loop_core.rs:280-299` 同轮重试一次仍败（1.08s 后复现同错），遂按降级路径把故障作为反馈塞回对话。
3. **第 13–53 轮连续 41 次短调用打穿上限 + 自动续跑再跑 21 轮**：
   - `09:53:28 → 09:55:25`：41 次调用每轮仅耗时 `1.2s–4.5s`，最终撞穿 `GENERATE_MAX_ROUNDS = 50` 报错退出。
   - `09:55:25.389`：外层捕获草稿存活，自动触发 `resumed: true` 断点续跑，再打 21 轮（76s）于 `09:56:41` 过门落库。
   - 最终落库的 `s4` 声明 `visual = 表格`，但 `body_md` 实为 3 条无序列表（317 字）——需查是否与审计/修复往返有关。
4. **生产观测盲区**：
   - `LiveLessonContentAgentEngine` 生产接线中 `prompt_observer = None`，`ctx.log` 仅推送 WS 事件不落盘；导致事后只能看到 `nomi.log` 里的 71 次请求时间戳与 2 份失败 SSE，无法直接看到第 13–53 轮每轮究竟调了哪个工具、被哪条 `ls_audit` 规则挡回。

### 待深入分析与验证项

1. **先补最小观测再归因（避免盲猜 41 轮死因）**：
   - 检查 `lesson_content_loop.rs` / `learning_loop.rs` / `loop_core.rs` 的事件记录点：研究如何以极低开销（不落大段正文，只落每轮元数据：`round`、`loop`、`tool_names`、`tool_ok/err_code`、`audit_danger_codes`、`elapsed_ms`、`input_chars`、`stop_reason`）写入 `observation/learning-live/<date>/lesson-rounds.jsonl`（或并入既有观测目录）。
   - 检查 `failed-provider-sse` 262KB 截断上限是否掩盖了 col 7477 的真实坏字符，评估如何精准记录解析出错位置前后 500 字符摘要。
2. **定位 41 轮短循环与 `ls_patch_activities` 失稳根因**：
   - 检查 `lesson_content_loop.rs` 中 `ls_patch_activities` 的 schema、工具描述与批量约束（目前允许每批 1–5 题，5 道带长解析+逐字 evidence 的题 JSON 轻易超过 7KB，对 flash 类模型易截断或语法错乱）。
   - 检查 `loop_core.rs` 的 `HistoryCompaction` 在本轮是否生效、为何 71 轮累积出 227 万输入字符（平均每轮 3.2 万字符！）。
   - 检查 `run_agent_loop` 是否有**同错/无进展早停机制**（连续 N 轮 `revision` 未变或连续命中同一 `ls_audit` danger 码时，当前似乎一直烧到 50 轮上限才退出，而不是提前切入升思考档的 `repair` 循环！）。
3. **小样本复现探针**：
   - 用同一 `边界层` 节点上下文（带轮次摘要观测）在 `AIPC-deepseek-v4.1-flash` 复跑 2–3 次，实锤 41 轮卡点到底是 `evidence` 逐字核、题型形状、`s4` 视觉门还是 `ls_patch_activities` 参数解析，再决定对症修改（如限制单批题数 ≤2、增加无进展早切 repair 环、优化 `HistoryCompaction`）。

### 结案标准

1. 明确 41 轮短循环的真实卡点（基于带轮次摘要的复现日志，非臆测）。
2. 形成「轻量生产观测 + 批量上限/无进展熔断 + 历史压缩核查」三件套验证结论后转 `task` 票。

## Grill 定案（2026-12-03，Q4 / Q8）

- **两步推进策略（Q4）**：严格先补观测 + 2 次实机复现看清第 13–53 轮黑盒死因，再定 Step 2 的拆批上限与无进展熔断方案，不盲改。
- **Step 1 轻量常开观测设计（Q8）**：
  1. 在 `{data_dir}/observation/learning-live/<YYYY-MM-DD>/lesson-rounds.jsonl` 常开追加每轮元数据行（`ts` / `lesson_id` / `draft_id` / `loop` / `round` / `tool_names` / `tool_errors` / `audit_danger_codes` / `revision_before` / `revision_after` / `stop_reason` / `input_chars` / `output_chars` / `elapsed_ms`），**零正文、零提示词全文**，写失败静默降级不阻断任务。
  2. 在 `failed-provider-sse` 诊断 `.json` 元数据中补记解析报错列（如 `col 7477`）前后约 500 字符的原始参数切片，消除 262KB 截断盲区。
  3. 落地 Step 1 后，以相同《边界层》上下文在 `AIPC-deepseek-v4.1-flash` 上实跑 2 次复现，拿到逐轮死因后再收敛 Step 2（单批题数上限、无进展早切 `repair` 环、`u06` 历史压缩核查）。

## Step 1 进展与实机复现结论（2026-12-03，Step 2 待定案）

- **Step 1 已合入 `feat/learn1202`**：`ec468e2ab` + `533d64f30` + 评审修复 `0a68daac4`（异步 `spawn_blocking` 隔离、致命 `stream_error` 落行、`ROUND_TOOL_ERROR_MAX_CHARS = 160` 统一脱敏截断）；`nomi-providers` 297/0、`nomifun-ai-agent` 1,242/0。
- **2 轮《边界层》隔离实机复现已完成**（详见 [`assets/ac3-step1-live-repro-2026-12-03.md`](../assets/ac3-step1-live-repro-2026-12-03.md)），直接定位出三大非直觉真因：
  1. **坏 JSON 根因是 `ls_patch_activities` 双层嵌套 `{"op": "add_activity", "activity": {...}}` 漏一个 `}`**——3/3 必现，甚至 1 题 435 字符也漏，单纯拆小批量治不了本；
  2. **同轮原样 `round_retry` 100% 撞服务端缓存**，0.5–2.3s 原样重放同一坏 `call_id`，而 `round_feedback` 立破缓存；
  3. **45–71 轮滚雪球真凶是 `scope_boundary_hit` 反复打回 + 7 次重复调 `ls_set_section_manifest`**（Run 1：45 calls / 191s / 1.21M chars；无此命中的 Run 2：19 calls / 92s / 325k chars）。
- **本票保持 `open` 等待 Step 2 裁决与施工**（三项精准改法已写入上述取证报告）。

## Step 2 结果与部分结案（2026-12-03）

**结论速览**：三项修复已合入 `feat/learn1202`（`ccb5bfedd`，合并 `78483b524`）。2 轮对照实机复现证明**两项根治、一项未解并移交 `ac9`**。

| 指标 | Step 1 后 Run 1 | Step 1 后 Run 2 | **Step 2 后 Run 1** | **Step 2 后 Run 2** |
| --- | --- | --- | --- | --- |
| 耗时 | 190.7s | 92.3s | 287.3s | 88.3s |
| LLM 调用 | 45 | 19 | 59 | 19 |
| 输入字符 | 1.21M | 325k | 3.11M | 439k |
| 坏 JSON 触发 | 2 轮 × 2 次 | 1 轮 × 2 次 | **0** | **0** |

### 已证实根治（本票关闭）
1. **Fix 2 · 扁平化 `ls_patch_activities`**：`LessonOp` 同时接受单层扁平与旧嵌套两种形状，工具描述示例改为扁平；坏 JSON 由 3/3 必现降至 **0/2**，`failed-provider-sse` 零落盘。
2. **Fix 3 · 坏 JSON 跳过原样 `round_retry` 直走 `round_feedback`**：消除 100% 撞服务端缓存的无效重发。
3. **Fix 1A · `generate` 环 danger 节允许就地重写**：行为正确、保留；它打破了「已写节一律幂等跳过」的死锁。

### 未解并移交 [`ac9`](ac9-scope-boundary-hit-hard-discipline-deadlock.md)
- **Fix 1B · 无进展早停未触发**：判据是「`revision` 连续 3 轮不变」，但 Fix 1A 放行重写后模型每轮重写一节、`revision` 每轮推进，检测永不触发（Spec 评审预判的盲点完全命中）。
- Run 1 仍烧满 50 轮且比修复前更糟，唯一死因是 `scope_boundary_hit` / `activity_scope_boundary_hit` 反复打回。
- **根因不在循环层，在该闸门的判据**：本节点 `scope` 的排除词「不教边界层厚度的定量定义，不教层流与湍流之分」恰是讲边界层时无法回避的近邻概念。
- 该闸门于 `e742e7b02`（2026-11-19，`sq2`）由报告级升为 danger；此后真实课时生成仅跑过 1 次未命中，硬学科课程从未测过。

### 历史归因（为什么以前测试没暴露）
- `sq2` 验收夹具的 `scope`（「不教指针/引用语法，不教回收细节」）是写课时可以真正绕开的排除词，单测与冒烟因此全绿。
- 从未覆盖的形态：**排除词是本主题不可回避的近邻概念**——硬学科课程几乎全是这种结构。
- 教训：该家族的后续验收必须用真实硬学科课程，不能只靠夹具。

### 收尾清理
- 双轴 `code-review`（`5e333c5b6...78483b524`）零硬违规；清理项（`emit_round_trace` 中已不可达的 `round_retry` 分支、`agent_loop_end` 行 `round` 为 `undefined`、`LessonOp` 反序列化重复形状抽 helper、早停退出原因通道加注释）在 `feat/learn1202` 收口。

## Resolution

**本票关闭**：坏 JSON 根治（扁平化）、缓存重试根治、常开轮次观测三项已合入 `feat/learn1202` 并通过实机对照；`scope_boundary_hit` 死磕拆至 `ac9`，循环层无进展熔断的判据修订随 `ac9` 一并处理。


