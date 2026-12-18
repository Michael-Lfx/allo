# Excel 创建、检查与副本编辑 · 技术方案

## 当前实现

Excel 文件的创建和副本编辑由 [Excel Skill](../../crates/flowy-skills/assets/official/excel/SKILL.md) 通过受管脚本完成。项目只读预检先用 `inspect_office` 取得版本，再用 `excel_preflight` 调用[内置预检脚本](../../crates/flowy-skills/assets/official/excel/preflight.py)。[宿主](../../crates/flowy-agent/src/office_edit/preflight.rs) 只传入已核对版本的文件字节和拟执行操作。预检只模拟单元格赋值、清空和公式设置。工作簿含公式时仍需单独重算和核验。脚本生成的文件没有原生写入日志对应的撤销记录，编辑时应保留原件并另存副本。

## 历史方案与验证记录

以下保留原生工具的实现和验收背景。已移除的文件链接指向原版本。

## Umya 3.1.1 接入范围（2026-12-15）

直接锁定 MIT 许可的 `umya-spreadsheet = "=3.1.1"`，最低 Rust 1.89，工作区使用 1.100。相对 3.1.0，上游变更记录涉及空字符串公式缓存、绘图关系、打印缩放和表格筛选。Umya 仅作为 flowy-agent 的开发依赖，用于回写保真和九种内置格式的对照测试。生产由 Formualizer 解析 A1 地址并检查行列边界，rust_xlsxwriter 生成地址和时间序列值，oxml-opc 负责关系查询与 ID 分配。日期和地区敏感格式保留显式格式串。同一工作簿复用已有格式和内容完全一致的样式记录。公式仍只走 `evaluate_checked`。

同一次文件核验中，锚点提取、日期检查和公式缓存检查共享按工作表和 XML 行顺序构建的只读模型。地址索引用于精确查找，重复地址会阻止交付。编辑器仍独立回读候选副本，图表另行核对关系和缓存。

[回写对照测试](https://github.com/Michael-Lfx/allo/blob/5b25ec14dc3eb975b63ed8411307aa41a876a279/flowy18_wip/crates/flowy-agent/src/office_edit/xlsx/tests.rs)使用同一双表文件执行空操作和单格编辑。Umya 整本保存会重写第二张工作表。生产只在授权范围内修改 OOXML 副本，保留原件保护、图表缓存检查和交付核验。升级时运行 `cargo test -p flowy-agent --locked --lib umya -- --nocapture`，如未授权部件差异消失，需重新评估整个保真矩阵。

独立复杂样本含退款、跨表公式、两个原生图表、图片、命名区域、表格和隐藏行列。两种整本保存均改变 15 个部件，部件名集合不变。Excel 16.0 打开并重算得到 87.5，文本缓存 `001`、`TRUE` 保持原值。两列一万行内存创建对照使用同机未优化 test 构建，首轮后取三次中位数，rust_xlsxwriter 为 96.02 ms，Umya 为 189.58 ms。该样本只测写入字符串和数字并生成 ZIP，不代表端到端耗时。继续使用 rust_xlsxwriter 创建工作簿和图表。

## 当前实现 · Formualizer 单引擎（2026-12-15）

创建、编辑、只读预检和文件回读统一调用 [Formualizer 适配层](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/engine.rs)。所有构建都依赖同一套解析和计算库。旧版计算器及两个可选构建开关已经移除，`--no-default-features` 也使用 Formualizer。

| 职责 | 实现与边界 |
| --- | --- |
| 公式计算 | [函数清单](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/formula_functions.rs) 开放 40 个函数。支持数值、文本、布尔和日期时间序列。每本最多 1,024 个公式，每个区域最多 50,000 个坐标，累计最多 200,000 个引用，空白格也计入预算。 |
| 依赖和保护 | 使用同一套 [Formualizer 语法树检查](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/static_refs.rs)。编辑已有单区域 `MEDIAN` 工作簿仍须验证源缓存，保护对应公式及下游。 |
| 文件与外观 | rust_xlsxwriter 负责创建。OOXML 编辑器按授权范围修改副本，保留无关部件。图表引用和缓存单独校验。 |
| 金额与缓存 | [跨文件金额精度](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/precision.rs) 保留整数分与币种校验。[缓存核验](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/formula_cache.rs) 从文件读取输入，重算后检查结果类型和值。缺失缓存、共享公式和未支持的公式无法通过交付门禁。 |

构建执行 `cargo build -p flowy-desktop --release --locked`。验证时串行运行 `cargo test -p flowy-agent --locked --lib -- xlsx formula cross_file` 及 Windows 上的 [真实 Excel 重算脚本](../../scripts/verify-excel-office.ps1)。脚本对公式、24 小时销售日报、图表和第三方副本进行独立重算。生产路径不启动 Excel。跨平台构建、发布包体积和内存增量需另行实测。

### 调用约定

- 创建时使用同名列类型与单元格对象，如 `{"time":"09:05:00"}`、`{"duration":"36:20:00"}`、`{"datetime":"2026-12-15T09:05:00"}`。日期系统采用 1900，日期序列 60 仍拒绝。
- 工作簿的 `styles` 字典定义命名样式，工作表的 `layout` 支持 default_style、row_styles、ranges、row_heights、merges、autofit、freeze_columns、conditional_formats 和 charts。覆盖顺序为默认、列、行、区域、单格。合并区域不能遮住数据。
- 图表示例为 `{"kind":"column","at":"E2","series":[{"name":"销售","categories":"明细!A2:A5","values":"明细!C2:C5"}]}`。支持 column、line 和单系列 pie，数据来自等长的连续列。
- 编辑使用 set_style、set_column_width、set_row_height、merge_cells、unmerge_cells、set_freeze_panes、set_conditional_format、add_chart、update_chart、remove_chart。更新图表须传检查得到的 chart_id 和完整 chart。样式作用于已有单元格。按对象检查影响范围，复杂图表、计算链、透视缓存或外链无法证明安全时拒绝相关更改。加密、宏和签名保护仍保留。
- 创建和编辑的 validate_only 均在落盘前核验候选。最终核验从文件重新读取公式、缓存、日期、合并区域和图表引用。继续要求 verify_artifact 和 publish_file。缓存重算复用当前引擎，真实 Excel 重算属于额外的独立验收。

## 附录 · 历史构建方案与验收记录

> 下方保留双引擎阶段原文。历史开关、回退命令和原有路径仅供追溯。


## 通用办公版 · 2026-12-15

创建使用 rust_xlsxwriter，编辑采用 OOXML 局部补丁。Formualizer 只计算经过白名单检查的内存单元格。默认构建继续使用原计算器，待全平台回归及体积门槛通过后再切换。

| 能力 | 默认 | xlsx-formualizer |
| --- | --- | --- |
| 时间、日期时间、跨天时长、样式、柱状图、折线图和饼图 | 支持 | 支持 |
| 公式 | 原有 11 个函数 | 原有函数及条件统计、逻辑、日期时间、精确查找和舍入，共 40 个 |
| 结果 | 数值 | 数值、文本、布尔、日期时间序列 |
| 编辑 | inspect_office 获取 revision，edit_xlsx 创建副本 | 同左，允许扩展公式 |

### 调用约定

- 创建时使用同名列类型与单元格对象，如 `{"time":"09:05:00"}`、`{"duration":"36:20:00"}`、`{"datetime":"2026-12-15T09:05:00"}`。日期系统采用 1900，日期序列 60 仍拒绝。
- 工作簿的 `styles` 字典定义命名样式，工作表的 `layout` 支持 default_style、row_styles、ranges、row_heights、merges、autofit、freeze_columns、conditional_formats 和 charts。覆盖顺序为默认、列、行、区域、单格。合并区域不能遮住数据。
- 图表示例为 `{"kind":"column","at":"E2","series":[{"name":"销售","categories":"明细!A2:A5","values":"明细!C2:C5"}]}`。支持 column、line 和单系列 pie，数据来自等长的连续列。
- 编辑使用 set_style、set_column_width、set_row_height、merge_cells、unmerge_cells、set_freeze_panes、set_conditional_format、add_chart、update_chart、remove_chart。更新图表须传检查得到的 chart_id 和完整 chart。样式作用于已有单元格。按对象检查影响范围，复杂图表、计算链、透视缓存或外链无法证明安全时拒绝相关更改。加密、宏和签名保护仍保留。
- 创建和编辑的 validate_only 均在落盘前核验候选。最终核验从文件重新读取公式、缓存、日期、合并区域和图表引用。继续要求 verify_artifact 和 publish_file。缓存重算复用当前引擎，真实 Excel 重算属于额外的独立验收。

### 构建与验收

在工作区串行运行。扩展版使用 `cargo build -p flowy-desktop --release --locked --features xlsx-formualizer`，回退时使用 `cargo build -p flowy-desktop --release --locked --no-default-features --features xlsx-dependency-analysis`。程序需要重新启动。

Windows 安装 Excel 后运行 [独立重算脚本](../../scripts/verify-excel-office.ps1)。该脚本使用独立临时目录并清理副本，生产路径不调用 Excel。默认启用需通过完整回归、Excel 重算、跨平台构建、可执行文件增量不超过 15 MiB、常驻内存增量不超过 50 MiB 和销售报表预热后预检小于 1 秒。未测量项目不能按通过处理。

## 附录 · 原始设计与历史验证记录

> **当前默认配置**　桌面端和单独构建的 `flowy-agent` 已默认开启 P2。下方首版记录及原计划中的默认值仅供追溯。

> **工作区实施记录 · 2026-12-14**　已接入 P0 的核心路径及 P1 的 `LARGE`。下方计划保留最初设计与验收目标。当前实现以 [函数表与参数限制](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/formula_functions.rs)、[工具链回归](https://github.com/Michael-Lfx/allo/blob/5b25ec14dc3eb975b63ed8411307aa41a876a279/flowy18_wip/crates/flowy-agent/src/xlsx/sales_tests.rs) 为准。P2 未启用，既有工作簿仍须可整表重算。
>
> 创建和编辑可使用 `validate_only=true`，通过时返回 `validated`，能力受限时返回 `blocked`。正常创建或编辑成功后，将返回的 `path` 和 `anchors` 交给 `verify_artifact`。条件统计仅支持纯汉字或数值等值匹配。Excel 16.0 对第 5.1 节原表和副本执行完整重算，两组结果分别为 `78 / 2 / 60 / 3 / 36` 与 `90 / 2 / 72 / 3 / 48`。此记录仅覆盖工具与 Excel 客户端，未验证桌面端对话调度。

> **状态**　📋 计划，2026-12-14。基线为 `0c0c6eaad` 和当前工作区尚未提交的 Excel 编辑实现。
>
> **核心原则**　让调用方在落盘前知道哪些操作能完成。每个交付副本都要能证明指定修改生效、相关公式缓存正确、未授权内容保持原样。

**首个交付目标**是让同一份销售表经过创建、检查、修改、重新打开和交付核验后，按商品统计的数量与金额始终一致。先支持可验证的公式子集，再扩大复杂工作簿的可编辑范围。本方案细化 [Office 公共编辑引擎](office-editing.zh.md) 的 Excel 部分。首版沿用其 D5 与 TC09–11。

### P2 依赖分析实施补充（2026-12-14）

`flowy-desktop` 和 `flowy-agent` 的 Cargo feature `xlsx-dependency-analysis` 默认开启。桌面端统一决定是否启用，工作区其他依赖路径不再隐式打开该功能。开启后仅在工作簿含已有的顶层 `MEDIAN(单个静态引用或区域)` 时进入[依赖检查](https://github.com/Michael-Lfx/allo/blob/5b25ec14dc3eb975b63ed8411307aa41a876a279/flowy18_wip/crates/flowy-agent/src/office_edit/xlsx/dependencies.rs)。`inspect_office` 返回 `requires_dependency_check=true` 时，调用者应先用 `validate_only=true` 检查具体批次。该函数仍不能用于创建或新写入。

1. [静态解析](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/static_refs.rs) 使用 `formualizer-parse 4.4.1`。只接受受限表达式与已审查函数。每条最多 2048 字节，限制嵌套和运算符数量。每个区域最多 5 万坐标，修改前后各最多展开 20 万条引用，包含空白格。
2. 编辑前全表核对已有数值缓存。合并两版反向索引，拒绝变更影响保留公式或其下游的批次。未知函数、动态引用、名称、外链、共享与数组公式、无法独立验证的缓存仍阻塞。
3. 当前实现对保留项做独立数值核验。只接受数值和空白组成且至少有一个数值的区域。原公式和缓存不回写，摘要 `formulas_preserved_cache_verified` 单列数量。候选副本和正式核验仍检查全部公式缓存，不提供跳过核算的差异凭证。
4. [X13 回归](https://github.com/Michael-Lfx/allo/blob/5b25ec14dc3eb975b63ed8411307aa41a876a279/flowy18_wip/crates/flowy-agent/src/office_edit/xlsx/tests.rs) 可用 `cargo test -p flowy-agent --locked --lib xlsx` 运行。追加 `--no-default-features` 验证回退。
5. 桌面端用 `cargo build -p flowy-desktop --locked --no-default-features` 构建回退版本。当前默认 feature 仅有 P2。重新构建并重启后生效。

## 1. 背景与核心痛点

销售表任务曾连续四次尝试写入 `probe_formula_support.xlsx`，分别在 `T!C2` 遇到 `SUMIF`、`COUNTIF`、`LARGE`、`COUNTA`。每次遇到首个不支持的函数就返回，四轮全错后停止，正式文件从未创建。此时没有产物可供 [核验修复预算](../../crates/flowy-agent/src/verify/repair_budget.rs) 处理。

1. **能力发现依赖试写。** 创建工具列出了部分函数约束，编辑工具只声明 `set_formula`。检查结果的五个操作共用一个布尔值，无法解释某个候选公式能否计算。
2. **求值丢失文本。** 创建和编辑的输入适配器均把文本折叠为 `FormulaCellKind::Text`。创建时连表头也用空串占位。即使解析器识别了 `SUMIF`，也无法判断某行商品是否为“美式”。
3. **阻塞原因和成功证据粒度不足。** 编辑前后均整表求值。任一不支持的公式都可能阻塞无关改动。当前候选检查只重开包，无法独立证明目标单元格和公式缓存都正确。

| 场景 | 当前行为 | 首版验收目标 |
| --- | --- | --- |
| 新建销售表 | 首个未知函数打断调用 | 一次预检列出所有可定位的能力缺口，支持限定条件统计 |
| 检查已有表 | 能分页查看部分内容，整表求值决定可编辑性 | 分开返回读取能力、工作簿限制和本次操作判定 |
| 修改单价 | 重算整表，写入有变化的缓存 | 重开候选并核对明细、跨表合计及未改内容 |
| 其他页含未知公式 | 整批拒绝 | 首版保留拒绝并给出位置，后续经依赖证明再按范围放行 |
| 写入后日志提交失败 | 文本错误可能被当作可重试 | 明确目标可能已存在，禁止盲目重放 |

## 2. 方案全景与架构设计

```mermaid
flowchart TD
    subgraph Tools["flowy-agent 工具入口"]
        C["create_xlsx"] --> P["解析请求与只读预检"]
        I["inspect_office"] --> R["受限读取与版本快照"]
        E["edit_xlsx"] --> R
        R --> P
    end
    subgraph Excel["共享 Excel 计算与比对"]
        F["函数定义与参数约束"] --> P
        P --> D{"能否完成请求"}
        D -->|"受限或仅预检"| H["返回能力或定位问题"]
        D -->|"允许写入"| M["构建最终模型并重算"]
        M --> B["生成内存候选"]
        B --> V["独立回读与差异核对"]
    end
    subgraph Host["宿主写入和交付"]
        V -->|"通过"| W["受控写入与日志提交"]
        W --> A["verify_artifact 绑定落盘内容"]
        A -->|"满足交付门禁"| O["publish_file"]
    end
```

- **范围**　只改 `flowy-agent` 内的 Excel 适配、共享求值、Office 工具响应和编辑核验。沿用现有工具名、路径守卫、受控写入、版本检查及交付门禁。
- **非目标**　不调整 Router 分派、熔断阈值、审批或自动重规划。不接入外部计算服务，不自动改用脚本、重建原表或原地覆盖。首版不支持宏、签名、加密、外部引用、动态数组和任意 Excel 函数。
- **不变量**　编辑只创建新副本。所有预检无文件、无写入日志、无交付凭据。任何失败均不得把缺失缓存补零、把公式替换成常数或宣称已核验。普通字符串即使以 `=` 开头也按文本保存。

## 3. 核心设计与模块规范

### 3.1 责任分配与单一能力来源

```text
| 落点 | 改动与边界 |
| --- | --- |
| [公式解析器](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/formula_expr_parser.rs) 同级模块 | 用 Rust 枚举及静态定义表维护函数名、参数形状、限制和求值分派。解析时先解析到枚举，求值使用穷尽匹配 |
| [创建入口](../../crates/flowy-agent/src/xlsx/mod.rs) 与 [创建适配](../../crates/flowy-agent/src/xlsx/formula.rs) | 从定义表生成工具说明，传递真实表头、文本和数据行位置，保留原有锚点与范围 |
| [检查与编辑](../../crates/flowy-agent/src/office_edit/xlsx.rs) | 返回静态能力与当前源表限制。按顺序模拟五种操作，输出预期差异清单。预览截断绝不进入求值输入 |
| [共享求值器](../../crates/flowy-agent/src/verify/ooxml_spreadsheet_checks/formula_cents_eval.rs) | 统一空白、文本、布尔、数字、公式的输入，保留循环、精度和资源限制，提供带位置的失败类型 |
| [候选核验](../../crates/flowy-agent/src/verify/edit.rs) 与 [正式核验](../../crates/flowy-agent/src/verify/mod.rs) | 前者对内存字节做独立比对，后者对实际落盘文件生成正式报告。两者共享断言，候选不消耗正式修复次数 |
```

函数定义表同步生成 `create_xlsx`、`edit_xlsx` 的简短描述和 `inspect_office` 的 `formula_support`。保留原有 `editable`、`restrictions` 和 `capabilities.set_formula: bool`，不改变字段类型。布尔值表示源表允许尝试该操作，具体参数仍需预检。新增 `formula_support.version: u32`、`functions: string[]`、`limits: object`，限制必须列明参数类型、范围形状、舍入位数和小计代码。只公布通过创建、编辑、核验三条路径测试的能力。

### 3.2 无写入预检

在 `create_xlsx` 与 `edit_xlsx` 的参数中增加可选 `validate_only: boolean`，默认 `false`。正常调用也执行同一套检查，无须先额外调用一次。保留写工具的权限分类与现有授权检查。预检路径必须在调用写入钩子前返回，宿主不得将该结果计入已写文件、WAL 进度或可发布对象。

1. 校验请求、路径和资源预算。编辑先核对源字节 SHA256 与目标不存在，再解析工作簿。检查页的 `sheet`、`range` 和分页只限制展示，不能排除其他页的依赖。
2. 解析全部候选公式，按语法树识别函数和引用，避免把引号中的函数名当作调用。先收集独立的语法与能力错误，再对可求值请求执行整表求值。存在上游错误时不生成大量派生错误。
3. 按工作表顺序、行、列和操作序号输出问题，最多 16 条。第 17 条起置 `truncated=true`，预算耗尽时明确返回未完成。预检成功只表示本次快照通过计算检查，实际写入必须重新检查版本、权限和目标占用。

示例为仍有不支持函数的请求。显式预检成功执行时用普通结果返回 `status=blocked`，正常写请求则通过工具错误通道返回相同诊断，保持 `is_error=true`。参数无法解码、越权或宿主异常始终走错误通道。

```json
{
  "status": "blocked",
  "stage": "preflight",
  "side_effect": "none",
  "issues": [
    {"code":"UNSUPPORTED_FORMULA","sheet":"T","cell":"C4","function":"LARGE","next_action":"change_formula"},
    {"code":"UNSUPPORTED_FORMULA","sheet":"T","cell":"C5","function":"IFERROR","next_action":"change_formula"}
  ],
  "truncated": false
}
```

`status`、`stage`、`side_effect` 为必填字符串枚举，`issues` 为数组，`truncated` 为布尔值。每项必含 `code` 和 `next_action`，可带 `sheet`、`cell`、`function` 及从 1 开始的 `operation_index: u32`。仅向当前已授权调用者返回必要位置。日志仅记错误码、阶段、计数与耗时，不写入单元格内容、公式、原始参数或 XML。测试应覆盖模型最终收到的工具消息，防止序列化后只剩通用错误文本。

### 3.3 公式能力扩展顺序

先让 `FormulaCellKind::Text` 携带原始文本，求值阶段通过借用或索引取值。创建取真实列名，编辑解析共享字符串与内联字符串，正式核验从文件读取同一逻辑值。保留真正空白、空字符串、数字零及布尔值的区别。解析参数时支持引号内的逗号、双引号转义、含空格的工作表名与绝对引用。对不能可靠解析的表达式返回明确限制。

| 批次 | 允许的输入 | 边界与结果 |
| --- | --- | --- |
| F0 回归 | 原有四则、跨表、`SUM`、`AVERAGE`、`MIN`、`MAX`、`ABS`、`ROUND`、`SUBTOTAL` | 保持现有舍入与小计限制，文本保留后不得改变原数值用例 |
| F1 条件统计 | `COUNTIF(range, criteria)`、`SUMIF(range, criteria, sum_range)` | 首批限定非空中文商品名精确匹配或同类型数值相等。范围为有界矩形，求和区域同形且为数字或空白。拒绝通配符、条件运算符、隐式类型转换和未覆盖的大小写规则 |
| F1 非空计数 | `COUNTA(range)` | 单个有界区域，区分空白与实际存储的空文本，包含零与布尔值。无法保真表示的空文本先拒绝 |
| F2 排名 | `LARGE(range, k)` | 数值区域，正整数常量 `k`，重复值按出现次数参与排序。越界报错。返回第 k 大数值，不能据此直接承诺商品名排名 |

F1 的中文条件先限定为纯汉字字面量或指向相同类型文本的单个单元格。混合文本、数字文本和无法证明比较语义的输入返回 `UNSUPPORTED_CRITERIA`。不支持的同名函数变体必须在能力说明中写清楚。后续用独立客户端对照样本逐项扩大范围。`IFERROR` 需要区分可捕获的表格错误和宿主不支持的能力，暂不开放。

沿用公共引擎的文件、XML 和展开单元格上限。对范围扫描另设每次请求共享的访问预算，建议初值 100 万次单元格访问，含跨表递归与重复区域，基准测试后调整。使用受检算术计算区域面积，先扣预算再迭代，禁止按极大稀疏地址直接分配矩阵。超限返回 `EVALUATION_LIMIT`，不得以部分结果通过。

### 3.4 编辑事务与核验

```mermaid
sequenceDiagram
    autonumber
    participant W as 调用方
    participant I as inspect_office
    participant E as edit_xlsx
    participant V as 核验器
    participant S as 受控存储
    W->>I: 检查源表
    I-->>W: 版本、操作能力与限制
    W->>E: 源版本、操作批次与新路径
    E->>E: 复核版本并构建最终模型
    alt 能力受限或仅预检
        E-->>W: 返回判定和位置，零写入
    else 正常编辑
        E->>V: 原始快照、预期差异与候选字节
        V-->>E: 回读断言结果
        alt 断言通过
            E->>S: 写前保护、原子新建与提交
            S-->>E: 提交结果和副作用状态
            E-->>W: 已提交路径或待核对状态
            opt 提交成功
                W->>V: verify_artifact 核验落盘副本
                V-->>W: 绑定摘要的正式报告
            end
        else 断言失败
            E-->>W: 拒绝写入并定位差异
        end
    end
```

**差异清单。** 从原始快照和操作构造预期值，避免从写入结果反推预期。首版拒绝同批次重叠目标，明确标记冲突操作。`set_range` 必须为矩形，`append_rows` 以按序模拟后的最后内容行为准，`clear_cell` 保留样式。普通字符串不得转成公式，共享字符串不得连带改动其他引用。沿用合并区域、保护和派生部件限制。

**独立回读。** 重新解析候选字节，检查每个目标的类型、值、公式和样式，单独核对受影响的跨表缓存。未改 ZIP 部件比较解压字节摘要，已改工作表仅允许目标、必要的范围元数据和有依据的缓存变化。未改区域的值、样式、关系和未知扩展必须保留。使用独立预期值和客户端重算样本检验共享求值器，避免同一个算法自证正确。

**提交与交付。** 沿用 [编辑入口](../../crates/flowy-agent/src/office_edit/mod.rs) 的受控写入和原子新建。保留现有 `status=ready` 与 `verification_required=true` 的兼容语义，工具描述改为“已创建副本，仍需正式核验”。增加 `revision_before`、`revision_after`，均为带 `sha256:` 前缀的字符串。正式报告必须绑定实际落盘摘要、路径、任务及契约版本，文件变化后失效。编辑目标已存在时禁止覆盖，修复需要新的合法副本路径，无法满足原契约时停止并报告。

| 阶段与合法迁移 | 进入条件 | 终态或下一步 |
| --- | --- | --- |
| `preflight` → `validated` / `blocked` / `candidate` | 请求与快照已读取 | 仅预检通过或被阻塞时本次调用终止，正常请求继续 |
| `candidate` → `blocked` / `committing` | 整表重算、候选生成与回读 | 任一失败零写入，通过才申请写入保护 |
| `committing` → `blocked` / `reconcile` / `ready` | 写入结果已返回 | 确认未创建可终止，已创建但未提交或结果未知须核对，提交成功返回 |
| `ready` → `verified` / `unverified` | 另行调用正式核验 | 只有 `verified` 可进入现有发布门禁。失败沿用核验预算，原报告不跨版本复用 |

`validated`、`blocked`、`reconcile` 和 `ready` 为工具调用终态。`verified`、`unverified` 为本次交付判定。`reconcile` 禁止自动重试，先按日志与摘要确认事实。不得将预检或候选失败计入正式核验修复轮数。

| 稳定错误码 | `next_action` | `side_effect` |
| --- | --- | --- |
| `UNSUPPORTED_FORMULA`、`UNSUPPORTED_CRITERIA` | `change_formula`，附函数与限制 | `none` |
| `UNSUPPORTED_WORKBOOK_FEATURE`、`EVALUATION_LIMIT` | `report_limitation`，附阻塞位置或预算 | `none` |
| `INVALID_CELL_REFERENCE`、`OVERLAPPING_EDITS` | `fix_arguments` | `none` |
| `REVISION_CONFLICT` | `inspect_again`，不得套用旧版本定位 | `none` |
| `DESTINATION_EXISTS` | `choose_new_path`，先核对交付约束 | `none` |
| `CANDIDATE_MISMATCH` | `stop_and_report` | `none` |
| `COMMIT_FAILED` | `reconcile_output` | `created` 或 `unknown` |

`side_effect` 描述本次业务文件写入。保留现有权限与审批错误码，禁止把宿主拒绝转为普通参数错误。未归类异常保留原有失败码，无法确认写入状态时按 `unknown` 处理。

### 3.5 后续兼容扩展的启用条件

整表重算首版继续执行公共方案 TC11。第二阶段只允许**依赖关系可完整解析且语义已审查的确定性函数**进入保留名单。完全未知函数、动态引用、名称解析失败、外部依赖、共享或数组公式、无法维护的计算链和派生缓存继续阻塞。不能仅凭函数拼写或工作表不同推断互不影响。

1. 在修改前后分别构建跨表引用及区域反向索引，取两图的并集，从实际变更集合求传递影响范围。范围必须包含当前空白坐标，追加行也要检查是否落入原公式引用范围。
2. 仅当保留公式及其依赖、缓存、下游均可证明不受影响，且原缓存存在并满足基线要求，才允许原样保留。涉及无法重算的受影响公式、图不完整或超预算时拒绝。禁止用“客户端稍后重算”放行。
3. 正式核验增加“原样保留且未重算”的证据类型，限定为编辑差异核验。若交付要求包含整表数值正确性，仍须完整重算。正式核验尚未支持区分时保持首版策略。启用前同步修订公共方案 D5 与 TC11，单独评审。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| D1 | 能力发现 | 共用函数定义表和可选只读预检 | 反复创建探测文件会消耗执行轮数并可能留下无关产物 |
| D2 | 计算兼容性 | 先实现明确限定的条件统计并独立对照 | 只加函数名无法恢复已丢失的商品文本，也容易产生错误统计 |
| D3 | 未知公式 | 首版整表拒绝，后续只放行有依赖证明的保留项 | 跳过求值会留下过期缓存，整表重建可能丢失原有结构 |
| D4 | 核验 | 内存候选与正式落盘分开检查 | 只重开压缩包无法证明单元格正确，预检直接签发报告会绕开交付门禁 |
| D5 | 恢复 | 按写入事实决定能否再次调用 | 统一重试可能重复创建文件，增加熔断次数无法解决能力缺口 |

## 5. 验收标准与验证矩阵

### 5.1 可复算样例

`明细` 第 1 行为商品、数量、单价、金额。第 2 至 4 行依次为“美式、2、12”“拿铁、1、18”“美式、3、12”。D 列为同一行数量乘单价。`汇总!A2` 为“美式”。把 `明细!B4` 从 3 改为 4，另存副本。下表的独立常量是自动测试断言，禁止从待测求值器生成。

| 汇总公式 | 创建后 | 编辑后 |
| --- | ---: | ---: |
| `=SUM(明细!D2:D4)` | 78 | 90 |
| `=COUNTIF(明细!A2:A4,A2)` | 2 | 2 |
| `=SUMIF(明细!A2:A4,A2,明细!D2:D4)` | 60 | 72 |
| `=COUNTA(明细!A2:A4)` | 3 | 3 |
| `=LARGE(明细!D2:D4,1)`，仅 F2 | 36 | 48 |

### 5.2 交付批次

| 批次 | 实施内容 | 放行条件 |
| --- | --- | --- |
| P0-A | 能力表、诊断透传、无写入预检、修正成功描述 | X01–X03。即使尚未新增函数也能一次说明阻塞原因 |
| P0-B | 文本值贯通、F0 回归、F1 条件统计与非空计数 | X04–X06。创建、编辑与正式核验同时支持后再公布 |
| P0-C | 候选差异回读、提交状态、交付摘要绑定 | X07–X11。与前两批一起构成首版 |
| P1 | F2 排名、资源基准、扩大条件语义 | X12，新增语义逐项补充正反例 |
| P2 | 受限依赖分析与正式核验升级 | X13。独立开关默认关闭，回退时恢复整表拒绝 |

| 编号 | 测试路径 | 可断言结果 |
| --- | --- | --- |
| X01 | 遍历函数定义表和五种操作，检查工具说明、检查响应和真实执行 | 无声明漂移。支持样例通过，越界变体稳定拒绝 |
| X02 | 用首轮探测公式及两个未知函数调用预检，再提交相同写请求 | 在同一响应中定位所有未支持项，顺序稳定。调用方收到错误码和位置，预检无文件、WAL 或发布记录 |
| X03 | 预检成功后修改源文件，另测占用目标路径 | 分别为 `REVISION_CONFLICT` 和 `DESTINATION_EXISTS`。原件与已有目标均不变 |
| X04 | 执行销售样例，分别检查工作簿 XML、预览、正式核验和客户端重算 | 公式保留，数值逐项符合上表，源文件 SHA256 不变 |
| X05 | 比较共享字符串、内联字符串、真实表头、超 256 字符文本、空白、零与布尔值 | 预览截断不影响计算。空白与零不混淆，布尔参与非空计数 |
| X06 | 测试同形跨表引用、无匹配、区域错位、通配符、混合类型、循环与除零 | 无匹配合计为零，非法输入准确分类。原有舍入、小计和跨表回归通过 |
| X07 | 分别执行五种操作，加入共享文本、合并单元格、样式、重叠及中途错误 | 合法操作仅改变允许范围，非法批次零写入，清空保留样式 |
| X08 | 故意篡改候选目标值、跨表缓存、非目标样式或无关部件 | 包仍能打开也必须拒绝，返回 `CANDIDATE_MISMATCH` |
| X09 | 模拟目标创建竞争、落盘后日志提交失败和未知写入结果 | 不覆盖已有文件，已创建或未知进入核对状态，无重复副本及错误发布 |
| X10 | 候选通过后替换落盘副本或更改契约版本 | 旧报告不可发布，预检和候选不消耗正式修复预算 |
| X11 | 其他页含未知函数，仅改无关文本。另测超大区域、外部引用、受保护工作簿 | 首版明确阻塞位置或限制，原件不变，无成功副本 |
| X12 | 验证 `LARGE` 并列、越界及重复大区域扫描 | 并列按次数计，越界拒绝，预算超限可预测停止 |
| X13 | 保留名单函数分别无关、直接依赖、跨表间接依赖、追加落入空白引用区 | 仅无关且证明完整的样本可保留，保留项原文及缓存不变，关闭开关后恢复 X11 |

### 5.3 验证梯子与回退

1. 在 `flowy18_wip` 运行 `bun scripts/check-fast.mjs`。串行执行 `cargo test -p flowy-agent formula --locked`、`cargo test -p flowy-agent office_edit --locked` 和 `cargo test -p flowy-agent --test verify_auto_repair_budget --locked`，逐项确认实际执行数大于零。新增测试命名应能被对应过滤器选中。
2. 从工具注册入口跑 X01–X11，覆盖真实序列化、写入钩子、核验和发布拒绝。用程序生成的小型夹具和独立预期值，避免引入用户工作簿。
3. 用 `pwsh` 在 `flowy-gpui-e2e` 的 `-DataMode IsolatedDir` 下执行销售样例、含中文长路径的副本编辑和失败恢复。核对原件摘要、日志与输出数量，结束立即清理隔离目录。用本地 Excel 重开副本并强制重算，记录客户端版本、结果与修复提示，未执行的项目标记待验。
4. 提交前在仓根运行 `bun flowy18_wip/scripts/verify-touched.mjs`。如发现计算不一致，撤下相关能力声明并同步禁用求值分派，恢复明确拒绝。保留原件与已生成副本，旧报告不得作为新版本通过依据。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**　本文件为独立新增的 Excel 专项方案，首次成稿无旧版正文。[Office 公共编辑引擎原稿及其历史附录](office-editing.zh.md) 保持原文，历史要求继续以该文件为准。

### A. 故障原始错误摘录

```text
Error: T!C2: unsupported Excel function SUMIF
Error: T!C2: unsupported Excel function COUNTIF
Error: T!C2: unsupported Excel function LARGE
Error: T!C2: unsupported Excel function COUNTA
CYCLE_GUARD_TRIPPED: consecutive all-error turns reached 4/4
```

### B. 代码基线与验证边界

- [创建渲染入口](https://github.com/Michael-Lfx/allo/blob/5b25ec14dc3eb975b63ed8411307aa41a876a279/flowy18_wip/crates/flowy-agent/src/xlsx/render.rs) 在生成字节前计算公式缓存。[通用写入入口](../../crates/flowy-agent/src/office_write.rs) 将渲染失败转为工具错误。
- [现有编辑测试](https://github.com/Michael-Lfx/allo/blob/5b25ec14dc3eb975b63ed8411307aa41a876a279/flowy18_wip/crates/flowy-agent/src/office_edit/xlsx/tests.rs) 已包含共享字符串、跨表重算、清空保留样式及非法批次。新增用例沿用这些夹具，保留现有拒绝断言。
- 本文的批次、接口、预算初值和验证矩阵均为拟实施设计。新增编辑源码当前属于工作区改动，后续提交需包含相应源码与公共方案，确保相对链接在目标分支有效。
