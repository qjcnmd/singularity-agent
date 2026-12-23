# Windows 原生桌面验收

## 准备同一版本

在待测工作树根目录启动独立 PowerShell。先执行 `pwsh -File scripts/qa-env.ps1 -Action status`。同工作树的 `prepare` 会从当前工作树调用 Cargo 构建产物并记录工作树归属与进程身份（清理同工作树上次环境），`launch` 会先核对归属再停旧启新。已有其他任务时各命令（`prepare`/`launch`/`status`/`inspect`/`cleanup`）统一指定相同的 `-StateFile`（若自定义根目录，也须在每次命令中传相同的 `-QaParentDir`）。并行构建用独立的 `CARGO_TARGET_DIR`，保持各终端配置一致。

```powershell
$qa = pwsh -File scripts/qa-env.ps1 -Action prepare -BuildProfile release-fast -Tooling | ConvertFrom-Json
if ($LASTEXITCODE -or !$qa.qaHome) { throw '隔离环境准备失败' }
```

纯性能对比或交付包验证使用 `pwsh -File scripts/qa-env.ps1 -Action prepare -BuildProfile release-fast`（不带 `-Tooling`），记录版本、配置、窗口尺寸、缩放和负载；比较改前改后的响应时间、帧间隔或资源占用，覆盖首次、重复操作与回到空闲。

## 真实窗口（默认走 Rune 内置 `--inspect-socket`）

常规实机旅程、真实模型交互、界面核验与截图**默认使用 Rune 内置的 `--inspect-socket` 实时控制管道**，无需外部桌面驱动 CLI。带 `-Tooling` 准备的环境在 `launch` 时会自动挂载当前用户专属命名管道（`inspectPipe`），通过 `-Action inspect` 直接与运行中的真实窗口通信（毫秒级、不抢焦点、不依赖屏幕坐标）：

1. 后台运行 `pwsh -File scripts/qa-env.ps1 -Action launch`，等待输出 `QA_READY`。发 `quit` 正常退出后，等该进程输出 `QA_EXITED ... exitCode=0` 再同目录重开核查恢复（异常退出与主动 `cleanup` 的强制清理目的不同，勿混用）。
2. 用 `-Action inspect` 执行单步调用或 `-BatchFile <steps.json>`（同一管道连接内连续跑完多步，几秒完成）：

```powershell
# 单步示例：等控件出现 / 查询树 / GPU 直接回读截图
pwsh -File scripts/qa-env.ps1 -Action inspect -Method wait -ParamsJson '{"key":"sidebar-settings","timeout":10}'
pwsh -File scripts/qa-env.ps1 -Action inspect -Method find -ParamsJson '{"role":"button"}'
pwsh -File scripts/qa-env.ps1 -Action inspect -Method snap -ParamsJson "{`"path`":`"$($qa.qaRoot.Replace('\','/'))/home.png`"}"
```

常用方法：`hello`、`tree`、`tree.diff`、`find`、`input`（`{"events":[{"type":"tap","key":"..."}]}` / `focus_key` / `type` / `key`）、`action`、`wait`（支持 `key`/`text`/`idle`/`frame`/`timeout`，优先用条件等待而非硬 sleep）、`snap`（支持 `rect` 裁剪）、`window.resize`、`window.appearance`（`scheme`: `light`/`dark`/`system`）、`a11y.audit`、`record.start`/`record.stop`、`quit`（`{"confirm":true}`）。

验收按具体用户结果判断，启动就绪、操作生效与持久化恢复须各有对应证据（`find` 有时正是为了确认 `Esc` 后弹层已消失）。涉及模型或工具时在隔离 `qaWs` 用真实模型走正常工具链：例如用户意图是“看见缩略图”，终点就是截图里能看到实际图像像素、点击打开大图、折叠/展开与重启后仍可读，而非只看占位符；模型图标须走完设置、保存提供商、正常重启、核查各展示入口、清空再保存，并用旧配置核查兼容；交互检查覆盖输入框继续输入、`Esc` 后核对面板及取消压缩确认，并核对 `qaHome/logs/singularity.log`（上次日志保留在 `qaRoot` 下）。仅当改动直接涉及 Windows 中文输入法（IME）、系统原生文件弹窗或系统 DPI 缩放等 OS 外壳行为时，才需要真实桌面手测。

## 重放与连续观察

使用启用了 `tooling` 的构建。先关闭同一 `qaHome` 的窗口并等进程退出。重放可写入偏好和业务数据，比较前后效果时用独立环境并核对首帧。以下示例从默认界面按 `Ctrl+B`，按时间顺序观察侧栏过渡。按目标修改操作、时间和裁剪区域，先从全图或树确认目标。预置 `picker`、`settings`、`rail` 会跳过入场，测入场时从关闭状态触发。

```powershell
$env:SINGULARITY_HOME = $qa.qaHome
$capture = New-Item -ItemType Directory -Path (Join-Path $qa.qaRoot ([guid]::NewGuid()))
Push-Location $capture.FullName
try {
    '[{"t":0.05,"type":"key","name":"b","ctrl":true}]' | Set-Content input.json -Encoding utf8NoBOM
    & $qa.exe --script input.json --frames 24 --fps 60 --scale 1 --strip motion.png --crop 0,0,320,160 --cols 4 --snap end.png --tree tree.json --trace trace.jsonl
    if ($LASTEXITCODE) { throw '重放失败' }
} finally {
    Pop-Location
}
```

用 `tree.json` 或 `inspect -Method find` 中的 `key` 定位控件。按从左到右、从上到下的顺序查看拼图并对照输入时点、最终图、树与追踪，确认动作确实生效。虚拟时钟下的画面用于检查变化轨迹，实际卡顿需实机测量。

## 收尾

只保留必要的脱敏局部画面或数据。退出本次进程，在工作树运行 `pwsh -File scripts/qa-env.ps1 -Action cleanup`，复查 `status`、进程与 `qaRoot` 已清理。关闭此次专用终端，避免沿用临时环境变量。
