# Windows 原生桌面验收

## 准备同一版本

在待测工作树根目录启动独立 PowerShell。先执行 `pwsh -File scripts/qa-env.ps1 -Action status`。同工作树的 `prepare` 会从当前工作树调用 Cargo 构建产物并记录工作树归属与进程身份（清理同工作树上次环境），`launch` 会先核对归属再停旧启新。已有其他任务时各命令（`prepare`/`launch`/`status`/`cleanup`）统一指定相同的 `-StateFile`（若自定义根目录，也须在每次命令中传相同的 `-QaParentDir`）。并行构建用独立的 `CARGO_TARGET_DIR`，保持各终端配置一致。

```powershell
$qa = pwsh -File scripts/qa-env.ps1 -Action prepare -Tooling | ConvertFrom-Json
if ($LASTEXITCODE -or !$qa.qaHome) { throw '隔离环境准备失败' }
```

性能复验使用 `pwsh -File scripts/qa-env.ps1 -Action prepare -BuildProfile release-fast`（不带 `-Tooling`），记录版本、配置、窗口尺寸、缩放和负载。在相同条件下比较改前改后的响应时间、帧间隔或资源占用，覆盖首次、重复操作与回到空闲。需要 Rune 追踪时单独加 `-Tooling`，说明采集开销。

## 真实窗口

后台运行 `pwsh -File scripts/qa-env.ps1 -Action launch`。等到 `QA_READY`，用 status 的 pid 定位窗口，确认目标控件已可用后用原生桌面工具操作。涉及模型或工具时打开 qaWs 示例项目，核对模型回复、工具结果、文件及 qaHome/logs/singularity.log。正常关窗后再 launch 可复查恢复，上次日志在 qaRoot 下。超时核对本次进程和日志。输入法、窗口焦点、系统缩放与实际流畅度在真实窗口验证。

## 重放与连续观察

使用启用了 `tooling` 的构建。先关闭同一 qaHome 的窗口并等进程退出。重放可写入偏好和业务数据，比较前后效果时用独立环境并核对首帧。以下示例从默认界面按 Ctrl+B，按时间顺序观察侧栏过渡。按目标修改操作、时间和裁剪区域，先从全图或树确认目标。预置 picker、settings、rail 会跳过入场，测入场时从关闭状态触发。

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

用 `tree.json` 中的 key 定位控件。例如展开侧栏后将输入换成 `[{"t":0.05,"type":"tap","key":"sidebar-settings"}]`，按弹窗位置调整裁剪并延长采样直到稳定。若控件尚未加载、不可用或重放未触发目标，转真实窗口复验。

在 `$capture.FullName` 核对本次产物。按从左到右、从上到下的顺序查看拼图并对照输入时点、最终图、树与追踪，确认动作确实生效。检查每一阶段的位置、透明度和内容，异常处放大或缩短采样间隔。命中与焦点另用实际输入验证。长旅程可用窗口录像，模型支持视频时核对实际采样是否覆盖短过渡，否则提取连续帧。虚拟时钟下的画面用于检查变化轨迹，实际卡顿需实机测量。

## 收尾

只保留必要的脱敏局部画面或数据。退出本次进程，在工作树运行 `pwsh -File scripts/qa-env.ps1 -Action cleanup`，复查 status、进程与 qaRoot 已清理。关闭此次专用终端，避免沿用临时环境变量。
