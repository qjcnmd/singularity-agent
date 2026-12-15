---
name: wf-qa
description: Singularity 真实模型探索式实机 QA：派独立空白上下文 QA 子代理在隔离 SINGULARITY_HOME 下启动 Tauri v2 WebView2 桌面端，通过 playwright-cli 连接 WebView2 CDP 实时读界面像真人一样操作并调用真实模型，支持高风险改动自动验收与手动 /wf-qa 全应用摸底。
---

# 真实模型探索式实机 QA

## 1. 调度方式：独立 QA 子代理

* 由主代理启动 **1 个独立空白上下文、具备命令执行与读图能力的子代理**（`Role: "Exploratory QA Tester"`）执行实机操作，避免开发者视角惯性，也不让快照占满主会话上下文。
* **派发前准备**：主代理确认 `apps/desktop/dist/index.html` 与 Cargo 目标目录下的 `debug/singularity-desktop.exe` 已对应当前源码（缺失或过期则先构建）。
* **简报内容**：只传入 ① 执行模式与用户视角目标（**模式 A** 写 2～3 句本次改动与关联主流程；**模式 B** 写全应用摸底或用户指定重点，不附源码实现细节）；② 要求按本技能与 `AGENTS.local.md` 默认真实模型执行并返回白话报告。

## 2. 隔离启动与清理（Worktree 隔离，零污染真实数据）

1. **搭建隔离环境**：运行 `pwsh -File scripts/qa-env.ps1 -Action prepare`。脚本按当前仓库/worktree 规范路径哈希生成隔离状态文件（`$env:TEMP\singularity-qa-state-<hash>.json`），在 `$env:TEMP\singularity-qa-<id>` 下建 `home/` 与示例 Git `workspace/`，仅复制 `config.json`，并写入 `port`、`qaRoot`、`qaHome`、`qaWs` 与隔离会话名 `sessionName`（`qa-<hash>`）。
2. **后台常驻拉起桌面端**：以非阻塞后台常驻进程运行 `pwsh -File scripts/qa-env.ps1 -Action launch`（隔离 `SINGULARITY_HOME` 会派生独立单实例锁与 `$qaHome\webview`，不触碰用户日常实例）。看到 `QA_READY` 后读取状态 JSON 中的字段，连上 CDP 后经 `window.__TAURI_INTERNALS__.invoke('desktop_rpc', { request: { method: 'workspace.add', params: { root: qaWs } } })` 登记工作区（避开系统文件夹弹窗）。
3. **收尾必做（完成判据）**：先查看关键截图确认无视觉缺陷；再终止后台桌面进程，随后运行 `pwsh -File scripts/qa-env.ps1 -Action cleanup` 确认临时目录、状态文件与 `.playwright-cli` 残留全部清空。

## 3. 实时界面探索与核心入口选择器映射

* **操作纪律**：每次执行 `playwright-cli` 前先 `cd "$qaRoot"`，让 `.playwright-cli\` 快照落在临时目录内。每批命令开头执行 `playwright-cli -s=$sessionName attach --cdp="http://127.0.0.1:$port"`，再按 `--raw snapshot` 实时发现控件（同名按钮加 `exact: true`，切换控件先看 `[expanded]`）。
* **WebView2 与脚本要点**：多行或含引号的 `run-code` 写入 `$qaRoot\*.js` 用 `run-code --filename=...` 调用并用 `return` 返回；截图在 `run-code` 内用 `page.screenshot({ path, timeout })`；窄窗检查在同一 `run-code` 内 `setViewportSize` 后立即核查并截图。
* **真实模型与等待**：在模型选择器选中 `AGENTS.local.md` 指定的真实模型（无则选用已配置可用模型）；等待回复结束以 `getByRole('button', { name: '停止当前回合' })` 出现后消失为准。

| 区域 / 入口 | 稳定定位方式（已对照 `apps/desktop/src/components/` 与 `e2e/smoke.mjs`） |
| --- | --- |
| 新建任务 / 搜索 | `getByRole('button', { name: /在 .* 新建任务/ })`、`getByRole('button', { name: '新建任务', exact: true })`、`getByRole('searchbox', { name: '搜索任务' })` |
| 输入区 / 发送 / 停止 | `getByLabel('任务说明')`、`getByRole('button', { name: '发送消息' })`、`getByRole('button', { name: '停止当前回合' })` |
| 模型与推理强度 | 模型选择触发按钮 → `getByRole('dialog', { name: '模型与推理强度' })`、`getByLabel('推理强度')` |
| 顶栏右上角状态面板 | `getByRole('button', { name: '展开状态面板' })` → `getByRole('complementary', { name: '状态面板' })`（含上下文进度条、`.compact-button`「压缩 → 确认压缩上下文」、未提交改动、`getByRole('list', { name: '待办清单' })`、`section[aria-label="后台命令"]`） |
| 文件与代码差异栏 | `getByRole('complementary', { name: '文件' })`、`.turn-changes-card`、`getByRole('tab', { name: /^改动/ })` |
| 左下角设置弹窗 | `getByRole('button', { name: '设置', exact: true })` → `getByRole('dialog', { name: '设置' })` → `getByRole('navigation', { name: '设置分类' })`（外观 / 模型 / 联网搜索 / 自定义指令 / Skills / MCP）→ `getByRole('button', { name: '关闭设置' })` |
| 消息编辑与分支 | `getByRole('button', { name: '编辑消息' })`、`getByLabel('编辑消息内容')`、`getByRole('button', { name: '上一个分支' })` / `'下一个分支'` |

* **模式 A（`wf-dev` 自动验收）**：围绕本次改动及受影响的关联主流程，覆盖正常操作、取消/中断、重复点击、异常边界与 `playwright-cli reload` 刷新持久化；涉及界面/弹窗改动时同步核查布局抖动与键盘焦点。
* **模式 B（手动 `/wf-qa` 全应用摸底）**：按真实使用旅程逐项探索——新建任务与模型/推理档位切换 → 真实工具读写改文件与差异查看 → 顶栏右上角“展开状态面板”（上下文 / 压缩 → 确认 / 未提交改动 / 任务清单 / 后台任务；短对话触发“无需压缩”提示）→ 编辑历史消息回退与分支切换 → 左下角“设置”弹窗（外观 / 模型 / 联网搜索 / 自定义指令 / Skills / MCP）→ 纯键盘路径（`Tab`/`Esc`/`Enter`）→ 布局抖动、刷新恢复、窄窗（`760x600`）与默认窗口（`1440x960`）。

## 4. 实证核查与收口

* **三项必查实证**：① `playwright-cli -s=$sessionName console`（核查控制台错误与警告）；② `$qaHome\logs\singularity.log`（核查后端异常日志）；③ 亲自打开关键状态与窄窗截图核查裁切、重叠或错位。
* **子代理回报格式**：返回简明中文清单——已测路径、确认的功能缺陷（触发步骤 + 实际/预期 + 日志或控制台证据）、视觉/布局观感提醒、临时环境已清空确认。
* **主代理处理**：对照源码核实疑似缺陷与观感提醒，修复确认的功能缺陷并复测受影响路径；若暴露系统级不变量缺口，按 [测试保留与清理标准](../../../docs/development.md#测试保留与清理标准) 评估并询问用户是否补入 `apps/desktop/e2e/smoke.mjs`；纯视觉观感项写明手测步骤交用户判断。
