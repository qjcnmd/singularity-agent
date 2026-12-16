# 开发指南

运行边界与模块归属见[架构说明](architecture.md)，用户安装与配置见[安装与配置](INSTALL.md)。

## 1. 本地启动与调试

前置环境见 `rust-toolchain.toml`、`apps/desktop/package.json` 及[系统要求](INSTALL.md#系统要求)：Windows 桌面端需 Visual Studio Build Tools C++ 与 Git for Windows；Linux 无头构建需 Rust 1.96.0 + `bash` + `git`。

```powershell
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo run -p app --bin singularity-desktop --locked   # 桌面端（改前后端后先从托盘退出再重跑）
cargo run -p app --bin singularity --locked           # 无头 stdio JSON-RPC 入口
```

隔离调试数据目录：PowerShell 设置 `$env:SINGULARITY_HOME = "$PWD/outputs/dev-sandbox"`；Bash / Linux 使用 `SINGULARITY_HOME="$PWD/outputs/dev-sandbox" cargo run -p app --bin singularity --locked`。

## 2. 质量检查与代码格式化

### 选择检查范围

本地用以下命令，`-Check` 校验格式与生成文件，构建仍会生成产物。

```powershell
pwsh -File scripts/check.ps1 -Scope <rust|protocol|desktop|size|arch|all> [-SkipE2E] [-Check]
```

| 影响面 | Scope 与验收 |
| --- | --- |
| 指令、技能、文档、架构图 | `arch -Check` 校验链接、架构引用与静态约束 |
| 工作流脚本、CI | `size`、`arch -Check`，隔离验证受影响的命令及失败路径 |
| Rust | `rust -Check`，Windows 先确保桌面资源已构建 |
| 协议 | 修改 `crates/protocol/src/` 后执行 `protocol` 同步前端类型，复核差异后跑受影响两端 |
| 桌面端 | `desktop`，Windows 含 WebView2 E2E；`-SkipE2E` 仅供迭代排错 |
| 跨端改动或发版 | `all -Check`，核对实际平台与执行项 |

`size`（也包含在 `rust`、`desktop`、`all`）输出规模提示和 `GATE_DECISION`。其中 `review_required`、`pr_required` 只给出路径触发的最低要求。分流前确认差异基线覆盖本次任务；缺少结果时运行 `size`，结合[实际行为风险](../.agents/skills/wf-dev/SKILL.md#按风险验证)决定是否升级。单文件行数上限仍由脚本检查。

桌面 E2E 用 `SINGULARITY_CDP_PORT` 连接 WebView2，支持 `node apps/desktop/e2e/smoke.mjs "--exe=<path>"` 或 `"--packaged=<path>"`。从普通 PowerShell 启动以继承完整 Windows 环境。

### 测试保留与清理标准

* 长期保留能独立发现真实回归的系统行为、跨模块契约和复杂纯逻辑不变量。按风险选择可执行程序黑盒测试、属性测试或最小确定性契约样例。复用现有套件，新增独立场景或依赖按[决策边界](../AGENTS.md#决策边界)处理。
* Rust 黑盒测试放在 `crates/app/tests/`，模块内的确定性测试用 `tests.rs`，属性测试用 `property_tests.rs`，通过 `#[cfg(test)]` 声明独立模块；桌面单测和 E2E 在 `apps/desktop/e2e/`。按断言内容判断价值。临时复现脚本和只绑定内部拆分、偶然阈值或动画参数的探针验证后清理。合并或删除测试前核对原有行为覆盖。
* 仅测试目录可用本地 HTTP SSE 桩与测试 MCP stdio 脚本。涉及应用数据时隔离 `SINGULARITY_HOME` 并在结束后清理。功能验收遵循[模型与验证约束](../AGENTS.md#决策边界)。

## 3. 打包构建与发布

```powershell
npm --prefix apps/desktop run build
cargo build --release --locked -p app --bin singularity-desktop
$targetDirectory = (cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json).target_directory
Get-Item (Join-Path $targetDirectory 'release/singularity-desktop.exe')
```

发布文件为嵌入前端资源的单文件 `singularity-desktop.exe`（更新前先从托盘退出当前实例；本机路径与构建缓存阈值见 `AGENTS.local.md`）。升级 KaTeX / Mermaid 时手测行内/独立/矩阵/错误公式、流程图/时序图/宽图，并在 `prefers-reduced-motion: reduce` 下核查一次。
