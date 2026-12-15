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

统一使用与 `.github/workflows/ci.yml` 一致的检查脚本（加 `-Check` 走只读校验，不改写工作区）：

```powershell
pwsh -File scripts/check.ps1 -Scope <rust|protocol|desktop|size|arch|all> [-SkipE2E] [-Check]
```

* 修改 `crates/protocol/src/` 后运行 `-Scope protocol` 重新生成 `apps/desktop/src/protocol.generated.ts` 并确认无漂移。
* E2E（`apps/desktop/e2e/smoke.mjs`）通过 `SINGULARITY_CDP_PORT` 连接 WebView2 CDP；支持 `"--exe=<path>"` 与 `"--packaged=<path>"`。从普通 PowerShell 启动以确保桌面程序继承完整 Windows `PATH` 与 `ProgramFiles`。

### 测试保留与清理标准

* **允许长期保留的测试**（`crates/app/tests/`、`apps/desktop/e2e/`、`crates/{model,agent}/src/property_tests.rs`）：必须满足其一——① 外部边界黑盒测试（经 `singularity` 或 `singularity-desktop.exe`），只断言**系统级不变量与跨模块契约**；② 高组合复杂度纯逻辑的 **`proptest` 属性测试**。两类均**不绑定内部实现拆分、具体策略阈值或参数常数**。
* **通过后必须清理的测试**：针对局部函数细节、具体参数/阈值、单次 bug 复现或特定动效的临时测试与脚本，验证通过后立即删除，不留在仓库。
* **测试桩与隔离边界**：仅测试目录内允许本地 HTTP SSE 桩与测试用 MCP stdio 脚本，生产进程内不做 Mock；常驻测试一律隔离 `SINGULARITY_HOME` 并在结束后清理临时目录。
* **新增常驻测试前先确认**：在常驻套件新增独立场景或新测试依赖前先向用户说明覆盖的不变量与代价。

## 3. 打包构建与发布

```powershell
npm --prefix apps/desktop run build
cargo build --release --locked -p app --bin singularity-desktop
$targetDirectory = (cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json).target_directory
Get-Item (Join-Path $targetDirectory 'release/singularity-desktop.exe')
```

发布文件为嵌入前端资源的单文件 `singularity-desktop.exe`（更新前先从托盘退出当前实例；本机路径与构建缓存阈值见 `AGENTS.local.md`）。升级 KaTeX / Mermaid 时手测行内/独立/矩阵/错误公式、流程图/时序图/宽图，并在 `prefers-reduced-motion: reduce` 下核查一次。
