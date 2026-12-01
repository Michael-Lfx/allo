---
id: sf18
title: 结构块 slug 撞名机械消歧——撞一次名不再整份结构重生成
type: task
status: closed
assignee: zhangyj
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

## Resolution

**结论速览**：生成门前机械消歧落地（集成分支合并提交 `510ec984f`；票提交
`47f62c172` 消歧挂点、`19b8bf135` 占用集修正、`34138b23c` 契约 1.10，3 文件
+263/−6）。红→绿 2 例；合并后主仓 learning 两跑 **1230 / 0**（基线 1228 + 2）；
`ui/` 零改动；零编译警告。

- **实现**：`structure_gen` 生成门前（删键之后、契约门之前）新增
  `dedupe_block_slugs`——首现保留、撞名者取 `slug-n` **第一个空位后缀**
  （占用集 = 全部原文 slug + 本次派生名；`foo, foo, foo-2` → `foo-3`，不
  盲加）；warn 留痕随非拒绝 warnings 透出、**不进重试反馈**；只作用于新生
  成结构、落库前完成。
- **兜底保留**：校验器 `structure_contract.rs:659-660` 红条未动——修补
  两个调用点（`structure_ops.rs:842`、`service/learning_graph.rs:1287`）
  不消歧，校验器仍拦（消歧只发生在生成门，修补路径靠红条兜底）。
- **TDD 路径**：第一片盲加 `-2` 最小实现，第二片测试抓出新撞名（盲加得
  两个 `foo-2`）驱动成占用集版本——诚实红→绿两片。
- **契约文档**：`docs/contracts/learning-structure-artifacts.md` 1.9 →
  1.10（`:134` 条款拆读、`:145` 警告级段、§7 差异表新增上游 #255 行）。
- 金样零改动（教练 / 评审提示词没有金样，结构提示词模板未动——空操作
  确认）；`goal-decomposition.md:30` 未动（只说形态）。
- **计量**：首编约 3.5 分钟、增量 22–42s；磁盘 46G 持平。
