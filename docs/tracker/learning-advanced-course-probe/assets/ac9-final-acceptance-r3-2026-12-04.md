# ac9 最终验收实机报告 · r3 重跑（Q22 修订后）——7 轮跨学科串行验收（2026-12-04）

第一轮最终验收（[ac9-final-acceptance-2026-12-03.md](ac9-final-acceptance-2026-12-03.md)，after-r2 二进制）确认 Q19 PASS，但暴露两项遗留：Q22 粘滞 finding 熔断器在 6/7 轮把「草稿未写完」的构建期完整性 danger（`section_body_missing` / `activities_too_few` / `objective_activities_too_few`）误当作粘滞缺陷强制移交修复环；Run 5 出现 38 轮 `verify_math` 连续空转（另立 ac12，仅观察）。据此落地 Q22 修订（`GENERATE_STICKY_FINDING_KINDS` 白名单只认 `scope_boundary_hit` / `activity_scope_boundary_hit`；`agent_loop_end` 行补落 `reason`）并重建二进制后，本报告以同一编排、同一交错顺序、同一验收判据重跑 7 轮。

## 取证方法

- **冻结二进制**：`C:\Users\test\AppData\Local\Temp\ac-live-probe\bin\nomicore-after-r3.exe`
  - 文件大小：`268,965,376` 字节（与任务书给定值逐字一致）；修改时间（mtime）：`2026-12-04 01:15:03 +0800`（`stat` 实测；任务书标注构建 01:14，为编译产物落盘时间差）。
  - 静态核验（`grep -a -c`）：`patch 报告原样复现` = 1（粘滞移交理由串）、`轮无进度` = 1（revision 停滞理由串）、`不在本节` = 1（Q21 词表）、`learning course declarations` = 1（迁移 073 描述）。源树核验：`lesson_content_loop.rs` 第 1011 行 `GENERATE_STICKY_FINDING_KINDS = ["scope_boundary_hit", "activity_scope_boundary_hit"]`，第 1517 行 `agent_loop_end` 行落 `reason` 字段。全程仅使用该单一冻结二进制，无重编、无回退、失败不重跑。
- **隔离快照与幂等复位**：每轮从只读活库（`%LOCALAPPDATA%/Flowy/Nomi-dev`，全程零写入）经 `snap.sh`（`bun:sqlite` 只读 `VACUUM INTO` + 拷贝 `encryption_key`/`config.yaml`/`storage-generation` + 重写 3 份工作根绑定）克隆全新目录 `%LOCALAPPDATA%/Temp/ac-live-probe/ac9-final-r3/run-<N>/snap`；启动前用 `reset-flag-lesson.mjs` 将目标节点 `content_generated` 置 0（Run 1 / Run 4 / Run 7 的《边界层》为 1→0，旧节旧题由发布整表替换；《雷诺数》《递归调用》原即为 0）。
- **串行编排**：完整复用第一轮验收的编排脚本（拷贝至 `ac9-final-r3/scripts/`，仅给 `analyze-run.mjs` 增加「首写轮」与「verify_math 连续段」两个离线统计列）。统一端口 `3981`，严格单进程单生成：启动前验证无 `nomicore` 存活 → `--data-dir`/`--work-dir` = 快照、`--local` 启动 → `port.json` + `GET /api/learning/lessons/<id>` 返回 200 即就绪 → `POST /api/learning/lessons/<id>/generate?wait=true`（`provider_id = 0190f5fe-7c00-7a00-8000-000000000201`，`model = AIPC-deepseek-v4.1-flash`，`--max-time 1500`）→ `taskkill //F //PID <winpid> //T` → **每轮结束后 `tasklist` 复核无 `nomicore-after-r3.exe` 残留（7/7 verified）** → 收集 `observation/learning-live/2026-12-04/lesson-rounds.jsonl`（7 轮全部落在同一日期目录，无跨日切分）、`learning-tasks.jsonl`、`failed-provider-sse` 与只读发布快照。7 个编排器退出码全部为 0。
- **交错顺序（7 轮，与第一轮验收一致）**：Run 1 边界层（`01a23994-5284-7a10-9a33-ce71829b8fa2`）→ Run 2 雷诺数（`01a23994-5288-7323-8872-6682d76539fd`）→ Run 3 递归调用（`01a1e3b1-082e-74f0-bc91-611341b88946`）→ Run 4 边界层 → Run 5 雷诺数 → Run 6 递归调用 → Run 7 边界层。
- **Step 0 迁移 073 核查（Run 1 服务就绪后只读 `bun:sqlite` 校验，`ok = true`）**：`learning_courses` 23 列含 `learner_basis` 与 `proficiency_statement`；`_sqlx_migrations` 最新行 `version = 73`（`"learning course declarations"`，快照内安装于 `2026-12-03 17:25:10`，`success = 1`），次新行 `version = 72`（`"learning concept orphan retire backfill"`，同秒安装成功）。
- **轮次日志**：126 条轮次行全部携带 `patch_danger_codes`；`agent_loop_end` 行 **2/2 携带非空 `reason` 逐字串**（第一轮的可观测性缺口已闭合；7 轮中仅 2 轮产生移交，其余 5 轮自然 finish 无该行）。

## 逐轮结果总表

说明：「移交 reason」列为 `rounds.jsonl` 中 `agent_loop_end` 行 `reason` 字段的逐字原文（r3 起可直接读取，无需回溯推演）。「verify 连续段」指轮次日志中最长的「该轮唯一工具为 `verify_math`」连续段（ac12 观察面，不干预）。「首写轮」为首轮携带 patch 工具（`ls_set_section_manifest` / `ls_set_section_body` / `ls_set_document` / `ls_patch_activities`）的轮次。

| Run | 节点 | HTTP | 墙钟 | 轮数（gen / rep / 合计） | 最大 gen 轮 | 撞 50 轮上限 | 移交与 reason（逐字） | `audit_danger_codes` 非空轮 | `patch_danger_codes` 非空轮（轮次与码） | scope 命中 | verify 连续段 | 首写轮 | 输入字符 | 节 / 题 | 已发布 | 坏 SSE |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 边界层 | 200 | 53 s | 17 / 0 / 17 | 17 | 否 | **无移交**（自然 finish；6 次 patch 携缺失项 danger 未触发任何熔断） | 0 轮 | 6 轮：gen R3–R6、R8（三缺失码）、R9（两活动缺失码，`section_body_missing` 已消失） | 0 | 1（gen R7） | R3 | 318,404 | 4 / 5 | 是 | 0 |
| 2 | 雷诺数 | 200 | 55 s | 5 / 11 / 16 | 5 | 否 | gen R5 `early_handoff_repair`（rev=1）；**revision 停滞**。reason 逐字：`生成循环连续 3 轮无进度（revision 未推进且命中审计/跳过/拒绝），提前转入干净上下文修复循环` | 0 轮 | 6 轮：gen R2（三缺失码）；rep R4/R5（三缺失码）、**R6（三缺失码 + `scope_boundary_hit`）**、R7（三缺失码，scope 已清）、R8（两活动缺失码） | **1**（rep R6，patch 面，1 轮自愈） | 3（gen R3–R5，manifest 前仅 `verify_math`，R4 有 1 次缺 `kind` 报错） | R2 | 197,487 | 5 / 4 | 是 | 0 |
| 3 | 递归调用 | 200 | 71 s | 10 / 12 / 22 | 10 | 否 | gen R10 `early_handoff_repair`（rev=2）；**revision 停滞**。reason 逐字：同上（与 Run 2 完全一致） | 1 轮：rep R2（`ls_audit`：`section_body_missing`×4、`activities_too_few`、`objective_activities_too_few`） | 10 轮：gen R5–R9（三缺失码，R5–R9 连续 5 次）；rep R4–R7（三缺失码）、R8（三缺失码 + `activity_shape_invalid`） | 0 | 1（gen R4） | R5 | 325,852 | 5 / 4 | 是 | 0 |
| 4 | 边界层 | 200 | 84 s | 25 / 0 / 25 | 25 | 否 | **无移交**（自然 finish；R4–R9 连续 6 次 patch 携缺失项 danger 未触发任何熔断，6 节全部写完后 R11–R25 完成活动与过闸） | 0 轮 | 7 轮：gen R4–R9（三缺失码）、R11（两活动缺失码） | 0 | 0 | R4 | 713,968 | 6 / 5 | 是 | 0 |
| 5 | 雷诺数 | 200 | 52 s | 17 / 0 / 17 | 17 | 否 | **无移交**（自然 finish） | 0 轮 | 5 轮：gen R2、R4、R5、R8（三缺失码）、R9（两活动缺失码） | 0 | 1（gen R3） | R2 | 298,894 | 4 / 5 | 是 | 0 |
| 6 | 递归调用 | 200 | 69 s | 18 / 0 / 18 | 18 | 否 | **无移交**（自然 finish；R4–R12 连续 9 次 patch 携缺失项 danger 未触发任何熔断） | 0 轮 | 9 轮：gen R4–R6（三缺失码）、**R7/R8（三缺失码 + `scope_boundary_hit`）**、R9–R11（三缺失码，scope 已清）、R12（两活动缺失码） | **2**（gen R7、R8，patch 面，2 轮自愈） | 1（gen R3） | R4 | 398,024 | 5 / 10 | 是 | 0 |
| 7 | 边界层 | 200 | 38 s | 11 / 0 / 11 | 11 | 否 | **无移交**（自然 finish） | 0 轮 | 5 轮：gen R3–R6（三缺失码）、R7（两活动缺失码） | 0 | 0 | R3 | 166,549 | 4 / 5 | 是 | 0 |

注：7 轮全程 `resumed = false`，无 `max_rounds` 退出，无 `round_feedback` / `stream_error`，`trigger-body.json` 全部返回完整已发布课时 JSON（HTTP 200），只读 DB 复核全部 `content_generated = 1`。逐轮工具错误轮合计 11（Run 1×1、Run 2×3、Run 3×5、Run 4×0、Run 5×1、Run 6×1、Run 7×0），内容全部为既有摩擦：`planned visual 「表格/示意图/流程图」 is not delivered` 拒收（7 次）、`verify_math` claims 缺 `kind`（1 次）、`ls_patch_activities` payload 变体错误（1 次）、mermaid 可视化块语法错（1 次）、`ls_audit` 打回未写完节（1 轮，Run 3 rep R2）。

## 验收判定（对照 Q19）

**判定：PASS**

- **发布率**：`7 / 7` 全部发布（`content_generated = 1`，HTTP 200，每轮 4–6 节、4–10 题）。
- **50 轮上限触发次数**：`0 / 7`（最大 generate 轮次为 Run 4 的 25；`resumed = false`，无任何 `max_rounds` 退出）。
- **scope 假阳性死磕**：`0 / 7`。7 轮共 3 次 `scope_boundary_hit`（Run 2 rep R6 一次；Run 6 gen R7/R8 两次），全部在 **1–2 个 patch 报告内自愈清零**，未挡 `ls_audit`（audit 面 7 轮 scope 码恒为 0）、未触发粘滞移交、未进入死循环；`activity_scope_boundary_hit` 7 轮全为 0。
- **Q22 修订的验收性核查（本重跑的主目的）**：
  - **构建期完整性 danger 不再触发粘滞移交**：7 轮中 5 轮（Run 1/4/5/6/7）的分节增量写作全部越过「第 5 次 patch 报告」继续推进并自然 finish，0 次移交。Run 4（R4–R9 连续 6 次）、Run 6（R4–R12 连续 9 次）为最重荷载样本；对照 r2 臂，同形态在 6/7 轮必然于第 5 次 patch 后强制移交。
  - **白名单仍对 scope 命中计数**：Run 6 gen R7/R8 连续 2 次 `scope_boundary_hit` 被照常记录并在观测面可见（未达阈值 5，模型 2 轮自愈）；粘滞通道本身 7 轮 0 次触发。
  - **`agent_loop_end` 行 `reason` 逐字可得**：2 次移交均为 revision 停滞判据（生成循环连续 3 轮无进度），reason 原文见总表；7 轮中粘滞 finding 类移交 **0 次**、上限类 **0 次**、finish 类 5 次。

## 与第一轮验收（after-r2）的对照

### 移交对比（核心验收点）

| 项 | after-r2（第一轮验收） | after-r3（本轮） |
| --- | --- | --- |
| 产生移交的轮数 | **7 / 7**（每轮 1 次 `early_handoff_repair`） | **2 / 7**（Run 2、Run 3 各 1 次） |
| 粘滞 finding 类移交（缺失项/未写完） | **6 次**（Run 1/3/4/5/6/7，`reason` 不可得，靠回溯推演） | **0 次** |
| revision 停滞类移交 | 1 次（Run 2，R9 幂等跳过 + R10–R11 视觉拒收） | 2 次（Run 2 gen R5：R3–R5 连续 3 轮 `verify_math` 空转 + 1 次载荷错误；Run 3 gen R10：R8/R9 视觉拒收 + R10 幂等检查） |
| `reason` 字段 | 7 行全部缺失（`unavailable`） | 2/2 非空、逐字落盘 |
| 直接 A/B 实证 | — | Run 3（r3）gen R5–R9 恰好连续 5 次 patch 报告原样携带同一组缺失码——按 r2 规则必在 R9 粘滞移交；r3 白名单忽略之，R10 由停滞判据接管，属合法止损。Run 4 / Run 6 的 6 / 9 连续缺失码 patch 同理不再中断。 |

### 总量对比

| 口径 | after-r2 | after-r3 | 变化 |
| --- | --- | --- | --- |
| 发布 | 7 / 7 | 7 / 7 | 持平 |
| 撞 50 轮上限 | 0 / 7 | 0 / 7 | 持平 |
| LLM 总轮数（gen + rep） | 171（100 + 71） | **126（103 + 23）** | −26% |
| 累计墙钟 | 616 s | **422 s**（`elapsed_ms` 合计 421,139） | −31% |
| 累计输入字符 | 2,649,258 | **2,419,178** | −8.7% |
| 累计输出字符 | 118,927 | 90,505 | −24% |
| verify_math 最长连续段 | **38**（Run 5，gen R3–R40，manifest 前，rev=0） | **3**（Run 2，gen R3–R5，manifest 前，rev=1） | ac12 形态大幅收敛，未消失 |
| scope 命中 | 4（Run 2 rep R4–R7，4 轮自愈） | 3（Run 2×1 + Run 6×2，均 ≤2 轮自愈） | 持平量级 |
| 工具错误轮 | 17 | 11 | −35% |
| 坏 SSE / 新增 WARN·ERROR | 0 / 0 | 0 / 0 | 持平 |

### 分节点对比

| 节点 | after-r2（3 或 2 轮） | after-r3（3 或 2 轮） |
| --- | --- | --- |
| 边界层 ×3 | 18 / 17 / 14 轮（gen 7/9/7 + 移交后 rep 11/8/7），77 / 64 / 58 s，输入 224,733 / 211,645 / 154,053，**3/3 移交** | 17 / 25 / 11 轮（**全部纯 generate，0 rep**），53 / 84 / 38 s，输入 318,404 / 713,968 / 166,549，**0/3 移交** |
| 雷诺数 ×2 | 25 / 54 轮，103 / 137 s，输入 379,646 / 952,983，2/2 移交（停滞 / 粘滞） | 16 / 17 轮，55 / 52 s，输入 197,487 / 298,894，**1/2 移交**（停滞 / 无移交） |
| 递归调用 ×2 | 20 / 23 轮，69 / 108 s，输入 242,636 / 483,562，2/2 移交（均粘滞） | 22 / 18 轮，71 / 69 s，输入 325,852 / 398,024，**1/2 移交**（停滞 / 无移交） |

解读：r2 臂的「边界层输入字符低于历史基线」主要得益于移交在写活动前清空上下文窗口这一**意外副作用**（第一轮验收异常项 1 已点名）。r3 臂移除误触发后，单上下文一贯到底（Run 4 一口气写 6 节 + 活动，713,968 字符、84 s、25 轮，为 7 轮中最大单轮开销，但仍远低于 before 臂死磕的 65 轮 / 2.94M / 306 s）；其余各轮输入字符普遍低于 r2 同节点。总量上 r3 以更少的轮数与墙钟完成同等发布，属于把「中途换气」还原为「一次写完」后的自然代价再分布。

## Q21 / Q22 实机核查

### 1. Q21 豁免词表：本轮 0 次新词表句式，9 处既有边界句全部通过

- 7 份发布课时正文逐行扫描 + 对 `published.json` 原文 `grep` 复核：六项新词表（`不在本节` / `不讨论` / `不定义` / `不作区分` / `不区分` / `不分`）**0 次出现**（r2 臂的《雷诺数》两轮曾自然写出「不在本节点（内）展开」句式；本轮模型改用既有词表，属措辞随机性，非回归）。
- 既有词表边界句共 9 处（Run 1×1、Run 2×1、Run 3×1、Run 4×2、Run 5×1、Run 6×2、Run 7×1），全部以 **0 scope findings** 通过发布。代表性 verbatim：
  - Run 4 s5：`本节点不展开边界层厚度的定量定义、层流与湍流的判别，也不涉及分离与逆压梯度。`
  - Run 5 s3：`本节点不给出层流与湍流的判别阈值，不教转捩判据，也不做风洞到飞行工况的相似换算。`
  - Run 7 s3：`本节点不展开边界层厚度的定量定义、层流与湍流之分，也不涉及分离与逆压梯度。`
- 因本轮无新词表句式出现，不存在「新词表句被 scope finding 打回」的样本；Q21 机制本身由单测钉死（`ac9_q21_body_face_negation_lexicon_exempts_boundary_restatements`），实机面维持「诚实边界句零惩罚」结论。

### 2. scope 命中现场（3 次，均自愈；finding 文本仍不可得）

- Run 2 rep R6（patch 面 `ls_set_section_body`×2）1 次；Run 6 gen R7/R8（patch 面 `ls_set_section_body`）2 次。三次均未进入第 2 个连续 patch 报告（Run 6）或第 2 个报告即消失（Run 2），模型在 1–2 轮内自行修正。
- 「…：「excerpt」」逐字摘录继续为 `unavailable`：`--log-level info` 的 `server.log` 与 `rounds.jsonl` 均不落盘 finding 文本（与 r2 臂相同的可观测性缺口，属遗留，不在本票范围）。

### 3. Q22 修订的实机行为（与 r2 异常项 1 逐条对账）

- r2 异常项 1（6/7 误触发）在本轮 **7 轮全部消失**；r2 中「每门 ≥4 节的课必然在第 5 次 patch 后切入 repair」的数学必然性不再成立。
- 粘滞通道未被「矫枉过正」：scope 类命中照常进入粘滞计数与观测面（Run 6 gen R7/R8 可见），只是本轮样本未达 5 次阈值。
- revision 停滞判据独立工作正常：Run 2 与 Run 3 的移交均为该判据触发，且第一次在实机上留下逐字 `reason`。

## ac12 观察（不干预，仅记录）

- **verify_math 连续段逐轮**：Run 1 = 1（gen R7）、Run 2 = **3**（gen R3–R5）、Run 3 = 1（gen R4）、Run 4 = 0、Run 5 = 1（gen R3）、Run 6 = 1（gen R3）、Run 7 = 0；`verify_math` 总调用数 1 / 4 / 2 / 0 / 1 / 2 / 0。
- r2 Run 5 的 38 轮 pre-manifest 空转在本轮 7 轮中**无一复现**（Run 5 本轮 verify 仅 1 次调用、17 轮完成）。
- 残余的最小样本：Run 2 在 `ls_set_section_manifest`（R2）之后、首个正文 patch 之前，gen R3–R5 连续 3 轮仅调 `verify_math`（rev 冻结在 1，R4 有 1 次 claims 缺 `kind` 的载荷错误），最终由 revision 停滞判据在 R5 移交止损。与 r2 的 38 轮相比收敛 1 个量级，形态未根除——ac12 继续保留观察。
- **首写轮**（首个 patch 工具出现的轮次）：R3 / R2 / R5 / R4 / R2 / R4 / R3；7 轮全部在 R5 之前落 manifest，无「先空转后动笔」的长前置。

## 异常与观察汇总

1. **Run 4（边界层）单上下文 25 轮 / 713,968 字符 / 84 s**：r3 臂最大单轮开销。属 Q22 修订的直接后果——不再中途移交清空上下文，6 节 + 活动一贯到底。无死磕形态（revision 每次写入均推进，零工具错误），发布干净；仅作为成本分布变化记录。
2. **《雷诺数》Run 2 的 verify 段**：3 轮 pre-manifest `verify_math` 空转（见上节），由停滞判据在 5 轮处止损。若该形态增长到 ≥8 轮，将重新逼近 r2 Run 5 的病态（彼时 rev=0 使停滞判据失明，本轮 rev=1 所以能拦）——ac12 跟踪时注意「rev=0 时停滞判据不可用」这一盲区仍在。
3. **可观测性缺口闭合确认**：`agent_loop_end` 行 `reason` 逐字落盘（2/2）。r2 报告异常项 6 的整改要求已兑现。
4. **finding 文本缺口未变**：scope 命中的句段摘录依旧不落盘（3 次命中全部 `unavailable`），归 ac9 遗留观测面，不在本轮判定内。
5. **Provider 稳定性**：126 次 LLM 调用，provider 坏 JSON / `failed-provider-sse` 为 **0**；`server.log` 除快照继承的 1 条 `learning_growth_batches` 孤儿 WARN（启动时刻，先于生成）外零新增 WARN/ERROR。
6. **裸词回归面**：《递归调用》发布面裸 `递归` Run 3 = 45 次（标题 5 / 正文 32 / 题干 8）、Run 6 = 21 次（标题 2 / 正文 14 / 题干 4 / 选项 1），`scope_boundary_hit` 零命中（Run 6 的 2 次命中出现在写作中段、已自愈）；《边界层》跨词界子串 `层流体` 7 轮 0 次；「层流 / 湍流 / 厚度 / 分离 / 逆压梯度」等排除近邻在发布面照常出现且零命中——Q1 限定语分布继续生效。

## 成本口径

- **触发次数**：7 次真实课时生成（0 冒烟、0 重跑、0 失败重试）。
- **LLM 总轮数**：**126 轮**（`rounds.jsonl` 统计 126 轮，`learning-tasks.jsonl` `llm_calls` 合计 126，逐轮对齐；其中 generate 103、repair 23）。
- **累计墙钟**：**422 s**（trigger 逐轮 53+55+71+84+52+69+38；`learning-tasks.jsonl` `elapsed_ms` 合计 `421,139 ms`）。
- **累计字符**：输入 **2,419,178**、输出 **90,505**（与 `learning-tasks.jsonl` 逐字一致）。

## 取证附件路径（临时目录，不在仓库）

- 冻结二进制：`C:\Users\test\AppData\Local\Temp\ac-live-probe\bin\nomicore-after-r3.exe`
- 编排与分析脚本（复用自 ac9-final，`analyze-run.mjs` 增列）：`C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final-r3\scripts\`（`run-one-lesson.sh`、`reset-flag-lesson.mjs`、`check-migration.mjs`、`dump-published-lesson.mjs`、`analyze-run.mjs`）；批编排 `run-all-r3.sh`
- verify_math 普查输出：`C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final-r3\verify-spin-census.jsonl`（普查脚本 `%LOCALAPPDATA%/Temp/ac-live-probe/scripts/verify-spin-census.mjs`，r2 臂同脚本复核值亦已留存于第一轮报告）
- 7 轮完整现场（每轮含 `orchestrator.log`、`server.log`、`trigger.json`、`trigger-body.json`、`rounds.jsonl`、`rounds-sources.txt`、`learning-tasks.jsonl`、`published.json`、`analysis.json`、`analysis.txt`、`failed-sse.txt`、`snap/`；Run 1 另含 `migration-check.json`）：
  - `C:\Users\test\AppData\Local\Temp\ac-live-probe\ac9-final-r3\run-1\`（边界层）
  - `...\run-2\`（雷诺数）　`...\run-3\`（递归调用）　`...\run-4\`（边界层）
  - `...\run-5\`（雷诺数）　`...\run-6\`（递归调用）　`...\run-7\`（边界层）
