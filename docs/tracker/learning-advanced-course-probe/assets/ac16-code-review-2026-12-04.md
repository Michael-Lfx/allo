# ac16 整体 code-review（2026-12-04，双轴，子代理）

- **对象**：分支 `feat/learn1202-ac16` 的 `818a3e5d8`…`37053f9c6`（四个提交、19 个文件），评审基点
  `877e90dd2`；已快进并回 `feat/learn1202`。
- **方法**：两个独立子代理并行——**规范轴**（仓库文档化规范 + Fowler 坏味道基线）与**合同轴**
  （票面 [`ac16`](../tickets/ac16-graph-lesson-web-source-grounding.md) + [ADR-0021](../../../adr/0021-graph-lesson-reference-sources-web-search-reference-anchoring.md)
  + 两条后续要求）；均为静态评审，不跑 cargo。两轴不合并、不跨轴排序。
- **结果**：0 P0 / 0 P1；修复批 `f2cdd02d4`（fix）与 `f992ed3b5`（refactor）处置如下。修复后测试：
  `flowy-web` 194 / 0，`nomifun-learning` 1383 / 0（1 ignored = 一次性 live smoke），`nomifun-ai-agent` 1237 / 0。

## Standards（规范轴）

已核合规：开关三件套写法与既有 ac 开关一致；新依赖 `reqwest` / `nomifun-net` 均走工作区依赖；
提交规范与人类署名；词表三术语在代码中一致使用；夹具只在 `#[cfg(test)]`；`flowy-web` 作为后端 crate
直接依赖有 `nomifun-briefing` 先例。

| # | 级别 | 发现 | 处置 |
| --- | --- | --- | --- |
| S1 | P2 | 节流锚点写在缓存查找之前，缓存命中也占用 20 s 间隔，与注释「缓存命中不占」矛盾 | 修：先查缓存，锚点只在真正发送时写（`reserve_send_slot`）；加测试 `cache_hit_does_not_consume_the_pacing_slot` |
| S2 | P3 | 补充片段计数把参考来源算进去（图课与传统课互斥，暂不可达） | 修：先滤掉参考来源再计数 |
| S3 | P3 | 注释里环境变量名被断行拆开 | 修 |
| S4 | P3 | 参数打包：7 个散参 / 留痕函数 10–11 个散参 | 修：传 `LessonSourceInput`，留痕改 `LessonSourceJournal` 结构体 |
| S5 | P3 | 重复代码：维基摘录截断与预算函数重复；角色分拣三处重复 | 修：加 `LessonExcerpt::is_reference()`，删内联截断（`generation/lesson.rs` 是穷尽 match，保留） |
| S6 | P3 | 数据标识规范 §4：新留痕文件的 `lesson_id` / `course_id` 未登记 | 不登记，依先例：`id_schema_contract.rs` 只登记库表与库内 JSON 列，`lesson-rounds.jsonl` / `calls.jsonl` 等观测日志都在库外 |
| S7 | P3 | 每课新建维基客户端与取页器 | 修：提升为 `LazyLock` 静态（取页器为带超时的工厂） |

## Spec（合同轴）

已追码验证正确：两条后续要求（百科相关性门、词条合法性门）；off 臂端到端逐字节一致（含留痕）；
40 KB 不可超；缓存不能绕过冷却；参考块只可能出现在图课分支；修复面与生成面同源；披露面与非 agent
兜底不接触参考片段；真零结果仍为 `Ok`；范围外项全部缺席（无界面、无迁移、不绑库、不给模型工具、
结构生长不读资料）。

| # | 级别 | 发现 | 处置 |
| --- | --- | --- | --- |
| P1 | P2 | 30 s 预算是软的：维基检索与摘录串行各 8 s、取页可越过截止，最坏约 46 s | 修：每个网络操作的超时 = min(自身上限, 剩余预算)，检索与摘录之间、每次取页前重查截止；测试用遵守超时的 mock |
| P2 | P2 | 缓存命中占节流锚点（同 S1） | 修（同 S1） |
| P3 | P2 | 闸门与发送之间的竞态：读判定与写锚点在两个锁段 | 修：冷却 / 间隔判定与锚点写入同锁（`reserve_send_slot`）；测试一次间隔内恰一次 `Proceed` |
| P4 | P3 | 检索步跑在「是否有 agent 引擎」检查之前 | 修：引擎检查前移，无引擎不再联网也不留痕 |
| — | 说明 | DuckDuckGo 跳转链接拆包影响全部调用方（含起名门）——正确且必要 | 注释注明调用方现在拿到的是最终 URL |
| — | 说明 | `.edu` / `.gov` 归官方、每页 8 s / 2 MiB 的注释引用了票面没有的数字 | 注释改为「Q53 / Q54 语义下的实现选择」 |

另处置（评审外）：ai-agent 测试夹具一句关于 PostgreSQL 的事实写反，已改为正确陈述。

**小结**：规范轴 7 条（最重 P2 节流锚点），合同轴 4 条（最重 30 s 预算偏软与节流竞态）；除 S6 依先例
不登记外全部修复。
