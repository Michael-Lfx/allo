# ac3 Step 1 隔离实机复现取证报告（2026-12-03）

## 结论速览

| 指标 | 上午真机现场 | 复现 Run 1 | 复现 Run 2 |
| --- | --- | --- | --- |
| 耗时 | 239.0s | 190.7s | 92.3s |
| LLM 调用数 | 71 | 45（`generate` 30 + `repair` 13 + 2 重试） | 19（`generate` 18 + 1 重试） |
| 累计输入字符 | 2,271,407 | 1,207,290 | 325,179 |
| 坏 JSON 触发 | `ls_patch_activities` 2 次（col 7477） | `ls_patch_activities` 2 轮 × 2 次（col 4272 / col 822） | `ls_patch_activities` 1 轮 × 2 次（col 4970） |
| 核心拉长元凶 | 黑盒（当时无轮次日志） | **`scope_boundary_hit` 反复打回 + 7 次 `ls_set_section_manifest` 抖动** | 无 `scope_boundary_hit`，坏 JSON 恢复后 18 轮结束 |

## 三大实锤发现（全部推翻或修正了事前猜测）

### 发现 1：`ls_patch_activities` 坏 JSON 不是因为「5 题太大」，而是双层嵌套 `{op, activity: {...}}` 100% 漏一个 `}`
- 3 次触发、3 次一模一样的语法错——甚至 **Run 1 Round 20 只有 1 道题、435 字符**，依然在结尾漏掉 `activity` 的闭合 `}`：
  - Run 1 Round 13 (`col 4272`, 2590 chars): `..."evidence": "...叫"}, {"op": "add_activity"...`（缺一个 `}`）
  - Run 1 Round 20 (`col 822`, **435 chars / 仅 1 题**): `..."evidence": "..."}, {"op": "set_estimated_minutes"...`（缺一个 `}`）
  - Run 2 Round 10 (`col 4970`, 3375 chars): `..."position": 4}, {"op": "add_activity"...`（缺一个 `}`）
- **结论**：单纯「限单批 1–2 题」治不了本！根治方向是简化/扁平化 `ls_patch_activities` 参数结构（或在解析层对这种明确的嵌套缺 `}` / schema 歧义做受控收敛，减少嵌套层级）。

### 发现 2：同轮原样 `round_retry` 100% 撞服务端缓存，原地重放同一个坏 `call_id`
- 3 次 `round_retry` 全部在 `0.5s–2.3s` 内返回与前一次**完全相同的 `call_id` 与完全相同的报错列**：
  - `call_00_TKmH43OZHHQNyOpzlvCJ5225`（10.0s → 0.63s 复现 col 4272）
  - `call_00_wa8LJ938moOnwAMGLqxQ3546`（2.8s → 0.50s 复现 col 822）
  - `call_00_mKYKS9b9iDtqKx6l1y6G4588`（13.6s → 2.31s 复现 col 4970）
- 而紧随其后的 `round_feedback`（往消息尾追加一条 user 反馈）立即破缓存并在下一轮恢复正常。
- **结论**：对坏 JSON 参数，同轮原样重发在开启服务端缓存的网关上完全无效；要么直接走 `round_feedback`（零浪费），要么给重试请求带缓存破除。

### 发现 3：45–71 轮滚雪球与百万输入字符的真凶是 `scope_boundary_hit` 死磕 + 频繁重调 `ls_set_section_manifest`
- Run 1 从 Round 7 开始命中 `scope_boundary_hit`，之后一直到 Round 29 `ls_finish` 仍被同一条 `scope_boundary_hit` 挡回：
  - 模型在 `generate` 环里重复调用了 **7 次 `ls_set_section_manifest`**（Rounds 3, 8, 15, 21, 22, 23, 27），并背着膨胀到 48.6KB 的历史连续尝试改正文；
  - 切入 `repair` 环后，上下文瞬间从 48.6KB 归零到 3.9KB，虽然中途因 Round 3 漏 SVG 被拒一次，但最终在 `repair` 第 11–12 轮彻底消除 `scope_boundary_hit` 成功发布。
- Run 2 未触发 `scope_boundary_hit`，总耗时仅 92.3s / 19 calls / 325k chars（输入仅为 Run 1 的 27%、上午 71 轮的 14%）。
- **结论（ac3 Step 2 精准靶点）**：
  1. 简化 `ls_patch_activities` 嵌套结构（消除双层 `}}` 漏闭合）；
  2. 坏 JSON 跳过撞缓存的原样 `round_retry`（直走 `round_feedback`）；
  3. `generate` 环增加「连续同 `audit_danger_codes` 无进展提前结束，转入干净上下文的 `repair` 环」+ 核查 `scope_boundary_hit` 反馈是否精准点名违规句段与 `ls_set_section_manifest` 重复调用守卫。
