# ac13 replay fixtures — gd.no_schedule 误击「执行计划」的归档产物

来源（provenance）：ac10 真机核验（2026-12-04）建内行课「数据库事务隔离级别与
MVCC」时，知识结构生成 3 次运行 9 轮全败、其中 5 轮死于 `gd.no_schedule` 对
「执行计划」（EXPLAIN plan，数据库领域核心词）的子串误击。四份 JSON 是当时
goal-decomposition（知识结构）调用的原始模型输出（`response` 字段剥离首尾后
解析得到的顶层 JSON 对象，逐字节未改写），归档自
`%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/snap/observation/learning-live/2026-12-04/calls.jsonl`
（ts 字段为归档调用时间戳；证据报告见
`docs/tracker/learning-advanced-course-probe/assets/ac10-live-check-2026-12-04.md`，
票见 `docs/tracker/learning-advanced-course-probe/tickets/ac13-schedule-redline-domain-words.md`）。

| 文件 | 归档 ts | 触红字段路径 | 触红原句（节选） |
| --- | --- | --- | --- |
| `ac13-run1-a1-audience.json` | 1796316556559 | `domain.audience` | …能读**执行计划**的后端工程师与数据库使用者。 |
| `ac13-run1-a3-excludes.json` | 1796316666508 | `domain.excludes[1]` | 查询优化器与**执行计划**选择 |
| `ac13-regen-a1-block-note.json` | 1796317079314 | `blocks[19].note` | 从**执行计划**读出访问路径与索引使用情况… |
| `ac13-regen-a3-notes.json` | 1796317232734 | `spines[7].key_points[2]`、`blocks[46].note`、`edges[49].note` | 系统视图与**执行计划**的读数 / 读出**执行计划**里的扫描方式… / **计划**输出里的扫描与回表信息… |

（第二轮运行 6 条调用是网关确定性缓存对第一轮的逐字节重放，见 ac10 报告
「缓存重放」节，不另立夹具；`ac13-run1-a3-excludes.json` 里 `domain.excludes`
属主干定义面，报告引作「a3 查询优化器与执行计划选择」。`ac13-regen-a1` /
`ac13-regen-a3` 对应报告「补传 proficiency 后」那轮的 a1 / a3。`edges[49].note`
「计划输出里的…」当时同样触红但报告未逐字引用，一并入夹具。）

约束：这些夹具归 ac13 所有，用于回放证明——修前四份产物过 `validate_structure`
必带 `gd.no_schedule`，修后（「计划」收窄为排期语境命中）零 `gd.no_schedule`。
不要改动其它票拥有的 `ac6-replay-*.json` 夹具。
