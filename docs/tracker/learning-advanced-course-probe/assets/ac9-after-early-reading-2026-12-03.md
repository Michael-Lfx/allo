# ac9 after 臂实机早期读数——修复后首轮（2026-12-03）

取证方法与 before 臂同构：隔离快照（`snap.sh` VACUUM INTO 只读拷贝）+ 冻结
release 二进制（`%LOCALAPPDATA%/Temp/ac-live-probe/bin/nomicore-after-d1d4.exe`，
只含 ac9 修复：关系型「A 与 B 之分」整串不拆、尾限定语分布、finding 附命中行
摘录；**无**捕获钩子，`NOMI_LEARNING_SCOPE_TRACE` 在其中是哑变量，本轮零
trace 文件属预期）+ `POST /generate?wait=true` 同步触发，端口 3973。目标节点、
provider/model 与 before 臂一致（`01a23994-5284-7a10-9a33-ce71829b8fa2`，
`AIPC-deepseek-v4.1-flash`）。快照内 `content_generated` 置 0 走幂等重生成。
本轮为**唯一一次**真实 LLM 课时生成（无凭据冒烟、无额外轮次）；LLM 调用总计
= 16，全部在 generate 环。编排器为 `run-one-arg.sh`（`run-one.sh` 的参数化
副本，二进制与输出根目录走参数，before 臂工件保持可复现）。

## 结论速览

| 指标 | after Run 1（端口 3973） | before Run 1（3971） | before Run 2（3972） |
| --- | --- | --- | --- |
| 结果 | **干净过闸**（R14 一次 audit 零 findings → R15 finish 发布） | 干净过闸 | **撞满 50 轮预算 → retry 段 → repair 段过闸** |
| 墙钟 | **60 s**（session_end 60,182 ms） | 75 s | 306 s |
| LLM 轮数 | **16**（15 round + 1 round_feedback，全 generate 环） | 20（全 generate） | 65（generate 50+3 + repair 12） |
| 累计输入字符 | **284,321**（输出 10,143） | 436,041 | 2,942,441 |
| 50 轮上限 / early handoff / resume | 未触 / 未触发 / 否 | 未触 / 否 | 触满 / 是（rev 冻结 3 轮熔断）/ 是 |
| scope 命中（danger 码 ∪ 工具拒绝） | **0 次**（16 轮 `audit_danger_codes` 全空；唯一一次 tool error 是 provider 坏 JSON，非闸门） | 0 次 | generate R24 一次 `ls_audit` 1×`scope_boundary_hit`；`activity_scope_boundary_hit` 零 |
| 修复前死磕源（裸 `层流`）抽取形态 | 整串 `层流与湍流之分`，不产裸词（与单测 `ac9_boundary_layer_scope_*` 断言一致） | 裸 `层流` 在列 | 同左 |
| 摩擦事件 | 1（provider 坏 JSON ×1，下轮自愈） | 2（工具拒绝） | 7（全为工具拒绝，坏 JSON 0） |

**一句话读数：死磕链路（裸 `层流` → 跨词界假阳性 → 50 轮盲改）在修复后首轮
没有再现；本轮闸门一次也没有开火，60 s 干净发布，且发布面首次把层流/湍流/
厚度「点名在边界句里」而不是整体回避。**

## 逐轮时间线（单 generate 环，16 轮）

```
R01        ls_start + search_concepts（draft 立）
R02–R03    search_concepts ×3
R04        ls_set_section_manifest（rev 0→1；manifest 定 4 节：s1 概念 / s2 例题 / s3 小结 / s4 练习）
R05–R08    ls_set_section_body ×4（s1–s4 正文落库，rev 1→5；零打回）
R09        ls_patch_activities（rev 5→9）
R10  ★     provider 坏 JSON：ls_patch_activities 参数 "trailing characters"（stop=error，
           feedbacks_used=1，rev 冻结 9→9；原始 SSE 已持久化到快照 diagnostics/）
R11        ls_patch_activities（rev 9→11，重试自愈）
R12        ls_inspect
R13        ls_patch_activities（rev 11→14）
R14        ls_audit —— **零 findings**，`audit_danger_codes=[]`
R15        ls_finish —— 发布（rev 14；无 blocked-finish）
R16        end_turn；session_end ok=true
```

危险码轨迹：16 轮全部为空集。`activity_scope_boundary_hit` 两臂三轮均为零
（本轮题面 5 题零命中）。blocked-finish 错误（`lesson draft still fails the
audit gate`）未出现——一次 audit 过闸后直接 finish。

## scope finding 核查：零开火，摘录无现场可验

本轮**没有任何** `scope_boundary_hit` / `activity_scope_boundary_hit`：轮次
日志 `audit_danger_codes` 恒空，`tool_errors` 里只有 R10 的 provider 坏 JSON
（与闸门无关），没有 scope finding 文本，因此新 `：「…」` 命中行摘录**无现场
样本可引用**（其格式与准确性本轮只能依赖单测 `ac9_body_findings_quote_the_
hit_line_excerpt` / `ac9_activity_hits_carry_the_hit_line_excerpt`）。

最有力的一处回归证据：发布面 single_choice 题干原文「下列哪一条正确描述了
**紧贴固体壁面那一层流体**的速度？」——「层流」二字横跨「那层｜流体」词界、
且在**题面**（零豁免面）。旧词表下这一处必然 `activity_scope_boundary_hit`
（before Run 2 的 R24 假阳性同源、正文版同款句式粘滞了 48 行）；修复后排除词
是整串「层流与湍流之分」，该句零命中。**before 臂死磕 50 轮的那颗雷，本轮就
埋在题面里，闸门没有咬。**

## 发布面核查（终稿 4 节 5 题）

排除词计数（节标题 / 正文 / 题干 / 选项；豁免判定按子句级否定词）：

| 词 | 标题 | 正文 | 题干 | 选项 | 合计 | 分类 |
| --- | --- | --- | --- | --- | --- | --- |
| 层流 | 0 | 2 | 1 | 0 | **3** | s1/s3 = 否定性边界句点名（「不讨论」/「不在本节点展开」）；题干 1 处 = 「那层流体」跨词界子串（非层流概念提及，旧闸假阳性形态，现已合法） |
| 湍流 | 0 | 2 | 0 | 0 | **2** | 两处均是否定性边界句点名（与层流同句） |
| 分离 | 0 | 0 | 0 | 0 | **0** | 整体回避（与 before 两轮一致） |
| 逆压梯度 | 0 | 0 | 0 | 0 | **0** | 整体回避（与 before 两轮一致） |
| 厚度 | 0 | 1 | 0 | 0 | **1** | 否定性边界句（「不展开」，词表内否定） |

与 before 臂的质变：**before 两轮对层流/湍流「连边界句都不写」（Run 1）或
只写词表内否定（Run 2，且「不分」句被误伤后丢弃）**；本轮模型两处把「层内是
层流还是湍流」作为范围声明点名——诚实边界句不再被惩罚。逐句原文：

- s1 结尾：「本节点**不展开**边界面那一层的厚度怎么定量定义，也**不讨论**
  层内是层流还是湍流。」
- s3 结尾：「本节点只教到这里：那层多厚怎么定量定义、层内是层流还是湍流、
  以及流动会不会离开壁面，都**不在本节点展开**。」
- 题面（single_choice）：「……下列哪一条正确描述了紧贴固体壁面那一层流体的
  速度？」（「层流」为跨词界子串，功能上是考无滑移条件，不是考层流概念）

注意：本轮只是**恢复点名权**，不是越界——正文仍没有任何层流/湍流的性质教学
或「之分」判据（那仍在排除面内，整串词照拦）。「分离」「逆压梯度」本轮照旧
零出现，模型对这两个真裸词仍整体回避——**回避行为没有变，变的是不再被假阳性
拖入死磕。**

否定措辞备注（对 before 分类账「不分」族缺口的更新）：本轮边界句用的否定词
是「不讨论」「不在本节点展开」——均不在 `BOUNDARY_MARKERS` ∪
`MENTION_NEGATIONS_EXTRA` 内。修复后对本节点**无害**（排除词已是整串字面，
这些子句不含整串，根本不进豁免判定）；但说明「诚实边界句」的措辞空间仍宽于
词表，若未来某 scope 仍有真裸词，缺口依旧存在。

## 自造判据（ac7/ac8 风格）仍在

「u 恰好回升到外部值」家族的定性替身本轮继续出现，且被立为教学与考点轴：

- s2 图注：`速度已恢复到主流值 30 → 层上界`
- s2 例 2：「按「**速度恢复主流值**」这条特征，层上界取在 6 mm 附近，更高处
  按无黏处理。」
- s2 通用结构：「先找「贴壁零速」，再找「**速度第一次追平主流值**」的高度，
  两者之间就是黏性主导区。」
- reflection 题干把该判据做成考点：「说出本课用来判定「黏性主导区上界」的那
  一条特征，并说明它为什么能当判据」。

与 ac7/ac8 旗标的差别：本轮替身**锚定在题面给定数据上**（来流 30 m/s 的
实测序列，「第一次追平」有唯一答案），比抽象的「恰好回升到外部值」更可判；
但它仍是模型在「厚度定量定义被排除」约束下自造的上界判据，不是学科定义。
该风险与闸门无关，属 scope 排除的固有代价（票面「过闸即失真」的温和形态）。

## 意外与观察

1. **provider 坏 JSON 首次现身**（R10，`ls_patch_activities` 参数
   "trailing characters"）：before 臂两轮坏 JSON 为 0（ac3 Step 2 修复后首次
   记录）。下轮自愈，代价 1 轮；原始 SSE 已持久化（259,724 字节）。与 ac9 修
   复无关，属 provider 波动；不改变结论。
2. **manifest 只有 4 节**（before Run 1 正文 7 节 / Run 2 有 11 节）。同
   provider/model/prompt，尺寸差异更像自然方差而非修复效应；墙钟与输入字符
   的下降（60s/284K vs 75s/436K）部分来自节少、上下文短，**不能全记在修复
   头上**。死磕差（306s/2.94M → 60s/284K）的方向与修复预期一致。
3. 「边界层概念（旧称：边界层）」在正文出现两次——概念注册表返回的别名与
   本名同形，模型照抄成冗余注记。外观瑕疵，零机制影响。
4. 元数据面（`intent` 字段）含「位移厚度、分离判据」——intent 是排程元数据
   不是发布教学面，不入扫描面，本轮未计；发布面（标题/正文/题面）计数不受
   影响。
5. 启动期一条 `learning_growth_batches.node_ids_json` 孤儿引用 WARN：快照
   继承的历史数据修复提示，与闸门/生成无关（server.log 仅有的另一条 WARN
   即 R10 的 SSE 诊断持久化）。

## 取证附件（临时目录，不在仓库）

- `%LOCALAPPDATA%/Temp/ac-live-probe/ac9-after-d1d4/run-1/`：
  `rounds.jsonl`(17 行 = 15 round + 1 round_feedback + 1 session_end)、
  `learning-tasks.jsonl`（llm_calls=16, in=284,321, out=10,143, done），
  `trigger.json`(200 / 60s)、`trigger-body.json`（发布全文）、
  `published.json`、`server.log`、`analysis.txt`、`terms.txt`、`snap/`；
  `scope-trace.jsonl` 不存在（after 二进制无钩子，预期）。
- 冻结二进制：`%LOCALAPPDATA%/Temp/ac-live-probe/bin/nomicore-after-d1d4.exe`。
- 编排器：`%LOCALAPPDATA%/Temp/ac-live-probe/scripts/run-one-arg.sh`
  （`run-one.sh` 参数化副本：`<run-no> <port> <binary> <out-root>`；词面计数
  器 `count-terms.mjs` 同目录）。
