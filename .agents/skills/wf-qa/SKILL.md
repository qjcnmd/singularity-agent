---
name: wf-qa
description: Singularity 真实模型探索式实机 QA：派独立空白上下文 QA 子代理在隔离 SINGULARITY_HOME 下启动 Tauri v2 WebView2 桌面端，通过 playwright-cli 连接 WebView2 CDP 实时读界面像真人一样操作并调用真实模型，支持应用生产代码改动自动验收与手动 /wf-qa 全应用摸底。
disable-model-invocation: true
---

# 真实模型探索式实机 QA

## 1. 调度方式：独立 QA 子代理

* 由主代理启动 **1 个独立空白上下文的 `self` 子代理**（`Role: "Exploratory QA Tester"`；优先选用当前环境可用的轻量快模型，无则用默认模型）执行实机操作，避免开发者视角惯性，也不让快照占满主会话上下文。
* **派发前准备**：主代理确认 `apps/desktop/dist/index.html` 与 Cargo 目标目录下的 `debug/singularity-desktop.exe` 已对应当前源码（缺失或过期则先构建）。
* **简报内容**：只传入 ① 执行模式与用户视角目标（**模式 A** 写 2～3 句本次应用改动与关联主流程；**模式 B** 写全应用摸底或用户指定重点，不附源码实现细节）；② 要求按本技能与 `AGENTS.local.md` 默认真实模型执行并返回白话报告。

## 2. 隔离启动与清理（零污染真实数据）

1. **搭建隔离环境**：运行 `pwsh -File scripts/qa-env.ps1 -Action prepare`（在 `$env:TEMP\singularity-qa-<id>` 下建 `home/` 与带示例 Git 仓库的 `workspace/`，仅复制 `~/.singularity/config.json`，分配空闲 CDP 端口并写入 `$env:TEMP\singularity-qa-state.json`）。
2. **常驻拉起桌面端**：在 `run_command` 中设 **`IsDaemon: true`** 运行 `pwsh -File scripts/qa-env.ps1 -Action launch`（隔离 `SINGULARITY_HOME` 会派生独立单实例锁与 `$qaHome\webview`，不触碰 `%APPDATA%` 与用户日常实例）。看到 `QA_READY` 后读取 state JSON 里的 `port` / `qaRoot` / `qaHome` / `qaWs`，连上 CDP 后经 `window.__TAURI_INTERNALS__.invoke('desktop_rpc', { request: { method: 'workspace.add', params: { root: qaWs } } })` 登记工作区（避开系统文件夹弹窗）。
3. **收尾必做（完成判据）**：先用 `read_file` 看完关键截图；再用 `manage_task(kill)` 结束常驻任务，随后运行 `pwsh -File scripts/qa-env.ps1 -Action cleanup` 确认临时目录、状态文件与 `.playwright-cli` 残留全部清空。

## 3. 实时界面探索（泛化不写死选择器）

* **操作纪律**：每次执行 `playwright-cli` 前先 `Set-Location $qaRoot`，让 `.playwright-cli\` 快照落在临时目录内。Windows 上非 daemon 命令退出会顺带结束 `playwright-cli` 守护进程，因此每批命令开头先执行 `playwright-cli -s=qa attach --cdp="http://127.0.0.1:$port"`，再按 `--raw snapshot` 实时发现控件与入口（同名按钮加 `exact: true`，切换控件先看 `[expanded]`）。
* **WebView2 与脚本要点**：多行或含引号的 `run-code` 写入 `$qaRoot\*.js` 用 `run-code --filename=...` 调用并用 `return` 返回结果；截图统一在 `run-code` 内用 `page.screenshot({ path, timeout })`（避免 `playwright-cli screenshot` 挂起）；`attach` 后优先用 `role` / `text` 或正则定位控件；窄窗检查在同一 `run-code` 内 `setViewportSize` 后立即核查并截图。
* **真实模型与等待**：在模型选择器选中 `AGENTS.local.md` 指定的真实模型（无则选用已配置的可用模型）；等待回复结束以停止按钮出现后消失（`getByRole('button', { name: /停止/ })`）为准。
* **模式 A（`wf-dev` 自动验收）**：围绕本次应用生产代码改动及受影响的关联老流程，覆盖正常操作、取消/中断、重复点击、异常边界与 `playwright-cli reload` 刷新持久化；涉及界面/弹窗改动时同步核查交互期布局抖动（流式更新、数字跳宽、展开折叠导致控件移位）与键盘焦点。
* **模式 B（手动 `/wf-qa` 全应用摸底）**：按真实使用旅程逐项探索——新建任务与模型/推理档位切换 → 真实工具读写改文件与 `Changes` diff → 右侧工具轨（运行状态 / Changes / 任务清单 / 后台任务；Context 展开、`Compact → Confirm` 取消及短对话触发“无需压缩”提示）→ 编辑历史消息回退与分支切换 → 左侧主导航设置弹窗（外观 / 模型等）→ 纯键盘核心路径（`Tab`/`Esc`/`Enter` 开关弹窗与菜单、焦点不丢失不被困）→ 交互期布局抖动、刷新恢复、窄窗（`760x600`）与默认窗口（`1440x960`）布局，以及快照中新出现的可见入口。

## 4. 实证核查与收口

* **三项必查实证**：① `playwright-cli -s=qa console`（核查控制台错误与警告）；② `$qaHome\logs\singularity.log`（核查后端异常日志）；③ 关键状态与窄窗截图通过 `read_file` 亲自看图核查裁切、重叠或错位。
* **子代理回报格式**：返回简明中文清单——已测路径、确认的功能缺陷（触发步骤 + 实际/预期 + 日志或控制台证据）、视觉/布局观感提醒、临时环境已清空确认。
* **主代理处理**：收到报告后先对照源码核实疑似缺陷与观感提醒，区分真实缺陷与预期行为/误判后再修复或汇报；确认的功能缺陷直接修复并复测受影响路径；若暴露系统级不变量缺口，按 [测试保留与清理标准](../../../docs/development.md#测试保留与清理标准) 评估并询问用户是否补入 `apps/desktop/e2e/smoke.mjs`；纯视觉/动效观感项写明手测步骤交用户判断。
