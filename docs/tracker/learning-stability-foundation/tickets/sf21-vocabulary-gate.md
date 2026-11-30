---
id: sf21
title: 学习域全词典词表闸 + 残余清零——禁词扫描不再只盯 19 个键
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

禁词扫描只覆盖 13 + 6 = 19 个固定键，注释写明「其他 key 归邻票」——邻票
从未开（`pages/learning/settingsCopyPlain.test.ts:23-47`）。`check:i18n` 是
类型同步检查；agent 词表闸已退役为空操作（`scripts/check-agent-vocabulary.mjs:1-12`）
（报告 G20）。

越线样例（zh-CN `learning.json`，en-US 同病）：

| 行 | 键 | 现文案 |
| --- | --- | --- |
| 265 | `xpGaugeRemaining` | 剩余 {{count}} est 分钟 |
| 533 / 538 | `learningGraphFindingsTitle` / `…ReadHint` | 评审留痕 / …修补回合读过这条留痕… |
| 694 | `capacityOverloadedHint` | …生成时自报超出时长预算… |
| 738 / 756 | `quizProgressReading` / `quizNotDueHint` | …次学新结算 |
| 95–100 | `growthPill*` | 同一任务「生长 / 补充节点」交替 |
| 150 | `importPlaceholder` | 粘贴 CoursePack JSON |
| 455–462 | 定义检查 / 自指 / 互指 / 缺口片段 | 开发面词上屏 |

完整清单见报告代理 E 段（25 条）。

## 上游参考

- #273 `12f8521` `f52644f` `0def2ea`（词表漂移清理 + 假动作改真重试 +
  过渡词立表）；`LH/docs/ui-vocabulary.md`（规范词 / Avoid 表单源）。

## R

- **R-a 全词典闸**：新建 `learningVocabulary.test.ts`——遍历两份
  `learning.json` 全部字符串值 × 禁用词表；范式参照
  `errorSurface.test.ts:195-231` 的目录级源面负向扫描。
- **R-b 残余清零**：逐条改写上表越线键（双语对称）。
- **R-c 同动作同名**：生长 / 补充节点 / 补批三名为同一动作，统一一个。

## 默认裁决（可复议）

主词以词典现状「**补充节点**」为准（plain-language map 裁决写「生长」，
但词典主力已是「补充节点」，裁决与现状已漂移）。不搬上游「生成学习节点」。

## Acceptance

- 全词典闸绿；学习页 `bun test` 绿；`check:i18n` 绿。
- 闸能抓到人为注入的禁词（红绿样）。

## 回退条件

- 无。

## 影响面复核订正（2026-11-29）

- **票面引用订正**：「报告代理 E 段（25 条）」在仓内不存在（那份清单未进
  报告）；455–462 定义检查族与报告「#270 暂缓」冲突——**移出本票**。以下
  为复核实测的越线键清单（只扫值；两份词典各 775 行、顶层键 736、叶子
  字符串 760、键集对称）：
  - **A 类·明确该改（27 对 + 邻词 2 对）**：`xpGaugeRemaining`（265 est）、
    `learningGraphFindingsTitle`（533 留痕）、`…ReadHint`（538 留痕、回合）、
    `…FieldMints`（544 铸名）、`capacityOverloadedHint`（694 自报）、
    `quizProgressReading`（738）、`quizNotDueHint`（756）、
    `settings.autoRefillEnabled`（431 补批）、`…KindGrowth`（481）、
    `…TriggerAutoRefill`（486）、`quizGradeHalf`（751 入账）、
    `quizGradeLowHint`（754 对账）、`quizReadyToSettle`（764）、
    `quizReportTotalXp`（767）、`xpLegendNegative`（280 罚金）、`sampling*`
    （704–711）；邻词 `activitySkippedHint`（337 账本）、
    `…TriggerRepairFollowup`（488 重挂）。
  - **C 类·「结算」族 17 对需裁决**：`xpGaugeSettled`（264）、`xpDayNone`
    （283）、`…TriggerSettlement`（485）、`quizFoldedNoXp`（755）、
    `quizGraphEntryContext`（757）、`quizMissingAnswers`（758）、
    `quizCompleteButton`（765「交卷结算」）、`quizReportHeading`（766）等。
  - **B 类·不入闸**：「门」7 处全是「入门 / 多门课程」；`{{fallback}}`、
    `{{mounted}}` 是占位符。`est` 子串会误中 `{{rest}}`——**闸必须用词
    边界**；闸词用「门口」而非「门」、精确 `sampling` 而非 `sampl*`。
  - 零命中：挂载、补挂、兜底、锚点、安排面、环境开关、过闸、出队、px、
    anchor。
- **先清零再上闸**：A 类 29 对都是单行改写。「闸带白名单」正是 19 键固定
  清单的失败模式。新闸只扫值、键名豁免；`gen:i18n` 只改键值不碰
  `i18n-keys.d.ts`。
- **改值即红的既有测试（需同步）**：
  `plainLanguageDictionary.test.ts:194-198`（`growthPillTopicFallback` 逐字
  「后台生长任务」）、`:142-156`（`samplingTooltip` en 含 "were not
  sampled"，o4 亲写）、`:36-42/:66-72/:213-219`（「入门检查」逐字）；
  `systemActionsLocales.test.ts:74-79`（488 逐字「修补后重挂」）；
  `growthTaskPill.test.ts:50-57`（前缀契约）。
- **跨层前缀契约（不动）**：后端 `SVC:5584` 拼「学习图生长 · {标题}」，
  前端 `growthTaskPill.ts:152/:158-160` 按前缀切课程名；前缀不上屏。
- **跨页消费 3 处**：`pages/settings/LearningSettings.tsx`（`learning.settings.*`
  全部 23 键）、`components/Markdown/InlineMarkdown.tsx:102`、
  `components/layout/Sider/SiderLearningEntry.tsx:29` 与 `Sider/index.tsx:536`。
- **R-c 主词裁决撤回**：票面默认裁决与 map §五「不换隐喻」矛盾，且会打红
  o1 的钉。需用户二选一：以「补充节点」为动作名（改「生长」动作键 9 个，
  含 o1 钉）；或以「生长」为动作名（改按钮 5 键，不动 o1 钉）。不裁决则
  R-c 不做，只做 R-a/R-b。
- **词典闸之外（另记）**：后端中文 `detail` 里也有禁词（`SVC:514`「门」、
  `:777`「挂载」、`:1159`「留痕」、`:6166`「幂等、门口」），经
  `GrowthTaskPill.tsx:129` 的 Tooltip 悬停可见——归 sf5。

## Resolution

**结论速览**：全词典闸 + A 类残余清零落地（集成分支合并提交 `6e1ca5265`；
票提交 `6bebaa5e4` 清零 + `6debc8f0b` 新闸）。红→绿：闸在真实词典上先红
（zh 19 键、en 8 键命中）→ 清零后 7 例全过（含**红绿样**：注入禁词必被
抓住；只扫值键名豁免；占位符先剥除——`{{rest}}` 不再误中 est；R5 结算族
按键白名单，名单外含 settle 仍红）。学习页
`bun test --isolate src/renderer/pages/learning` **647 pass / 0 fail**
（合并后主仓连跑 2 遍同读数；基线 640 + 新闸 7）；typecheck、i18n 服务
49 / 0、check:i18n 12606 键、motion 82/82、dead-css / button-layout /
error-surface / theme 全过。

- **R-a 闸**：递归扫两份 `learning.json` 全部字符串值（含嵌套段与数组）×
  禁词表——zh：留痕 回合 挂载 补挂 兜底 锚点 自报 安排面 环境开关 铸名
  补批 入账 罚金 对账 采样 过闸 出队 门口 账本 重挂 est；en：fallback
  anchor mount settle/settlement mint ledger sampling px est。**只扫值、
  键名豁免**；`{{...}}` 占位先剥除；est 用词边界；「门口」两字闸（「入门 /
  多门」合法）。白名单有界 + 理由注释：生长（plain-language 裁决的产品
  隐喻）、检测 / 补充节点、en settle 族 9 键（R5 结算族记允许词）。
- **R-b 清零（重扫后实改 20 对）**：罚金→扣分；账本/ledger→学习记录；
  自动补批→自动补充节点；重挂→重新对齐；评审留痕→评审问题；ReadHint 去
  「回合/留痕」；铸名→引入概念（**偏离票面参考的「新概念」**——与既有
  FieldNewConcepts 同屏撞名，顺动词模式与 Teaches/Assumes 一致）；
  capacityOverloadedHint 去「自报」；sampling* →挑选；en `(est.)`→
  `(approx.)`（sf22 只修了 zh 侧）；学新结算→新学节点（后端语义=新完成
  节点数，如实）；半额入账→半额计分；quizGradeLowHint 去「对账行」；
  quizReadyToSettle / quizReportTotalXp 去入账；净入账→净得。
- **R-c 未做**（R5：动作名统一不做）。
- 既有钉同步三处（票面清单漏列的实测改值即红面）：`errorSurface.test.ts`
  （quizNotDueHint 逐字）、`lightAnnotationDictionary.test.ts`（en minutes）、
  渲染测 7 文件的旧文案 pin。
- zh 禁词表追加「账本」「重挂」两邻词（防清零后回归，理由已注明）。
- 后续票注意：B 链（sf16 / sf20 / sf10）新增用户面文案须过本闸（map §5.4
  R10 提醒仍有效）；代码注释 / 测试名中的内部词不在闸辖区（非上屏）。
