# Code Review — learning-advanced-course-probe 波（2026-12-04）

## 范围与方法

- **Diff**：`333f14367..29a20f3de`（branch `feat/learn1202`，tip `29a20f3de`），共 41 个提交，其中代码提交 13 个、docs 提交 28 个（docs 只作 spec 消费，不逐票复审内容）。
- **Spec**：`docs/tracker/learning-advanced-course-probe/tickets/` 下各票的 定案 / 施工收口 / Resolution 段（已定案即最终裁决，本审查只对照实现、不重开裁决）。
- **方法**：双轴——轴 1 逐票对照定案核实现（含每条「机械保证」类断言的测试钉是否真实钉住：比较对象是全等还是 `contains`）；轴 2 对新纯函数 / 切词 / 迁移 / 锁序 / env 卫生 / 前端 React 与 i18n 做缺陷排查。
- **方法限制（如实声明）**：本审查只读代码与 git 历史，**未运行任何 cargo/bun 测试**——「测试全绿」类断言一律以票面施工记录 + 测试代码本身在案为据；红测试的历史证据（如「扩表前该测试以 scope_boundary_hit 失败」）只存在于票面记录，最终树上只能看到绿态，无法独立复核。真机目验欠账（ac5-1 参考项 + ac10 文字链）票面已如实记录为欠账，本审查不重复计数。

---

## 发现表

| ID | 严重度 | 票 | 位置 | 问题 |
| --- | --- | --- | --- | --- |
| CR-01 | P3 | ac6-2 | `crates/backend/nomifun-learning/src/learning_graph/mod.rs:4331` | 测试内遗留 debug `println!`（`AC6_CANDS_BL/AC6_CANDS_A2/AC6_CANDS_A3` 三段候选块全文），每次跑 `cargo test -p nomifun-learning` 都会把大段渲染文本打到测试输出。是 ac6-2 施工取证期的调试残留，不在任何断言路径上。 |
| CR-02 | P3 | ac5-2 / ac13 | `crates/backend/nomifun-learning/prompts/structure/goal-decomposition-floor.md`（头注 notes 行） | 头注 ac5-2 句写作「**本文件**与 goal-decomposition-floor.md（地板相对措辞变体）逐字节同源、唯一差异即该句」——这句在基线文件里读得通，在地板文件里成了自指（「本文件」就是 goal-decomposition-floor.md）。根因是句对互锁测试（`floor_variant_differs_from_baseline_only_in_the_basic_tier_sentence`）强制两份资产头注逐字节相等，共用注释只能在一边读得通。建议改成文件名对文件名的中性表述（「goal-decomposition.md 与 goal-decomposition-floor.md 互为逐字节同源，唯一差异即该句」），两边都读得通且互锁不破。 |
| CR-03 | P3 | ac12 | `crates/backend/nomifun-ai-agent/src/lesson_content_loop.rs:1409-1416` | 「工具错误不清零」（连击判据只看 `tool_names` / `patch_report_seen` / revision，不看 `tool_errors`）在代码上正确，但**无专测**：四个 verify_spin 测试（off 逐字节 / 第 6·12 轮 / manifest 清零 / 混合轮清零）没有一个覆盖「verify_math 报错（如 claims 格式错）后连击延续」。这恰是票面动机场景（真实 38 连击里混着 R4 一次格式错）。建议补一个脚本化错误轮用例钉住。 |
| CR-04 | P3 | ac10 | `ui/src/renderer/pages/learning/components/CreateCourseDialog.tsx:98-113` | 票面声明的两条 UI 不变量——「再点收起仅当值为空白时清空，绝不丢弃已输入文字」（`handleToggleBasis`）与「关闭弹窗且值为空时复位收起态」（`useEffect`）——代码实现正确（收起臂只在 `!graphBasis.trim() && graphBasis !== ''` 时清空，已输入文字原样保留），但 `CreateCourseDialog.graph-basis.render.test.tsx` 的五个用例（链接可见 / 展开 / 提交带键 / 未触碰无键 / 双语）没有覆盖这两条。行为无缺陷，缺的只是回归钉。 |
| CR-05 | P3 | ac10 | `crates/backend/nomifun-learning/src/service/learning_graph.rs:714-772` | `regenerate_structure` 的执行顺序是「读行 → 校验并补传落行 → `admit_structure_generation` 冲突检查」——补传声明在并发冲突 409 判定**之前**已写课程行。后果：生成在途时补传会得到 409「冲突」，但声明其实已落行、下次生成会带着新声明走。无数据丢失（课程行本就是单源），但「被拒的请求改了状态」与同函数里 >400 校验拒绝「行值零改动」（有测试钉）的语义不一致。建议把 `admit` 提到落行之前，或补一条冲突臂测试并在票面记录该语义。 |

**无 P0 / P1 / P2。** 逐条排查过的高风险面与结论（供复核，不构成发现）：

- **char boundary**：`scope_findings.rs` 的 `excluded_terms` / `find_unexempted_mention` / `excerpt_around` / `distribute_trailing_qualifier` / `head_stem` 全部在 `find` / `char_indices` 产出的字节偏移上切片，或整体走 `Vec<char>` 索引（`schedule_hit`、`internal_marker_hits`、`normalize_run_compact`），未发现任何可对非字界切片 panic 的 `&s[..n]`。`excerpt_around` 用 `char_indices().position` 定位、窗界 `saturating_sub`/`min` 收口，无越界路径。
- **锁序**：本轮唯一的锁嵌套是 `round_trace → draft_slot`（`emit_round_trace` 结算块内 `current_draft_id()`，lesson_content_loop.rs:1401/1418）；全仓没有反向嵌套（`draft_slot`/`published_slot` 的守卫都在使用点语句内即弃，无人持其跨入 `round_trace`）。ac12 的连击更新与 ac3 停滞跟踪同居一个 `round_trace` 锁块（1401-1430），单锁单块、无双重加锁；`generate_early_handoff` 闭包对 `published_slot` / `round_trace` 均为顺序短持。
- **迁移幂等**：073 两条 `ALTER TABLE ADD COLUMN ... CHECK` + 一条带 `json_type='text'` + `trim<>''` 过滤的 `UPDATE`；重放幂等有专测（`backfill_is_idempotent_on_replay`），背填只认程度声明、`learner_basis` 永不背填有三行负对照（含回执在场行）。
- **env 卫生**：本轮新增的全部写 env 测试（`switches.rs` / `learning_graph/mod.rs` 四组合矩阵 / `structure_gen.rs` 门面矩阵 / `fragment_verdict.rs` 两份回放 / `lesson_content_loop.rs` 四个 verify_spin 测试）都带 `#[serial_test::serial]` + `switch_env_guard`（Drop 恢复原值）；`4b64effe2` 收口的 7 个 ac6-2 读数测试逐一核过在案。
- **AGENTS.md 红线**：无 mock 数据进生产路径（`LEARNER_BASIS_UNDECLARED_RECEIPT` 是后端既定占位文案的前端只读镜像，带注释指明来源，不是伪造状态）；用户可见文案全部走 i18n 且 zh/en 对称（`gen:i18n` 键表同步更新，旧键对称移除）；UI 用语义 token（`text-t-secondary`/`text-t-primary`、`var(--color-*)`），无裸色值。

---

## 逐票合规结论

- **ac9（scope 闸门，`e36b3c138` + `bc3271250` + `d6148c4d9`）——合规。**
  `MENTION_NEGATIONS_EXTRA` 恰好新增六项（不分/不区分/不作区分/不定义/不讨论/不在本节），`BOUNDARY_MARKERS` 零改动（diff 证实仅注释扩展）；`GENERATE_STICKY_FINDING_KINDS == ["scope_boundary_hit", "activity_scope_boundary_hit"]`（lesson_content_loop.rs:1011-1014）；计数语义逐条对上——携带 +1、一次缺席归零（`record_patch_report` 对既有键全集做 carrying/absent 二分）、无报告轮不动（零调用保证）、warning 两侧都不进（`severity == "danger"` 过滤 + 专测 `warning_findings_..._never_count`）；`reason` 落 `agent_loop_end`（:1579）且测试断言点名 kind + section + 阈值；修复环零改动（`loop_core.rs` 本波不在 diff，早移交 check 只挂生成环）；假阳性收口的 6 节逐节写测试是真实服务路径全链路（非 `contains`、断言零 `early_handoff_repair` + 观测面照记未完成类 danger 码）。限定语分布与关系型整串不拆的红测试用的是四份真实 scope 原文，`、` 列表 / 析取 / 三项连词 / 左项带「的」的不分布形态逐条钉死；题面零豁免不变有专测。
- **ac10（课程行单源，`3a2f7a3b2` + `8b78e08fa`）——合规。**
  迁移 073 append-only，背填恰为「程度声明从 `structure_json` 回执、`learner_basis` 永不背填」；`regenerate_structure` None=沿用 / `Some("")`=清 NULL / 非空=校验（trim、>500 字 400）后先落行，拒绝臂行值零改动有测试；五类读侧（重生成 / 教练上下文 / 挂载 / 修补 / 已会声明 / 课时程度声明）全部改读课程行，回执照写不回读，程度列空时的回执兜底**只给程度声明**、基础声明无兜底（`learner_basis_column` + 专测 NULL/空白折叠、回执在场也不回灌）；模型扩写程度声明 `COALESCE` 写回（仅列空时）；前端 payload 未触碰 → 无 `learner_basis` 键（`coursePlan.ts` 条件展开 + 测试钉）、`maxLength={500}` 与后端同口径、aria-label/aria-expanded 在位、指路句挂在 ac5-1 参考项行。Q36 文案逐字对上票面。
- **ac5-1（零块门 → 前提自检参考项，`76ff025f6`）——合规。**
  零块门集合从结构块表单源推导；参考项恒禁用恒不勾选（上游残留勾选也不显态）、`pendingSelection` 防御性剔除、按钮计数不含；冻结视图不显示「未声明」灰标；指路句判据收在 `learnerBasisDeclared` 单 helper（回执缺席或等于占位「纯零基础（未声明）」= 未声明），冻结/已声明不渲染；四个新 i18n 键 zh/en 对称、`learningGraphGateDoorCoversNone` 对称移除、`i18n-keys.d.ts` 同步；测试覆盖防御臂与冻结臂。
- **ac5-2（地板措辞开关，`3e156235a`）——合规。**
  缺省 off（`unwrap_or(false)` + 纯函数取值面测试）；选材缝 `goal_decomposition_spec` 要求「开关 on ∩ 声明非空」双条件；红①②③齐备且是**全等**断言：off/未声明臂装配文本与基线逐字节相等（矩阵含 None/""/空白声明 × on/off），on+已声明臂恰差一句、句区换回基线句后全文（含头注）逐字节相等（`structure_prompts.rs:635` 资产级 + `structure_gen.rs:940` 装配级双钉）；头注 notes 已记来历（另见 CR-02 的表述瑕疵）。
- **ac6-1（基础语域条件化，`0d909b4a4` + `42ffaa6e4`）——合规。**
  语域三处（教练 `coach_system_for` / 课时 R11 双 static 臂 `lesson_generate_system` / 课时上下文「学习者基础声明：」行）同读 `NOMI_LEARNING_BASIS_REGISTER` 一个开关，off 或未声明三处逐字节基线（四组合矩阵差分钉：on 臂 = off 臂 + 恰三次锚替换）；scope 自洽条款独立开关、与声明在场无关、落点钉在声明面条款与道位配平条之间；`generate_system` trait 签名改动对大纲循环零行为（ctx 不读）。基础声明进课时上下文由开关同臂 gate，未声明整行省略。
- **ac6-2（评审机械层，`07423b71e` + `4b64effe2`）——合规。**
  两处 `Err` 死因语义原样（`fragment_verdict.rs:390-391`「判「名词」却放行」、`provenance.rs:544-545`「未逐字出现」——`provenance.rs` 本波零 diff）；off 臂回放用三份真实归档夹具（130/84/136）做**逐字逐序全等**断言（含来源标签逐项相等），并反向钉死已知脏片在 off 臂在场；on 臂钉脏片归零 + 60 个人工真术语零丢失 + 压缩比；两开关缺省 off；`判` 前缀守卫、`RunSplitMode` / `STRICT_BOUNDARY_CHARS` 与票面施工记录一致（「来」保留、`算出` 入粘连表、`给` 补前导）。A/B 待跑票面已如实记录为待办。
- **ac13（排期红线收窄，`518d417d8`）——合规。**
  `schedule_hit` 只对「计划」加 ±2 字语境规则（逐出现点、任一命中即拦），其余 11 个 marker 保持裸 `contains`（专测含「前端课的进度条」反向钉）；豁免源 = 目标原句 ∪ 课程行基础声明、逐 marker 与 x01 同构（含「声明含计划 → 该 marker 全文豁免」的推论臂，测试写明是刻意保持同构）；`validate_structure` 包装面与空豁免调用全等有专测（含真实回放夹具）；生产调用点 `structure_gen.rs:346` 传入声明、未声明传空表与旧门逐字节一致；提示词第 45 行基线与地板版同改（条款覆盖测试 + 句对互锁测试双钉），地板版仍只差第 33 行；四份归档回放夹具改后零 `gd.no_schedule`。
- **ac12（verify 自旋提示，`7279b539e`）——合规。**
  连击判据恰为「只调 verify_math ∩ 无 patch 报告 ∩ revision 未变」，不含 tool_errors（见 CR-03 的测试缺口）；提示落在连击第 6、12、…轮（计数在上一轮结算点更新、工具 handler 读「截至上一轮 +1」取模，测试逐轮钉 1..12 与恰好新增时机）；只在生成段计数、修复环行恒 0；开关 off 时 Ok/Err 两分支原样返回（构造时同点捕获开关读数），off 臂结果逐字节专测；提示句批量上限与 `VERIFY_MATH_BATCH_CAP`（12）同源，与票面文案一致；`verify_streak` 观测面不受开关 gate；env 测试带 serial + 守卫。
- **ac14(1)（内部标记泄露门，`ad60bc7da`）——合规。**
  签名保守且负对照齐（`R2 = 0.99` / `R²` / `R2DBC` / 单独「规则」不触发——1-2 位数字上限 + 第三位数字跳过 + 条款词全中文天然排除字母后缀）；两面扫（节正文 + 整课文档带 section_key 寻址；题面/选项/解析聚合一条）；`internal_marker_leak` danger 挡 finish 闸，摘录封顶 4 条报总数；**未入** `GENERATE_STICKY_FINDING_KINDS`，理由写在两处扫点与开关文档（循证收口、无 ≥5 次真机复现不入白名单），与票面决定一致；开关缺省 off，off 臂零扫描零 finding。

---

## 总判

**本波达到可开 PR 进 main 的状态。** P0/P1 为零；五个发现全部是 P3（一条测试内 debug 残留、一处共享头注的自指表述、三个「票面声明的保证缺回归钉」类测试缺口、一处 409 与落行的顺序语义），都不阻塞合并，可随本 PR 顺手收掉或立小票跟进。轴 1 逐票核对未发现任何「定案说 A、代码做 B」的偏离；所有「缺省 off / off 臂逐字节」的机械保证都有真实全等断言（非 `contains`）背书；三份关键回放（ac6-2 评审清单、ac13 排期夹具、ac9 粘滞计数）全部是真实归档/真实服务路径。未验证项已在范围与方法中如实列明（未跑测试套件、红测试历史与真机目验依赖票面记录）。

---

## 补审：608d8c634 / 0a3bc334d（2026-12-04，评审 diff 之后落地的两个未审提交）

**范围与方法**：本报告 diff 范围（`333f14367..29a20f3de`）之后落在 `feat/learn1202` 的两个代码提交——`608d8c634`（ac7 Q34 适用域声明条款开关 `NOMI_LEARNING_APPLICABILITY_CLAUSE`）与 `0a3bc334d`（ac14(2) 旧称别名措辞开关 `NOMI_LEARNING_ALIAS_WORDING`）——按主报告同款双轴补审：轴 1 对照票面定案（`tickets/ac7-complex-content-accuracy-and-edge-cases.md`「Q34 裁决」、`tickets/ac14-output-hygiene.md`「标签源已查」处置段）；轴 2 缺陷排查，重点为 off 臂全等钉的钉法（全等 vs `contains`）、写 env 测试的 `#[serial]` + save/restore 卫生、`ConceptTier::try_from_zh` 对 `teaches_tiers` 实存中文档位标签的正确性、`render_text_with_alias_wording` 的双生产装配点覆盖、on 臂模型可见面零「旧称」。与主报告不同：本节在专工作树实跑了相关定向测试与前端门（typecheck / check:i18n / 聚焦 render 测试）。

### 发现表（补审）

| ID | 严重度 | 票 | 位置 | 问题 |
| --- | --- | --- | --- | --- |
| CR-06 | P3 | ac14(2) | `crates/backend/nomifun-learning/src/lesson_draft.rs`（`concept_faces_alias_wording_off_arm_is_baseline_and_on_arm_drops_the_label`） | off 臂「逐字节基线」的机械保证只有别名行级 `contains` 钉，无整段全等断言——开关文档声明的保证面虽恰好只有别名行（该行已整行逐字 `contains`），但段级漂移（骨架行措辞、行序）在本钉上不可见，比 ac5-2 / ac13 的「off 臂全等」钉法降了一档。**已顺手收口**（同工作树 `test(learning)` 提交）：补 fixture 整段全等断言，钉法与 ac5-2 对齐。 |

**无新增 P0 / P1 / P2。** 补审排查记录（供复核，不构成发现）：

- **`try_from_zh` 正确性（ac7）**：`teaches_tiers` 全仓唯一生产构建点在 `service/lesson.rs:1374-1383`（`graph_node_topology` 内）——档位标签产自 `try_from_str → tier_zh`（恰为 知道/会用/能教）或 `unwrap_or("?")`；`try_from_zh` 是 `tier_zh` 的逐字逆映射，「?」/任意串落 `None` 宽容降级。`ConceptTier` derive `Ord` 且声明序 Know<Apply<Teach 与 `difficulty_value` 1/2/3 同序，`.max()` 取最深档合法。`teaches_difficulty`（filter_map→max→difficulty_value）与装配面 `injected_activity_difficulty`（lesson.rs:2232 同款 filter_map→max→difficulty_value，直读 DB tier 原文）同源同律（`try_from_zh ∘ tier_zh = id`），难度门槛 ≥ 3 判定与题面难度注入不会分叉。
- **off 臂钉法（ac7）**：静态级三臂 `assert_eq!(lesson_generate_system(...), GENERATE_LESSON_AGENT_SYSTEM.as_str())`（缺省 off / on+低难度 / on+无图）与纯函数级四组合 `on == off + 恰一行`（verify_batch × basis_register 全矩阵，批量句与 R11 换臂不吞并追加）都是全等断言；落点钉 R20 行尾锚（块内唯一）+ 条款行字节紧随锚后 + 落在【活动契约】之前；条款文本无 `R`、无内部标记词有负断言（ac14(1) 口径）。合规。
- **双生产装配点（ac14(2)）**：`render_text()` 全仓仅两处生产调用——ai-agent `lesson_user_text`（lesson_content_loop.rs:1904）与单节重写 `service::lesson.rs:1870`——都经进程读数包装取臂，开关对两点同生效，无旁路渲染点（「旧称：」格式化仅存在于 `lesson_draft.rs` 一处）。
- **on 臂零「旧称」（ac14(2)）**：负断言打在整个模型可见 `lesson_user_text` 输出上（非仅概念面段）；lesson_draft 纯函数臂对 faces 段断言；「旧称」子串全仓生产源仅别名行一处。
- **env 卫生**：两提交全部写 env 测试（switches.rs 4 个 + ai-agent 取臂 / ac12 独立性 / 别名 on 臂 3 个）带 `#[serial]` + `switch_env_guard`；ac14(2) 起 `render_text` 读进程 env，两个既有读面测试（lesson_draft:3561、lesson_content_loop:3140）已补 `#[serial]`；无未串行化的测试断言别名行内容——并行竞态面为零。
- **与定案的措辞偏差（不构成发现）**：ac14(2) 票面处置写「别名渲染为『现用名 X，别处也叫 a / b』」，实现为「现用名 X（别处也叫 a / b）」——逗号改括注形态，裁决的语义要素（「旧称」标签退场、明令不抄清单、首现可括注「亦称」一次、开关缺省 off 随 Q34 同批探针）齐备，视为方向级定案的合规落地。另：`ac14-output-hygiene.md` 的施工收口段仍记「(2) 施工中」，本提交即该施工，票面收口记录待补（docs 面，不计发现）。
- **ac7 的 A/B 待跑**如实记录在开关文档与票面（缺省 off 待「前提省略 69% 下降、其余维度不恶化、轮数不升」四维读数达标才翻缺省），与主报告方法限制口径一致。

### 逐票合规结论（补审）

- **ac7 Q34 适用域声明条款（`608d8c634`）——合规。**
  开关 `NOMI_LEARNING_APPLICABILITY_CLAUSE` 缺省 off（纯函数取值面 + env 读数双测试，取值语义与 LESSON_HISTORY_COMPACT 同款缺省关）；装配 = 写作成色块末尾（R20 行后）恰一行，条款不带 R 系编号与内部标记词（ac14(1) 卫生口径有断言）；难度门槛 ≥ 3 铸值单源 `GraphLessonContext::teaches_difficulty`，与题面难度注入同源同律；低难度 / 档位不可识别（「?」）/ 空 teaches / 无图全不过门槛（负对照齐）；四组合臂（verify_batch × basis_register × applicability）差分互不吞并且组合 static 与纯函数臂全等；修复面不换臂（与 ac6-1 同款设计）；ac12 自旋提示开关与系统提示词零交集有独立性专测；Q34 裁决 (a) 层「提示词可防」的处置如实落地，(b)(c) 层归 ac8 未越界施工。
- **ac14(2) 旧称别名措辞（`0a3bc334d`）——合规（CR-06 已顺手收口）。**
  开关 `NOMI_LEARNING_ALIAS_WORDING` 缺省 off（纯函数面 + env 读数双测试）；on 臂「旧称：」标签整段退场——别名行改「现用名 X（别处也叫 a / b）」+ 指令改「正文只用现用名……首次出现时可以括注『亦称 X』一次，不要把别名清单抄进正文」，模型可见全段零「旧称」有全上下文负断言；off 臂别名行逐字基线（CR-06 补段级全等后与 ac5-2 同钉法）；无别名概念面两臂全等（开关只碰别名行）；双生产装配点同臂；既有 p02 D 方向化钉测试改串行不丢断言。缺省翻转留待与 Q34 条款同批探针（真机 A/B），与票面定案一致。

### 补审总判

**两个未审提交均达票面定案，无阻塞项。** 新发现 1 条（CR-06，P3，测试钉法降档），已随补审顺手收口；缺省值翻转纪律（两开关均缺省 off、A/B 达标才翻）与主报告对「缺省 off / off 臂逐字节」的机械保证要求全部满足；写 env 测试卫生全部合规。
