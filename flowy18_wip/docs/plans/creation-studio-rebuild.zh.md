# 创作工作台重构

[← 计划索引](README.md)

> **状态**：现行决策（D20–D27）。替换 [成本文档](creation-cost-compliance-mvp.zh.md) 的 D15、D16，以及全局 `production.json`、URL 账本和定妆帧硬门槛。
> **仍然有效**：D1–D14、D17–D19。文本格式仍以 [剧本与小说数据格式](creation-script-format.zh.md) 为准。

## D20–D27

- **D20 表面。** 创作入口仍是 `Section::Creation`。里面是项目架、项目主页（剧集和项目素材库）、单集四步工作台（剧本、资产、分镜视频、合成导出）。不新增第二条对话时间线。改写和改某一镜打开已绑定的项目会话。
- **D21 真源。** 小说、剧本、设定集留在用户可见的作品目录。制作状态在应用数据目录 `creation/studios/{opus_id}.sqlite`。作品目录里不放数据库。媒体字节进 `素材/` 和 `成片/`，库里只存相对路径和内容哈希。公网 URL 不是真源。
- **D22 出片。** 默认路径是参考图加提示词里的 `@` 绑定，然后直接提交视频。上一段尾帧是可选衔接 `continue`，不是提交硬门槛。
- **D23 声音。** 默认打开模型原声。角色音色参考走 TTS，再作为 `reference_audio`。字幕从对白生成，导出时可选烧录。没有对口型验收。
- **D24 单一写入面。** 界面和 Agent 工具只调用 `flowy-production`。花钱仍走工具预执行审批。媒体完成写入唤醒行，下一次项目会话的 `[OpusBrief]` 带上未读唤醒，模型调用 `studio_status` 后清除。
- **D25 许可。** 不复制火宝或 Reveric 的技能原文、提示词和风格词。
- **D26 账号。** 不另做 API Key 页。登录、JWT 和积分沿用 `flowy-auth`。模型来自已登录目录。风格预设存在创作库。
- **D27 能力位。** Seedance、MiniMax-H3、Wan 的时长、分辨率、参考槽和首尾帧互斥由网关声明。顶栏按当前模型禁用非法组合。

## 已关掉的扣费路径

创作页不再调用「只把 HTTPS URL 记在 `StudioSpec`」的直连生成。视频和图片只经由创作库里的任务行，由 `flowy-media-jobs` 提交。`submitting` 且没有上游任务 id 的行在打开库时收成 `submission_unknown`，不会自动再提交。

## 任务阶段

`queued` → `submitting` → `polling` → `downloading` → `saving` → `completed` 或 `failed`。

失败码：`generation_failed`、`delivery_failed`、`submission_unknown`、`recovery_failed`、`interrupted`。有结果 URL 但文件没落盘时走恢复下载，不重新扣费。
