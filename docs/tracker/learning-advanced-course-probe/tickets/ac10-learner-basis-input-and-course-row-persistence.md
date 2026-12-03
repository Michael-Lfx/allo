---
id: ac10
title: 基础声明输入口、课程行持久化与重生成补传
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

`ac4` 的代码审计确认：后端建课链路完整支持 `learner_basis`（基础声明）与
`proficiency_statement`（程度声明），但学习者无从提供，声明也无处安放。

### 审计结论（2026-12-03，详见 `ac4` 票面）

1. **前端入口在 d5 被删除**：`c2a92e037`（2026-11-10）删掉了建课弹窗的两个输入
   与 `buildPlanRequest` 的两个字段；`coursePlan.test.ts:71-72` 现在反过来钉死
   「不得发送」。
2. **没有专用列**：声明只活在 `structure_json` 里（程度声明 = `structure.proficiency_statement`
   回显，基础声明 = `terrain.learner_basis_assumed` 回执）。
3. **首次结构生成失败即永久丢失**：声明只存在于后台任务的入参里，快照未写就没了。
4. **回执回灌**：回执「纯零基础（未声明）」非空，重生成时被当成已提供的基础声明。
5. **课时正文生成看不到基础声明**（`GraphLessonContext` 只有程度声明）——不在
   本票，归 `ac6` 线 C。

## 定案（2026-12-03 grill，Q8 / Q9 / Q10 / Q11 / Q16 / Q18）

- **输入口**（**重议中，grill Q35**——用户指出建课字段是为简化输入、降低理解成本
  才在 d5 去掉的）：原定案为建课弹窗「学习图」页签增加默认折叠的单一「我的基础
  （可选）」文本域，只收集基础声明；程度声明不暴露，继续留空由模型扩写。
  约束事实：d3 已移除知识结构「重新生成」入口，基础声明只能在建课那一刻拿到，
  「建完再按水平重画」走不通；后端单源与重生成补传不受重议影响。
- **持久化**：课程行新增 `learner_basis` / `proficiency_statement` 两列（append-only
  迁移），作为声明的单一真相源（[`ADR-0020`](../../../adr/0020-learner-basis-course-row-single-source.md)）。
  地形回执只表示模型实际采用的起点（假定起点），不再是声明的存放处。
- **重生成补传**：结构重生成接口接受可选的新声明，未传沿用课程行的值。
- **回执不回灌**：结构生成的输入一律读课程行；未声明时占位文案不作为声明回灌。
- **存量课**：两列为空即「未声明」；本波不做补录界面（记入 `ac5` 雾区）。

## 施工项

1. **迁移**（append-only，`crates/backend/nomifun-db/migrations/`，续号 073）：
   `learning_courses` 增两列可空文本；模型、仓储、迁移测试同步更新（高风险区，
   已获裁决）。存量行处置按活库回执取证定：
   - **程度声明回填**：`json_extract(structure_json, '$.structure.proficiency_statement')`
     非空即回填——所有图课程的模型扩写程度声明都在回执里，教练上下文与课时生成
     今天就读它，是课程事实。
   - **基础声明不回填**：空列即未声明。现有回执要么是占位「纯零基础（未声明）」，
     要么是模型写的假设起点；建课输入只在 dev 构建里存在过约一天，不存在真实的
     用户声明。回执永不写入本列。
2. **后端**：
   - 列语义：`learner_basis` 只存学习者的声明；`proficiency_statement` 是**生效的
     程度声明**——建课时用户提供，否则结构生成成功后把模型扩写结果写回（仅当列
     仍为空）。
   - 建课落行时写入两列（`service/learning_graph.rs` 建课路径）；`StructureInput`
     从课程行读取，首次生成与重生成同源。
   - 重生成 DTO 增两个可选字段：未传沿用课程行；传入则先走同一校验并更新课程行
     （显式空串 = 清空）。
   - 回执读者全部切到课程行：重生成、教练上下文、结构挂载、结构修补、已会声明、
     课时程度声明。基础声明只读列（空即占位路径）；程度声明读列、列为空时才退回
     快照回执。回执照写（呈现面），不再被当作输入读回。
   - 测试：首次结构生成失败后重生成仍读到原始声明；未声明课程重生成不把占位
     文案当声明；重生成补传后课程行更新、未传保持、空串清空；列空时模型扩写的
     程度声明写回；迁移测试含存量行（有回执 → 回填；无回执 → 空；基础声明永不
     回填）。
3. **前端**（`ui/src/renderer/pages/learning/`）：
   - `CreateCourseDialog.tsx` 学习图页签折叠区；`coursePlan.ts` 的 `buildPlanRequest`
     图分支带 `learner_basis`；`types.ts` 既有镜像字段保持。
   - 翻转 `coursePlan.test.ts:71-72` 为「基础声明在场、程度声明缺席」。
   - 用户可见文案走 i18n（zh-CN 与 en-US 对称），`bun run gen:i18n` +
     `bun run check:i18n`；双主题用语义 token。
4. **不在票内**：基础声明进课时正文上下文（`ac6` 线 C 探针）；native agent 建课
   工具路径（`nomifun-ai-agent/src/learning_course.rs`，传统课专用，硬编码 `None`）。

## 验收

- `cargo test -p nomifun-db`、`cargo test -p nomifun-learning` 全绿；`bun run typecheck`、
  `bun run check:i18n`、`bun run check:theme` 全绿。
- 隔离快照真机：带基础声明建课 → 课程行有值、`terrain.learner_basis_assumed`
  反映该声明；结构生成失败后重生成仍带该声明；重生成补传新声明后课程行更新。
- 前端：折叠区默认收起，展开后可输入；零基础用户不展开即可建课。
