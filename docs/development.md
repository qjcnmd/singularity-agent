# 开发指南

运行边界与模块归属见[架构说明](architecture.md)，用户安装与配置见[安装与配置](INSTALL.md)。

## 1. 本地启动与调试

首次检出执行 `git config --local core.hooksPath .githooks`。提交前检查暂存区，`scripts/check.ps1` 各范围检查工作区。两者使用同一份 `scripts/prompts.lock`，每行依次为 SHA-256、源码路径及受保护的 Rust 函数或常量名。带 `!` 的项校验整个声明（忽略独立行注释），其余按声明提取字符串，涵盖其中的工具参数和错误文本。动态输入、外部指令文件及运行时拼装结果还需人工核查。

按 `AGENTS.md` 取得本次提示改动授权后，只更新已批准条目的摘要，复核完整暂存差异。基线或门禁变更需将 `git write-tree` 输出的树 ID 写入 `git rev-parse --git-path prompt-approval` 指向的本地文件。暂存内容变化后重新核对，提交后移除该文件。禁止设置常驻豁免。

前置环境见 `rust-toolchain.toml` 及[系统要求](INSTALL.md#系统要求)：Windows 桌面端需 Visual Studio Build Tools C++ 与 Git for Windows；Linux 构建需 Rust 1.99.1 + `bash` + `git`。

```powershell
cargo run -p desktop --bin singularity-desktop --locked   # 原生桌面端（改代码后先关闭已有实例再重跑）
cargo run -p app --bin singularity --locked               # 无头 stdio JSON-RPC 入口
```

隔离调试数据目录：PowerShell 设置 `$env:SINGULARITY_HOME = "$PWD/outputs/dev-sandbox"`；Bash / Linux 使用 `SINGULARITY_HOME="$PWD/outputs/dev-sandbox" cargo run -p app --bin singularity --locked`。

## 2. 质量检查与代码格式化

### 选择检查范围

本地用以下命令，`-Check` 校验格式（不改写工作区文件）。

```powershell
pwsh -File scripts/check.ps1 -Scope <rust|desktop|size|arch|all> [-Check] [-BaseRef <ref>]
```

| 影响面 | Scope 与验收 |
| --- | --- |
| 指令、技能、文档、架构图 | `arch -Check` 校验链接、架构引用、crate DAG、内联测试禁令与版本/schema 固定 |
| 工作流脚本、CI | `size`、`arch -Check`，隔离验证受影响的命令及失败路径 |
| 桌面端（`crates/desktop/`） | `desktop -Check`，跑格式、Clippy、单测并在 Windows 构建 `singularity-desktop` |
| Rust 后端或跨 crate | `rust -Check`，跑全工作区格式、Clippy、测试与依赖审计 |
| 跨端改动或发版 | `all -Check`，核对实际平台与执行项 |

`size`（也包含在 `rust`、`desktop`、`all`）输出差异基点、规模提示和 `GATE_DECISION`。其中 `review_required`、`pr_required` 只给出路径触发的最低要求；需要复核已提交区间或固定对比基线时传 `-BaseRef <ref>`（无效基点直接报错）。缺少结果时运行 `size`，结合[实际行为风险](../.agents/skills/wf-dev/SKILL.md#按风险验证)决定是否升级。单文件行数上限（800 行）仍由脚本检查。

### 测试保留与清理标准

* 从用户可见结果、跨模块契约或不变量确定预期。用已知输入、历史数据或独立计算作对照，避免从被测实现推导答案。修复缺陷优先在已有测试中补最小断言，新增场景按[决策边界](../AGENTS.md#决策边界)处理。
* Rust 黑盒测试放在 `crates/app/tests/`，模块内的确定性测试用 `tests.rs`，属性测试用 `property_tests.rs`，通过 `#[cfg(test)]` 声明独立模块。保留测试前看它能抓住哪种错误、等价重构能否通过。重叠断言合并前核对原有覆盖，临时探针验证后清理。
* 仅测试目录可用本地 HTTP SSE 桩与测试 MCP stdio 脚本。涉及应用数据时隔离 `SINGULARITY_HOME` 并在结束后清理。功能验收遵循[模型与验证约束](../AGENTS.md#决策边界)。

## 3. 打包构建与发布

```powershell
cargo build --profile release-fast --locked -p desktop --bin singularity-desktop # 日常快速 release 迭代
cargo build --release --locked -p desktop --bin singularity-desktop              # 标准均衡 release
cargo build --profile dist --locked -p desktop --bin singularity-desktop         # 最小体积发布包（fat LTO）
pwsh -File scripts/update-desktop.ps1 -TargetPath <path\to\Singularity.exe> [-BuildProfile release-fast|release|dist] [-SourcePath <cargo-artifact-exe>]
```

发布文件为原生单文件 `singularity-desktop.exe`。Windows 本地包更新统一通过 `scripts/update-desktop.ps1` 执行：脚本从当前工作树 Cargo 构建（或显式 `-SourcePath`）获取产物，仅对路径完全匹配 `-TargetPath` 的进程请求正常关闭（不按进程名强杀，不触碰其他路径同名实例或无头服务；无法核实归属、拒绝退出或文件占锁时保留原包并中止），替换后校验 SHA-256 并在隔离临时 `SINGULARITY_HOME` 验证 `[desktop-ready]`、0 子进程、0 `ERROR`/`WARN` 日志与退出码 0，失败自动回滚原包。本机目标路径与构建缓存阈值见 `AGENTS.local.md`。升级 `rune` / `rune-kit` 时手测行内/独立/矩阵公式、流程图/时序图/宽图、diff 选中复制与深浅色动效，并在系统“减少动态效果”下核查一次。
