# ac9 最终验收实机报告——7 轮跨学科串行验收（2026-12-03 / 2026-12-04）

## 取证方法

- **冻结二进制**：`C:\Users\test\AppData\Local\Temp\ac-live-probe\bin\nomicore-after-r2.exe`
  - 文件大小：`268,937,216` 字节；修改时间（mtime）：`2026-12-03 23:24:13 +0800`（`stat` 实测）。
  - round-2 版本核验：7 轮全部 `171/171` 条轮次行均携带新字段 `patch_danger_codes`（其中 57 条非空）；另对二进制做 `grep -a -c` 核验：`patch_danger_codes` = `1`、`patch 报告原样复现` = `1`、`不在本节` = `1`。全程仅使用该单一冻结二进制，无重编、无回退、无重跑。
- **隔离快照与幂等复位**：每轮均从只读活库（`%LOCALAPPDATA%/Flowy/Nomi-dev`，全程零写入）经 `snap.sh`（`bun:sqlite` `VACUUM INTO` + 拷贝 `encryption_key`/`config.yaml`/`storage-generation` + 重写 3 份工作根绑定）克隆全新目录 `%LOCALAPPDATA%/Temp/ac-live-probe/ac9-final/run-<N>/snap`。服务启动前用参数化脚本 `reset-flag-lesson.mjs` 将目标节点 `content_generated` 置 0（`边界层` 置 1→0，旧节 5 / 旧题 5 由发布整表替换；`雷诺数`、`递归调用` 原即为 0）。
- **串行编排与端口**：统一端口 `3981`，编排脚本 `run-one-lesson.sh` 严格单进程单生成串行执行：启动前验证无 `nomicore` 存活 → 启动服务并等待 `port.json` 与 `GET /api/learning/lessons/<id>` 返回 HTTP 200 → `POST /api/learning/lessons/<id>/generate?wait=true`（`provider_id = 0190f5fe-7c00-7a00-8000-000000000201`，`model = AIPC-deepseek-v4.1-flash`，`--max-time 1500`）→ `taskkill //F //PID <winpid> //T` 终止进程树并核验端口关闭及 `tasklist` 无残留 → 跨日期目录收集 `lesson-rounds.jsonl`（Run 1 落在 `2026-12-03`，Run 2–7 跨午夜落在 `2026-12-04`，无单轮跨日切分）、`learning-tasks.jsonl`、`failed-provider-sse` 与只读发布快照。
- **交错顺序（7 轮）**：Run 1 边界层（`01a23994-5284-7a10-9a33-ce71829b8fa2`）→ Run 2 雷诺数（`01a23994-5288-7323-8872-6682d76539fd`）→ Run 3 递归调用（`01a1e3b1-082e-74f0-bc91-611341b88946`）→ Run 4 边界层 → Run 5 雷诺数 → Run 6 递归调用 → Run 7 边界层。
- **Step 0 迁移 073 核查（Run 1 服务就绪后只读 `bun:sqlite` 校验）**：
  - `PRAGMA table_info(learning_courses)`：包含 `learner_basis`（`true`）与 `proficiency_statement`（`true`），共 23 列。
  - `_sqlx_migrations` 最新行：`version = 73`，`description = "learning course declarations"`，`installed_on = "2026-12-03 15:54:17"`，`success = 1`（次新行 `version = 72`，`"learning concept orphan retire backfill"`，同秒安装成功）。

## 逐轮结果总表

说明：`lesson_content_loop.rs` 的 `emit_round_trace` 在写 `agent_loop_end(exit="early_handoff_repair")` 行时未落盘 `reason` 文本，`--log-level info` 的 `server.log` 亦不打印该行，故 `reason` 原文为 `unavailable`；表内触发归因系依据 `rounds.jsonl` 逐轮 `revision_before→revision_after` 与连续 `patch_danger_codes` 次数确定性还原。

| Run | 节点 | HTTP | 墙钟 | 轮数（gen / rep / 合计） | 最大 gen 轮 | 撞 50 轮上限 | 早移交与触发归因（`reason` 原文） | `audit_danger_codes` 非空轮 | `patch_danger_codes` 非空轮（轮次与码） | scope 命中 | 输入字符 | 节 / 题 | 已发布 | 坏 SSE |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 边界层 | 200 | 77 s | 7 / 11 / 18 | 7 | 否 | gen R7 `early_handoff_repair`（rev=3）；**Q22 粘滞 finding**（R3–R7 连续 5 次 patch 携缺失项 danger；rev 仅冻结 2 轮；`reason`: unavailable） | 1 轮：rep R2（`section_body_missing`×4、`activities_too_few`、`objective_activities_too_few`） | 9 轮：gen R3–R7（`activities_too_few`, `objective_activities_too_few`, `section_body_missing`）；rep R3–R5（同三码）；rep R7（`activity_shape_invalid`） | 0 | 224,733 | 6 / 5 | 是 | 0 |
| 2 | 雷诺数 | 200 | 103 s | 11 / 14 / 25 | 11 | 否 | gen R11 `early_handoff_repair`（rev=2）；**ac3 revision 停滞**（R9 幂等跳过 + R10–R11 视觉拒收，连续 3 轮 rev=2 冻结；gen 仅 4 次 patch 报告；`reason`: unavailable） | 0 轮 | 9 轮：gen R6/R8/R10/R11（三缺失码）；**rep R4–R7（含 `scope_boundary_hit` + 三缺失码）**；rep R8（三缺失码，`scope_boundary_hit` 已清） | **4**（rep R4–R7 patch 报告，R8 清零） | 379,646 | 5 / 5 | 是 | 0 |
| 3 | 递归调用 | 200 | 69 s | 11 / 9 / 20 | 11 | 否 | gen R11 `early_handoff_repair`（rev=4）；**Q22 粘滞 finding**（R4/R6/R7/R9/R11 连续 5 次 patch 携三缺失码；R11 正常推进 `rev 3→4` 无停滞；`reason`: unavailable） | 0 轮 | 7 轮：gen R4/R6/R7/R9/R11（三缺失码）；rep R2/R4（`activities_too_few`, `objective_activities_too_few`） | 0 | 242,636 | 4 / 5 | 是 | 0 |
| 4 | 边界层 | 200 | 64 s | 9 / 8 / 17 | 9 | 否 | gen R9 `early_handoff_repair`（rev=5）；**Q22 粘滞 finding**（R3/R4/R7/R8/R9 连续 5 次 patch 携 `activities_too_few` + `objective_activities_too_few`；R9 正常推进 `rev 4→5` 且 4 节已全写完；`reason`: unavailable） | 0 轮 | 7 轮：gen R3/R4/R7/R8（三缺失码）；gen R9（两活动缺失码）；rep R2/R3（两活动缺失码） | 0 | 211,645 | 4 / 5 | 是 | 0 |
| 5 | 雷诺数 | 200 | 137 s | 46 / 8 / 54 | 46 | 否 | gen R46 `early_handoff_repair`（rev=4）；**Q22 粘滞 finding**（R42–R46 连续 5 次 patch 携两活动缺失码；R46 正常推进 `rev 3→4` 且 3 节已全写完；`reason`: unavailable） | 0 轮 | 5 轮：gen R42–R45（三缺失码）；gen R46（两活动缺失码） | 0 | 952,983 | 3 / 5 | 是 | 0 |
| 6 | 递归调用 | 200 | 108 s | 9 / 14 / 23 | 9 | 否 | gen R9 `early_handoff_repair`（rev=2）；**Q22 粘滞 finding**（R5–R9 连续 5 次 patch 携三缺失码；rev 仅冻结 2 轮；`reason`: unavailable） | 0 轮 | 13 轮：gen R5–R9（三缺失码）；rep R2–R9（三缺失码） | 0 | 483,562 | 4 / 7 | 是 | 0 |
| 7 | 边界层 | 200 | 58 s | 7 / 7 / 14 | 7 | 否 | gen R7 `early_handoff_repair`（rev=3）；**Q22 粘滞 finding**（R3–R7 连续 5 次 patch 携三缺失码；rev 仅冻结 2 轮；`reason`: unavailable） | 0 轮 | 7 轮：gen R3–R7（三缺失码）；rep R2–R3（三缺失码） | 0 | 154,053 | 5 / 4 | 是 | 0 |

注：7 轮全程 `resumed = false`，均无 `max_rounds` 退出，均无 `round_feedback` / `stream_error`，`trigger-body.json` 全部返回完整已发布课时 JSON（HTTP 200），只读 DB 复核全部 `content_generated = 1`。

## 验收判定（对照 Q19）

**判定：PASS**

- **发布率**：`7 / 7` 全部发布（`content_generated = 1`，HTTP 200，每轮 3–6 节、4–7 题）。
- **50 轮上限触发次数**：`0 / 7`（最大 generate 轮次为 Run 5 的 46，其余 6 轮为 7–11；`resumed = false`，无任何 `max_rounds` 退出）。
- **scope 假阳性死磕**：`0 / 7`（仅 Run 2 在 repair R4–R7 出现 `scope_boundary_hit`，4 轮内自愈清零，未挡 `ls_audit` 亦未进入死循环；`activity_scope_boundary_hit` 7 轮全为 0）。
- **附加保留意见（不推翻 Q19 PASS，须记入后续跟进）**：Q22 粘滞 finding 熔断器在 6/7 轮的正常分节写作中途误触发（把「尚未写题/尚有未写节」的构建期完整性 danger 当作粘滞缺陷，强制每门 ≥4 节的课在第 5 次 patch 后切入 repair 环），详见下方异常项 1。

## 与三份基线的对照

| 样本 / 臂 | 节点 | 结果 | 墙钟 | 轮数（gen / rep / 合计） | 撞 50 轮上限 / resume | scope 命中 | 累计输入字符 | 坏 SSE |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **before Run 1**（干净基线） | 边界层 | 干净过闸 | 75 s | 20 / 0 / 20 | 否 / 否 | 0 | 436,041 | 0 |
| **before Run 2**（死磕基线） | 边界层 | 撞满 50 轮 → retry 3 轮 → repair 12 轮 | **306 s** | 50+3 / 12 / **65** | **是 / 是** | 49 trace 行（R24 audit 1×） | **2,942,441** | 0 |
| **after-d1d4 Run 1**（早期读数） | 边界层 | 干净过闸 | 60 s | 16 / 0 / 16 | 否 / 否 | 0 | 284,321 | 1 |
| **after-r2 边界层 ×3（Run 1/4/7 均值）** | 边界层 | 3/3 发布（均经 Q22 早移交→repair 发布） | **66.3 s**（58–77 s） | 7.7 / 8.7 / **16.3**（14–18） | **0/3 / 否** | **0** | **196,810**（154K–225K） | **0** |
| **after-r2 雷诺数 ×2（Run 2/5）** | 雷诺数 | 2/2 发布（Run 2 rev 停滞移交；Run 5 Q22 移交） | 103 s / 137 s | 11+14=25 / 46+8=54 | **0/2 / 否** | Run 2: 4 patch 轮自愈；Run 5: 0 | 379,646 / 952,983 | **0** |
| **after-r2 递归调用 ×2（Run 3/6）** | 递归调用 | 2/2 发布（均经 Q22 早移交→repair 发布） | 69 s / 108 s | 11+9=20 / 9+14=23 | **0/2 / 否** | **0** | 242,636 / 483,562 | **0** |
| **after-r2 全 7 轮汇总** | 3 节点 × 7 | **7/7 发布** | 均值 88.0 s（中位 77 s） | 均值 24.4（中位 20，合计 171） | **0/7 / 否** | 1 轮 4 次 patch 命中并自愈 | 均值 378,465（合计 2,649,258） | **0** |

对照要点：
- 同节点《边界层》上，after-r2 三轮全部在 58–77 s / 14–18 轮 / 154K–225K 输入字符完成，彻底消除 before Run 2 的 306 s / 65 轮 / 2.94M 死磕；输入字符甚至低于 after-d1d4（284K）与 before Run 1（436K），部分原因系早移交在写活动前清空了上下文窗口。
- 此前在旧提取逻辑下必然产出裸词（《雷诺数》裸 `层流`、《递归调用》裸 `递归`）的两个新验收节点，本次 4 轮全部发布、零撞上限。

## Q21 / Q22 实机核查与异常发现

### 1. 重大异常：Q22 粘滞 finding 熔断器在 6/7 轮的正常构建期误触发（设计缺陷）

- **现象**：除 Run 2 因 R9 幂等跳过导致 `revision-stall` 先于 Q22 在 R11 抢跑外，其余 **6 轮（Run 1、3、4、5、6、7）全部在 generate 环第 5 次收到 `LessonPatchReport` 时立即触发 `agent_loop_end(exit="early_handoff_repair")`**，即使当轮零报错、revision 正常递增、完全不存在死磕。
  - 最清晰实证是 **Run 4（边界层）**：R3 `ls_set_section_manifest`（`rev 0→1`）→ R4 s1（`1→2`）→ R7 s2（`2→3`）→ R8 s3（`3→4`）→ R9 s4（`4→5`，4 节全部写完、`section_body_missing` 已消失，全程 0 工具错误），R9 落库后即被 Q22 强切入 repair 环。
  - **Run 3（递归调用）R11**（`rev 3→4`，0 工具错误）与 **Run 5（雷诺数）R46**（`rev 3→4`，3 节全部写完）同理。
- **根因**：`LoopContext::record_patch_report` 无差别追踪所有 `severity == "danger"` 的 finding，包含草稿尚未写完前必然存在的**构建期完整性 danger**：`activities_too_few`（`section_key=""`）、`objective_activities_too_few`（`section_key=""`）与未写节的 `section_body_missing`。按分节契约，模型总是先 `ls_set_section_manifest`（第 1 次 patch），再逐节 `ls_set_section_body`（第 2–5+ 次 patch），全部写完正文后才调 `ls_patch_activities`；因此任何 ≥4 节（或出现 1 次视觉拒收的 3 节）课时，在触及活动工具之前必然连续 5 次收到相同的 `activities_too_few` / `objective_activities_too_few`，数学上必然在构建中途触发 Q22。
- **为何仍全部 PASS**：`early_handoff_repair` 保留存活草稿并把上下文重置为干净短对话（例如 Run 4 输入字符从 21,682 骤降至 3,897），repair 环顺畅补齐剩余节与活动并过闸发布。客观上起到了「中途换气压缩上下文」的意外副作用，但与 Q22 原本「只对内容/质量类粘滞缺陷熔断」的意图不符；建议后续将构建期完整性码（`activities_too_few`、`objective_activities_too_few`、`section_body_missing` 等）排除出粘滞计数，或仅在至少完成一次活动写入 / 审计后启用。

### 2. Q21 豁免词表实机命中实证（Run 5 直接豁免真排除词）

- **Run 5（雷诺数）s2 正文**（verbatim）：
  > `- **边界**：具体失稳阈值、转捩判据、风洞到飞行的相似换算都不在本节点内；$\mathrm{Re}$ 后面要与等熵关系式、压强系数定义配合，才能把干扰区的压强与热流量出来。`
  - 《雷诺数》`scope` 含「不教转捩判据」，提取出整词排除项 `转捩判据`。该子句（顿号不是子句界）中没有任何旧版 `BOUNDARY_MARKERS` ∪ `MENTION_NEGATIONS_EXTRA` 否定词（旧表仅有 `不在本课`/`不在本点`/`不在范围`，无 `不在本节`），**唯一命中的否定词是 Q21 新增的 `不在本节`（匹配「不在本节点内」）**。该句以 0 scope findings 通过发布——构成 Q21 实机生效的直接证据。
- **Run 2（雷诺数）s1 正文**同样自然写出 Q21 措辞「层流与湍流的具体判别数值**不在本节点**展开」（因用词为「数值」非「阈值」未碰排除整词，但印证模型高频使用「不在本节」族句式）。
- 其余 5 轮中，Run 1（1 处）、Run 2（另 2 处）、Run 3（1 处）、Run 4（2 处）、Run 7（2 处）均用既有的 `不展开`/`不教` 写出了诚实边界句并通过（例如 Run 4 s1/s3 点名「边界层厚度的定量定义、层流与湍流之分、分离与逆压梯度」全数合法豁免）；仅 Run 6 未写边界句。

### 3. Q1 限定语分布与跨词界回归实证

- **Run 7（边界层）s1 正文**两次出现导致 before Run 2 死磕 50 轮的同款跨词界子串 `层流体`（verbatim）：
  - `墙面附近的空气被壁面「拖住」了——壁面对流体施加黏性力，把贴壁那层流体的速度压下来。`
  - `把这一观察升级为**边界层概念**（旧称：边界层）：贴着壁面的一层流体几乎不动，离开壁面一小段距离后速度才接近于外流。`
  - 两者均零命中、未触闸。
- **Run 3 / Run 6（递归调用）**：发布面出现裸 `递归` 分别 **26 次**（标题 2 / 正文 21 / 题干 3）与 **15 次**（标题 2 / 正文 9 / 题干 4），零命中——验证「不教递归与循环的效率对比」经尾限定语分布后不再产出裸 `递归`。
- **Run 4（边界层）多选题选项**：出现「它的厚度远小于物体特征长度，是一层薄层」，裸 `厚度` 在零豁免题面正常通过（排除面为「边界层厚度的定量定义」）。

### 4. Run 2 `scope_boundary_hit` 现场自愈（4 轮清零）

- Run 2 在 repair R4–R7 的 `patch_danger_codes` 中连续 4 轮报告 `scope_boundary_hit`（工具为 `ls_set_section_body` ×2 及 R7 `ls_set_section_manifest` + `ls_set_section_body`），至 repair R8 清零，此后 R12 `ls_audit` 零 findings 一次通过。
- 注：因 `--log-level info` 的 `server.log` 与 `rounds.jsonl` 均不落盘 finding 文本，本次触发的「…：「excerpt」」逐字摘录为 `unavailable`。

### 5. Run 5 异常：`verify_math` 连续空转 38 轮（非 scope 问题）

- Run 5（雷诺数）在调用 `ls_set_section_manifest` 之前，generate R3–R40 连续调用 `verify_math` **38 轮**（仅 R4 有 1 次缺 `kind` 字段报错，R5–R40 均成功返回），将 `max_generate_round` 推至 **46**、累计输入字符推至 **952,983**。
- 因 `revision` 尚为 `0`（`ac3` 停滞检测要求 `revision_before > 0` 且有摩擦），`revision-stall` 全程未介入；最终恰由 R42–R46 的 5 次 patch 触发 Q22 在 R46（距 50 轮上限仅差 4 轮）移交 repair 并 8 轮发布。此为独立的算术验证循环收敛问题，与 scope 闸门无关，建议另票观察。

### 6. 其余观测与可观测性缺口

- **可观测性缺口**：`lesson_content_loop.rs` 的 `emit_round_trace` 在写 `agent_loop_end(exit="early_handoff_repair")` 时丢弃了 `loop_core` 传入的 `reason` 字段，导致离线分析无法直接读取「revision 停滞 vs 粘滞 finding（点名 kind+section+阈值 5）」原文，需靠回溯前 3–5 轮推演。建议在 `emit_round_trace` 补写 `reason` 字段（仅结构化/定长判据码或原因串）。
- **主要非 scope 工具摩擦**：7 轮中有 6 轮（Run 1/2/3/4/6/7）出现 `planned visual 「表格」/「示意图」 is not delivered` 拒收（合计 17 次工具错误轮中的 14 轮与此相关），是当前除 Run 5 `verify_math` 外最常见的非 scope 摩擦源。
- **Provider 稳定性**：7 轮共 171 次 LLM 调用中，provider 坏 JSON / `failed-provider-sse` 均为 **0**，`server.log` 除快照继承的 1 条 `learning_growth_batches` 孤儿 WARN 外零新增 WARN/ERROR。

## 成本口径

- **触发次数**：7 次真实课时生成（0 冒烟、0 重跑）。
- **LLM 总轮数**：**171 轮**（`rounds.jsonl` 统计 171 轮，`learning-tasks.jsonl` `llm_calls` 合计 171，逐轮完全对齐）。
- **累计墙钟**：**616 s**（`learning-tasks.jsonl` `elapsed_ms` 合计 `615,386 ms`）。
- **累计字符**：输入 **2,649,258** 字符（与 `learning-tasks.jsonl` `input_chars` 合计逐字一致），输出 **118,927** 字符。

## 取证附件路径（临时目录，不在仓库）

- 冻结二进制：`C:\Users\test\AppData\Local\Temp\ac-live-probe\bin\nomicore-after-r2.exe`
- 编排与分析脚本：`C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\scripts\`（`run-one-lesson.sh`、`reset-flag-lesson.mjs`、`check-migration.mjs`、`dump-published-lesson.mjs`、`analyze-run.mjs`）
- 7 轮完整现场（每轮含 `orchestrator.log`、`server.log`、`trigger.json`、`trigger-body.json`、`rounds.jsonl`、`rounds-sources.txt`、`learning-tasks.jsonl`、`published.json`、`analysis.json`、`analysis.txt`、`failed-sse.txt`、`snap/`；Run 1 另含 `migration-check.json`）：
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-1\`（边界层，2026-12-03）
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-2\`（雷诺数，2026-12-04）
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-3\`（递归调用，2026-12-04）
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-4\`（边界层，2026-12-04）
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-5\`（雷诺数，2026-12-04）
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-6\`（递归调用，2026-12-04）
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final\run-7\`（边界层，2026-12-04）
