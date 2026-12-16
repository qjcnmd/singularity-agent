---
name: wf-qa
description: Singularity 独立实机验收。用隔离环境和真实模型验证受影响的用户旅程、失败恢复、持久化与界面表现，支持全应用探索。
---

# 从用户操作验证结果

主代理确认待测程序已按当前源码构建，向空白上下文 QA 代理提供版本、用户目标和受影响场景。QA 代理独立选择操作路径。使用本机约定的真实模型，缺失时选已配置可用模型。

## 选择场景

从正常操作走到用户可见结果，再选最可能失效的相邻操作。对照改动涉及的状态，选择有意义的场景。

* 异步操作中切换任务、打开设置或连续点击，检查迟到的结果和错误是否仍归属原对象。
* 运行中停止、重试，核对界面、实际文件和后续操作。涉及持久化时刷新或重启后核对恢复结果。
* 界面变动检查键盘路径、焦点、布局跳动和窄窗，亲自查看关键截图。
* 全应用探索沿新建任务、模型切换、工具读写、差异查看、历史编辑与分支、设置、恢复走完整旅程，按观察到的异常深入。

## 隔离执行

无头专属场景用临时 `SINGULARITY_HOME`、示例工作区和真实 `singularity` 的 stdio RPC 复验，结束后停止本次进程并清理临时目录。

桌面端在待测工作树根目录运行以下命令。先用 `status` 确认同一工作树的隔离环境可用，保持各进程的临时目录配置一致。

1. `pwsh -File scripts/qa-env.ps1 -Action prepare` 准备隔离配置和示例 Git 项目。后台运行 `pwsh -File scripts/qa-env.ps1 -Action launch`，等到 `QA_READY`。
2. 用 `pwsh -File scripts/qa-env.ps1 -Action status` 获取实际端口、会话名、`qaRoot`、`qaHome`、`qaWs`。在 `qaRoot` 下用 `playwright-cli -s=$sessionName attach --cdp="http://127.0.0.1:$port"` 连接 WebView2。后续命令沿用会话名，用 `--raw snapshot` 发现当前控件。可通过桌面 RPC `workspace.add` 登记示例目录（参数 `root` 取 `qaWs`）。
3. 经真实界面完成任务，核对模型回复、工具结果或错误详情，检查控制台和 `qaHome/logs/singularity.log`。
4. 成功或失败均先保留必要的脱敏证据，再清理本次环境。断开本次 Playwright 会话，返回工作树根目录运行 `pwsh -File scripts/qa-env.ps1 -Action cleanup`，确认隔离进程、状态文件和临时目录已清理。

报告实际版本、已测路径、异常的复现步骤与预期差异、未测项和清理结果。修复后重走触发路径。
