# ac10 真机检查报告——基础声明输入、课程行持久化与重生成补传（2026-12-04）

## 取证方法

- **快照**：`snap.sh`（只读 `VACUUM INTO` 拷贝活库 + 三个 work-root 绑定文件改写）生成隔离快照 **S** =
  `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/snap`；冻结二进制
  `%LOCALAPPDATA%/Temp/ac-live-probe/bin/nomicore-after-r2.exe`（2026-12-03 23:03 构建，size
  268,937,216，含迁移 073）首启即对 S 跑迁移（pre-start 读数：两列不存在；post-start
  `learner_basis` / `proficiency_statement` 两列在场，`CHECK (… trim <> '')` 生效）。
- **服务**：`<bin> --data-dir <snap> --work-dir <snap> --local --port 3981`，严格串行、同一时刻
  至多一个服务；就绪判据 = `port.json` + `GET /api/learning/courses` 200。步骤 C 完成后 S 冻结
  （此后文件数 941 恒定、零改动），robocopy 复制 S → **S2** =
  `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/snap-regen`（三个绑定文件改写指向 S2、删
  `port.json`；robocopy exit 1–7 按成功处理——初版脚本因 `set -e` 误杀已修正，改写后逐文件
  复核 3/3）。
- **输入逐字**（文件存于临时目录，写入前后均未改动）：GOAL_C（55 字）、BASIS_C（164 字）、
  BASIS_C2（71 字）；provider `0190f5fe-7c00-7a00-8000-000000000201`，model
  `AIPC-deepseek-v4.1-flash`。程度声明按票面省略（NULL）。
- **读数口径**：所有 DB 验证走 bun:sqlite `readonly: true`；prompt 证据取自
  `observation/learning-live/2026-12-04/calls.jsonl`（每行含完整 system/user/response/usage）。
- **计划内偏差（一次，已记录）**：按任务书 B 步「proficiency 省略」的路径在真机上**确定性不可
  生成**（见下「意外 1/2」），为拿到结构产物完成 C/D 取证，在 S 上用**重生成 DTO 自己的
  `proficiency_statement` 字段**补传了一段程度声明（113 字，刻意避开全部 12 个排期语词 marker，
  用「EXPLAIN 输出」替代「执行计划」）。learner_basis 全程未动（重生成不传 = 沿用课程行）。
  该偏差的完整失败史逐字留档（`B-failure-history.txt`）。

## 结论速览

| # | 检查 | 期望 | 观测 | 判定 |
| --- | --- | --- | --- | --- |
| B1 | 建课落行（未生成即持久） | `learner_basis` == BASIS_C 逐字 | 插行即值，POST 响应同步返回；结构生成 3 轮全败**后**课程行仍在、值仍逐字（164 字，`===` 比对） | **PASS** |
| B2 | proficiency 省略 → 列 NULL | 建课时不写、失败不写回 | 建课 NULL；三次生成失败后仍 NULL（写回仅在生成成功且列为空时发生——真机上该路径未触发过，见意外 1） | **PASS** |
| B3 | 结构 prompt 携带声明 | `prerequisite-terrain` prompt 的「学习者基础声明：」行 == BASIS_C 逐字 | 5 次 terrain 调用（L0/L2/L12/L14/L16）全部逐字一致（`===` 比对）；goal-decomposition 模板无基础声明槽位（4 次均为 null，与 ac4 结论一致） | **PASS** |
| B4 | terrain 回执 `learner_basis_assumed` 逐字回显 BASIS_C | 回执 == 声明 | S 上无快照（结构 9 轮全败）不可观测；**同机制在 S2 由 D2 证明**：BASIS_C2 重生成成功后回执逐字回显（71 字 `===`） | **PASS（经 D2 旁证）** |
| C | 首批生长 + 教练 prompt 携带声明 | 批次落库、教练 prompt 带 `基础声明：` | `{kicked:true}` → 157.2 s 终态 done；教练 user prompt「基础声明：资深后端工程师…」逐字（`===`）；评审 prompt 同样带声明且其留痕注记引用了声明内容 | **PASS**（结构缺席偏差见意外 1） |
| D1 | 重生成缺省 = 沿用课程行 | 声明字段不传 → `learner_basis` 仍 BASIS_C | POST 200 `{kicked:true}`；行值不变（`===` BASIS_C）；生成 3 轮=字节级缓存重放失败（14.1 s）；节点 5→5 | **PASS（行）；回执未得证（无新快照）** |
| D2 | 重生成补传 BASIS_C2 | 行更新为 BASIS_C2 + 回执回显 | 行 == BASIS_C2 逐字（71 字）；`terrain.learner_basis_assumed` == BASIS_C2 **逐字**；结构 1 轮通过（2 次调用，118.0 s） | **PASS** |
| D3 | 显式空串 = 清空 | 行 NULL + 回执「纯零基础（未声明）」 | 行 `learner_basis IS NULL`；回执**逐字** = `纯零基础（未声明）`；结构 3 轮通过（6 次调用，343.3 s） | **PASS** |
| E | 501 字 → 400 | 400、行不动、零 LLM | HTTP 400 `Bad request: learner basis is too long`；finish 行 6→6、journal 行 12→12（零任务）；行值不变 | **PASS** |

票面验收「结构生成失败后重生成仍带该声明」由 B1（失败后行值仍在）+ D1（重生成 prompt 仍按
课程行渲染出逐字 BASIS_C——缓存重放恰好逐字节证明了「重生成读课程行」这一事实）+ D2（补传
落行 + 回执回显）共同成立。

## B 读数（建课 + 结构生成）

### 建课响应形状

`POST /api/learning/courses/generate`（`description`=GOAL_C、`course_kind:"learning_graph"`、
`learner_basis`:BASIS_C、`provider_id`/`model`，无 `proficiency_statement`）→ 同步 200
`{success, data:{course, enrollment_id, modules, next_lesson_id, due_review_count,
overloaded_lessons, graph}}`；**CourseDetail DTO 不镜像两列声明**（响应里看不到
learner_basis/proficiency_statement——验证只能走 DB）。结构生成异步后台跑（无显式 kick 字段，
`observation/learning-tasks.jsonl` 出 `structure:<id>:-` begin/finish 行）。

### 结构生成 3 次运行 9 轮全败（逐字留档）

| 运行 | 输入 | 轮次失败原因（`report_head` 逐字摘录） | 终态 |
| --- | --- | --- | --- |
| 运行 1（建课，prof 省略） | 占位程度声明 | a1 `[gd.no_schedule] 出现排期语词「计划」：「已能在单实例上跑通两事务并发脚本并能读执行计划的后端工程师与数据库使用者。」`；a2 `知识结构解析失败（非合法 JSON 对象）：no complete JSON object found; reply is 14745 chars, 0 '{' / 0 '}'…head: "Let me construct the JSON.\n\nGoal: …"`；a3 `[gd.no_schedule] …「查询优化器与执行计划选择」` | failed，217.7 s，6 调用 |
| 运行 2（重生成，仅 provider/model） | 同运行 1（课程行声明） | **字节级缓存重放**：6 条调用 prompt 与响应和运行 1 逐字节相同（`===` 逐一比对），elapsed 0.3–5.3 s | failed，12.5 s，6 调用 |
| 运行 3（重生成 + 补传 proficiency） | 行内声明不变 | a1 `[gd.no_schedule] …「从执行计划读出访问路径与索引使用情况，据此推断可能加锁的范围。」`；a2 截断 JSON（`reply is 1435 chars, 2 '{' / 0 '}'`）；a3 `[gd.no_schedule] …「系统视图与执行计划的读数」` + `[gd.terrain.keys] 未知顶层键「goal_type」「proficiency_statement」` | failed，225.7 s，6 调用 |

**根因**：`gd.no_schedule` 红线按子串扫「计划」，而「执行计划」（EXPLAIN plan）是数据库领域
核心词且 GOAL_C 不含「计划」（goal 豁免不生效）→ 9 轮里 5 轮被它击穿；另有 1 轮纯散文、1 轮
截断 JSON、1 轮地形产物多带键。**网关确定性 prompt 缓存**（ac4 已记录）使「同输入重试」变成
同结果重放——S 上该目标在「proficiency 省略」路径下结构性不可生成。

### 课程行读数（bun:sqlite 只读，`===` 逐字）

| 时点 | learning_goal | learner_basis | proficiency_statement | structure_json |
| --- | --- | --- | --- | --- |
| 建课落行即读（结构未生成） | == GOAL_C（55 字） | == BASIS_C（164 字） | NULL | 无 |
| 运行 1 失败后 | 不变 | **不变（逐字）** | NULL（无写回） | 无 |
| 运行 2/3 失败后 | 不变 | 不变 | NULL | 无 |

## C 读数（首生长批，S 上、结构缺席状态）

- `POST /api/learning/courses/{id}/graph/grow` body `{provider_id, model}` → 200
  `{"kicked":true}`；finish 行 `{"state":"done","elapsed_ms":157234,"llm_calls":2}`（POST→终态
  墙钟 162 s）。教练 prompt 的地形清单/门口两块因无结构为空（代码路径「无结构快照 = 清单为
  空」），**教练 user prompt 第 1 块照常渲染声明**。
- **教练 prompt 基础声明行**：`基础声明：资深后端工程师：多年开发经验，熟练掌握 SQL 与常见关
  系数据库（MySQL InnoDB / PostgreSQL）的日常使用……` ——与 BASIS_C `===` 逐字一致（声明读
  课程行、无回执兜底的 ac10 改动按预期工作）。程度声明行带出的是课程行 prof（S 上此时为
  补传文本；省略路径下此处应为「未声明」）。
- **LLM 调用（2 次，无重试）**：教练 growth_draft 65.4 s（思考 9,362 tok）；评审
  （`REVIEW_LOOP_SYSTEM`，system 含「你是一名概念评审员」）90.5 s（思考 15,489 tok）。
- **评审裁决**：`verdict:"pass"`，无 reject、无 degraded pass；94 条碎片裁决；findings 2 条
  warn 级（其一逐字引用基础声明：「本批按课程语境背景与基线常识处理（基础声明：熟练使用
  MySQL/PostgreSQL、知道事务 ACID、理解锁）」——评审面确实拿到了声明）。
- **落库节点 5 个**（batch `01a23cdb-1113-7df2-81a5-05725a9cede1`，seq 1，status `applied`，
  note「本批把课程入口压到并发操作的时间线、版本历史、快照、读写集合与行级锁五格，先给后续
  写偏斜与 SSI 讲清共同语言。」）；铸入概念登记表 +5（112→117）：事务交错 / 行版本 / 一致性
  快照 / 读写集合 / 行级写锁（每个节点 teaches 恰 1 个新概念，assumes 全部落在
  共享状态/执行单元/互斥锁等常识词）。

### 首批节点清单（S——后续课时生成步骤的取样源）

| lesson_id | 标题 | difficulty |
| --- | --- | --- |
| `01a23cdd-7736-7943-92b5-99a756ed21ec` | 标注两个并发事务的读写交错序列 | 2 |
| `01a23cdd-7736-7943-92b5-99b8bec8e9ef` | 为一行记录构造版本历史 | 2 |
| `01a23cdd-7737-7d12-ab38-e403e5c26fad` | 为一次读取固定一致性快照 | 2 |
| `01a23cdd-7737-7d12-ab38-e413f2563420` | 从并发操作中列出读写集合 | 2 |
| `01a23cdd-7737-7d12-ab38-e420c0051b7f` | 判断同一行的两次更新谁先取得行级写锁 | 3 |

intent/scope 逐字全文在 `C-collect.json`（示例：节点 3 scope「教在读取开始时固定一组数据内
容，并让后续读取只看这组内容；不教快照如何由事务号实现，不教隔离级别差异。」）。

## D 读数（S2 三次重生成；S 冻结未动）

| 检查 | 请求体 | POST | 终态 | 行 `learner_basis` | 回执 `learner_basis_assumed` | 节点数 | 批次表 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| D0（前态） | — | — | — | BASIS_C 逐字 | —（无快照） | 5 | 1 |
| D1 | `{provider_id, model}` | 200 kicked | failed 14.1 s / 6 调用（缓存重放） | **不变（逐字 BASIS_C）** | 无新快照 | 5→5 | 1（不变） |
| D2 | `+learner_basis: BASIS_C2` | 200 kicked | **done** 118.0 s / **2 调用 1 轮过** | **== BASIS_C2 逐字（71 字）** | **== BASIS_C2 逐字** | 5→5 | 1（不变） |
| D3 | `+learner_basis: ""` | 200 kicked | **done** 343.3 s / 6 调用（第 3 轮过） | **NULL** | **`纯零基础（未声明）`（逐字）** | 5→5 | 1（不变） |

D3 三轮的失败原因同样是 `gd.no_schedule` ×「执行计划」：a1 模型**自行改写**了程度声明
（「已能在 MySQL InnoDB 与 PostgreSQL 上复现并发异常并阅读…」——被截断的 40 字之后含
「计划」）、a2「从执行计划输出中读出访问路径与加锁或版本读取线索」，第 3 轮避开全部 marker
后通过。

### 重生成对生长节点的副作用（仅陈述事实）

- 三次重生成（两次成功覆盖 `structure_json`、一次失败）后 `learning_lessons` 计数 5→5→5→5，
  5 个 lesson_id 前后一致，无删除、无新增；`learning_growth_batches` 恒 1 行（batch_id 不变）。
- `learning_structure_mounts` 全程**无行**（本探针从未触发挂载回合，生长也不自动挂载）——
  「mounted vs orphaned」二元不适用；5 个节点始终是未挂到任何结构块的裸节点。S2 上重生成
  前后均无 stale 挂载行需要清理（本来就没有）。
- D2/D3 的成功重生成各自整表替换 `structure_json`（D2：50 块/5 门；D3：63 块/8 门，见下），
  均不触碰节点表；「重生成留下的问题」在本次探针中的形态是：**生长节点与两代结构之间从未
  建立挂载关系**，结构重画后节点既不 orphaned 也不 mounted，而是完全在结构之外。

## E 读数（501 字 400 门）

- 请求：`learner_basis` = 501 字（「基」×501，trim 后仍 501 > 500）。
- 响应：HTTP **400**，`{"success":false,"error":"Bad request: learner basis is too long","code":"BAD_REQUEST"}`。
- 副作用：零——finish 行 6→6、journal 12→12（未起任何任务）；课程行 `learner_basis` 保持
  NULL、`proficiency_statement` 不变、结构快照不变（回执仍为 D3 的「纯零基础（未声明）」）。

## 结构读数（GOAL_C 的 MVCC 课；S 无结构，以下为 S2 两代成功结构的替身读数）

### D2 结构（声明 = BASIS_C2「数据库内核开发者」，1 轮过）

- 50 块 / 84 边 / 8 主干；档位 basic **15** / advanced **33** / expert **2**；门位标签块 **4**。
- 五门逐字（G1–G4 hard、G5 self_check）：
  - **G1**「能在给定一条记录的多个版本与一个事务快照标识时，依据 InnoDB read view 或
    PostgreSQL snapshot 的可见性规则逐版本判定可见性，并指出该判定与当前读/锁等待的边界。」
  - **G2**「能把一段并发执行抽象为由事件集合、读写对象标记和偏序关系组成的数学对象，并检查
    该抽象是否覆盖所有事件且关系自洽。」
  - **G3**「能在有向图中表示事件间的依赖或冲突关系，判定图是否有环，并在无环时给出一个拓扑
    序作为串行化的候选。」
  - **G4**「能写出一阶逻辑量化的正确性陈述（如“对所有满足某条件的历史，存在一个等价串行历
    史”），并对给定反例判定该陈述为假。」
  - **G5**「能把 ANSI SQL 隔离级别文本中的现象定义与 InnoDB/PostgreSQL 的可观测行为逐条对
    照，指出至少一处标准文本与实现的差异并给出可复现的观察描述。」
  ——门口整体站在声明「想系统补齐隔离级别的形式化理论」的带上：实现细节（read view/snapshot）
  被当作已会去核验，形式化对象（偏序、拓扑序、一阶逻辑）成为门槛。
- basic 档前 10 块：隔离级别会话配置 / 快照读语句观察 / 当前读语句观察 / 版本链结构识别 /
  读已提交现象复现 / 可重复读现象复现 / 串行化现象复现 / ANSI现象定义对照 / 标准差异观察记
  录 / 快照可见性判定（入口从「会用并观察」起步，无概念解释梯段——高声明的典型档位重排）。

### D3 结构（声明 = 清空 → 纯零基础回执，3 轮过）

- 63 块 / 77 边 / 8 主干；档位 basic **22** / advanced **36** / expert **5**；门位标签块 **12**。
- 八门逐字要点（G1–G4 hard、G5–G8 self_check）：**G1**「能在电脑上创建、保存并运行一个最小
  脚本文件，看到输出或报错，并能根据报错定位到具体行。」；**G2** 终端/命令行完整闭环；**G3**
  「能写出并运行含变量、条件分支、循环和函数调用的小程序…」；**G4**「能写出并运行针对单表
  的 SELECT、INSERT、UPDATE、DELETE 语句，以及用 BEGIN、COMMIT、ROLLBACK 包裹两条更新的小
  脚本」；G5 两表筛选连接分组计数；G6 逐条标注两事务交错的版本读取/加锁；G7 业务约束的正反
  交错构造 + 语句级/事务级检查差别；G8 快照隔离/可串行化/写偏斜三术语正反例。
  ——同一目标下零基础梯子从「会跑脚本、会用终端」铺起，与 D2 的门口形成两极对照（全文见
  `D3-structure-dump.json`）。

## 成本线（精确）

计划预估 11 次调用（2+3+2+2+2）。**实际归档 LLM 调用 34 次**（S 存档 20 + S2 新增 14），其中
**13 次为网关确定性缓存重放**（prompt 与响应与先前某次逐字节相同），真实新采样 21 次：

| 阶段 | 调用 | 缓存重放 | 结果 |
| --- | --- | --- | --- |
| B 建课结构（运行 1） | 6 | 0 | 3 轮全败 |
| B 重生成（运行 2，仅 provider/model） | 6 | 6 | 同败（字节级重放） |
| B 重生成（运行 3，补传 proficiency） | 6 | 1（terrain） | 3 轮全败 |
| C 首生长 | 2（教练 1 + 评审 1，零重试） | 0 | pass 落库 5 节点 |
| D1 重生成 | 6 | 6 | 同败（字节级重放） |
| D2 重生成 | 2 | 0 | 1 轮过 |
| D3 重生成 | 6 | 0 | 3 轮过（前两轮 `gd.no_schedule`） |
| E 400 门 | 0 | — | 400，零 LLM |

严格串行、无冒烟、无超时；`--local` 服务共起两次（S 一次、S2 一次），停止后均验证零残留进程、
端口关闭。活库只被只读连接触碰（VACUUM INTO / SELECT）。

## 供后续步骤用的标识

- **课程 id（S 与 S2 同体）**：`01a23ccd-c7f3-7420-93aa-e28b4de10b2c`
- **S 上的 5 个节点 id**（见上文首批节点清单；S = 结构缺席 + 首批 5 节点 + 行内 BASIS_C 逐字 +
  proficiency 补传文本，后续课时生成步骤直接从 S 取样）
- S2 现态（检查结束态）：`learner_basis` NULL、`proficiency_statement` = 补传文本（113 字）、
  `structure_json` = D3 的纯零基础结构（63 块/8 门）、节点 5、批次 1。

## 意外与勘误

1. **GOAL_C（MVCC/事务）在本网关上「省略程度声明」路径确定性不可生成**：9 轮（其中 3 轮为
   缓存重放）无一通过，5 轮死于 `gd.no_schedule` 对「执行计划」的子串误击——「执行计划」是
   该领域核心词，而 goal 豁免只认 GOAL_C 原文里的词（GOAL_C 无「计划」字样）。换措辞绕不开
   模型自由发挥的产物面（块定义、扩写声明都可能含「执行计划」）。这是「领域词汇 × 排期红线
   子串扫描 × 确定性缓存」三者的系统性死锁，不是单次坏采样。
2. **网关确定性缓存的再次确证且更严格**：两次「预期不同」的重生成（运行 2、D1）各 6 次调用
   的 prompt 与响应均与先前运行逐字节相同（`===` 比对），elapsed 从 17–90 s 缩到 0.3–5.3 s。
   推论：同一 (goal, 声明组) 的结构重试永远重放同一失败；只有改变任一 prompt 槽位（goal /
   learner_basis / proficiency / 反馈子句）才能跳出。D2 恰好证明了这一点——BASIS_C2 改变了
   terrain 输出 → decomposition 的输入（含门口清单）随之改变 → 缓存失效 → 1 轮直接通过。
3. **decomposition prompt 的输入含 terrain 产物**（门口清单经它传递，ac4 已推测；本次由缓存
   命中模式反证成立），而 terrain prompt 不含程度声明、decomposition prompt 不含基础声明——
   两个声明的传播路径完全分离。
4. **模型会改写补传的程度声明**：D3 a1 的违规串「已能在 MySQL InnoDB 与 PostgreSQL 上复现并
   发异常并阅读…」并非课程行里的补传原文（原文无任何 marker）——产物里的
   `proficiency_statement` 是模型重写的结果，红线扫的是重写文本。补传原文进 prompt 后仍会被
   模型自由发挥。
5. **`generated_by` 依旧不可信**（ac4 勘误复现）：D2 结构自报「OpenAI GPT-4.1」。
6. **CourseDetail DTO 不镜像两列声明**：建课响应看不到 learner_basis/proficiency_statement；
   真机验证只能走 DB（前端若要回显需另接读面，本票未要求）。
7. **模型扩写程度声明的写回路径（列空 → 写回）在真机未被触发**：它要求「结构生成成功且列仍
   为空」，而结构成功只发生在列已有值的 D2/D3。该路径仅有单测覆盖（票面施工项 2），真机证据
   缺口随本报告记录。

## 取证附件（临时目录，不在仓库）

- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/snap/`：S 快照（`observation/learning-tasks.jsonl`
  4 条 finish、`observation/learning-live/2026-12-04/calls.jsonl` 20 条调用、DB）
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/snap-regen/`：S2 快照（journal 7 条 finish、
  calls.jsonl 34 条 = S 的 20 + D 阶段 14、DB）
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/S-logs/server.log`、`S2-logs/server.log`：完整
  服务端日志（含全部 WARN 级 gate 拒绝逐字 report）
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/B-failure-history.txt`：结构生成 9 轮失败原因逐字汇编
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/C-collect.json`：生长批次节点/批次行/调用全字段
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/D2-structure-dump.json`、`D3-structure-dump.json`：两代结构全量
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/D0-pre.json`、`D1-post.json`、`D2-post.json`、
  `D3-post.json`、`E-post.json`、`E-response.json`：各检查点课程行/回执/节点只读读数
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/call-ledger.json`：34 条调用台账（phase/kind/
  usage/思考 token/声明行比对）
- `%LOCALAPPDATA%/Temp/ac-live-probe/ac10-check/body-create.json`、`body-regen-*.json`、
  `goal-c.txt`、`basis-c.txt`、`basis-c2.txt`、`prof-recovery.txt`：逐字输入
- 冻结二进制：`%LOCALAPPDATA%/Temp/ac-live-probe/bin/nomicore-after-r2.exe`（未动）
