---
id: sf18
title: 结构块 slug 撞名机械消歧——撞一次名不再整份结构重生成
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

结构块 slug 重复 = `red`（`learning_graph/structure_contract.rs:659-660`）。
块 slug 由模型自写（25–80 块），文档内无引用（边按 name、门位按编号），
落位后才被挂载消费——一次撞名就是整份结构重生成（报告 G17，代码面确证，
无真机读数）。

## 上游参考

- #255 `4a1cd52`（批内 slug 撞名机械消歧：首现保留、后者加 `-2/-3`，
  提示不违规）。

## R

- `structure_contract`：slug 重复不再 `red`，改为 `warn` + 机械消歧
  （首现保留，后者加 `-2`/`-3`）。
- 落位在 `structure_gen.rs` 门前（参照 `:303-311` 词表归一与门前删键的
  同纪律挂点）。
- 金样同步。

allo 生长批面不同病（批内标题/铸名/别名重名整批红带报告重裁，上游同样
保留名字唯一为违规），本票只动结构面。

## Acceptance

- 测试：重复 slug 的结构不再红，消歧后 slug 唯一且匹配 `^[a-z0-9-]+$`；
  边与门位引用不受影响。
- `cargo test -p nomifun-learning` 全量绿；金样同步。

## 回退条件

- 无（只动重复的不透明标识，名字唯一性不动）。

## 影响面复核订正（2026-11-29）——设计修正

- **不要在校验器里把红改 warn（票面 R 第一句作废）**：
  `validate_structure` 有三个生产调用点——生成门（`structure_gen.rs:315`）、
  修补静态门（`structure_ops.rs:842`）、修补后全量复核（`SVC:1287`）。后
  两个不消歧；校验器一降级，修补路径就失去兜底，重复 slug 可能落库 →
  `mount_index`（slug→块名 HashMap，`structure_view.rs:76-99`）折叠、
  `st.mount.blocks.resolve` 出现歧义。
- **改为**：校验器红条不动；只在 `structure_gen.rs:311`（门前删键）之后加
  消歧并出 warn 行。消歧后过门时已无重复，红条不触发；修补仍有兜底。
- **只作用于新生成的结构，落库前完成（确证）**：既有结构本来就 slug 唯一
  （红门保证）——挂载行（`mounting.rs:110-123`，存 slug 数组）、修补审计
  的 old/new hash（FNV-1a 对整份 structure 求投影）、`st.ops.no_slug_churn`
  全红条款都不受影响。挂载输入是落库结构的参考行「名称(slug)」，模型逐字
  照抄，不会不一致；边按块名、门位按编号。
- **`gd.blocks.slug` 一个码承载四种违规**（name 空 `:625`、块名重复 `:650`、
  格式 `:654-658`、slug 重复 `:659-660`）——本票只动 `:659-660`。
- **测试面**：没有「slug 重复 → 红」的现有测试（`:1990` 测的是格式），施工
  后不红。需新增：重复 slug 过门且消歧后唯一并匹配正则；模型自写
  `foo, foo, foo-2` 时得到 `foo-3`；warn 行在场且不进重试反馈；边与门位
  引用不变。
- **「金样同步」是空操作**：金样只锁提示词文本，不动模板则零变。
- **契约文档同步**：`docs/contracts/learning-structure-artifacts.md:134`
  「slug 唯一」一行、`:145` 警告级段、§7 差异表，建议 1.9 → 1.10。版本号
  无互钉测试。
- **提示词**：`goal-decomposition.md:30` 只说 slug 形态、没说唯一——不动。
