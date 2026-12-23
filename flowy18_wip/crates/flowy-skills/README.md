# Flowy 内置技能回归记录

## 资源清单

以 [Anthropic Skills 固定提交](https://github.com/anthropics/skills/tree/c82f95bc9d46711013adb11f692bcd915f559ce0/skills) 为参考。客户端清单见 [official-skills.json](assets/official-skills.json)。docx、pptx、pdf 使用本地版本 2.0.1，其余六项使用 2.0.0，另保留 find-skills 和四项创作技能。Excel 仍使用 flowy/excel 存储用户设置，技能名为 xlsx。旧版已安装记录不会因从默认清单移除而被主动删除。

| 技能 | 随附内容与许可处理 |
| --- | --- |
| xlsx、docx、pptx、pdf | 重写操作说明，按需选取带 Apache-2.0 许可的辅助脚本和批注模板。保留各目录 LICENSE.txt 和 NOTICE.txt。未引入上游 Office schema 集合 |
| canvas-design | 设计说明及 48 个 TTF。字体附各自的 OFL 文本，未纳入缺少对应许可文件的 IBMPlexSerif 和 InstrumentSerif |
| theme-factory | 主题说明、10 份主题和展示 PDF。字体名仅供选择，不自动下载 |
| frontend-design、internal-comms | 设计指引、写作示例与本地交付约束。与前两项设计技能一样保留 Apache-2.0 许可和来源声明 |
| doc-coauthoring | 无单独许可文件，采用 Flowy 原创流程说明 |

不额外分发第三方图标库。图标由受管运行环境提供，导出作品时需核对所选图标的许可。更新内置资源时同步修改版本、脚本授权范围、归属和测试。三份 pages.py 及三份 convert.py 各自保持一致，使每项技能可独立落盘。

## 本地验证

在 Windows x64 受管环境中将 Python、Pandoc、soffice.com 加入当前子进程 PATH，使用该环境的 Python 运行以下命令。脚本只处理自行生成的样例。首行输出临时目录，versions.json 保存版本，checks.jsonl 保存命令参数、耗时、退出码和输出。故意损坏的 PDF、重复目录和错误公式预期返回非零。

```powershell
python -B scripts/check-builtin-skills.py
cargo test -p flowy-skills --locked
cargo test -p flowy-agent -p flowy-agent-core --lib --locked -- skill_tools prompt_graph managed_shell tools::adapter
```

另将 FLOWY_TEST_RUNTIME 指向解包后的 Windows x64 runtime 目录，可运行下列测试验证仅核心环境下的已安装脚本和中文路径。

```powershell
cargo test -p flowy-agent --locked real_bundled_preview_without_office -- --ignored
```

| 输入 | 复核产物 |
| --- | --- |
| 两张销售表和一张除零样例 | final.xlsx 中合计为 360，源文件字节不变，错误单元格 A1 明确报告 |
| 含修订、表格和图片的中文报告 | report.md 与 accepted.docx 保留确认文字，report.pdf 可逐页渲染 |
| 十页演示文稿 | 缩略图、deck.pdf 和十张顺序预览。需另行检查图标和遮挡 |
| 十二页混合合同 | 第 2 页为图片，mixed 保存逐页记录、预览摘要及提取图，filled.pdf 字段值为 360，combined.pdf 末页为原第 12 页 |
| 大图扫描页附带页眉或页码 | 三项技能均保留边缘文字并生成待检查预览。正文区有有效文字或只有小图的对照页不额外渲染 |
| Ocean Depths 与 Work Sans | poster.png 为 800 × 1000，核对主题色和幻灯片标题色 |
| doc-coauthoring.md、internal-comms.md、frontend-design.md | 文件内含输入和验收标准。分别在隔离会话中激活对应技能，核对批准原句和未决日期、周报事实、网页离线布局与键盘操作。生成输入不代表通过模型验收 |

## 人工验证边界

在隔离的客户端数据目录中分别测试无组件、仅核心就绪、手动安装、取消和恢复。首启不自动下载。仅核心就绪时普通 Excel 分析应继续。转换、重算、接受修订和 PPT 缩略图缺少 LibreOffice 时应立即提示不可用，用户从设置手动安装后可重新发起。先拒绝预览授权，再用无视觉支持的模型尝试。两次都应保留本地文件，明确未完成视觉检查。真实模型测试须另获授权。

启用视觉后，每批最多四页，先核对来源 PDF 的 SHA-256 和页码，再审批。混合模式只传无有效文本层的页。修改文档后用新目录重渲染。金额、编号和日期存疑时标记待核实。模型转录不会写入 PDF 文本层。
