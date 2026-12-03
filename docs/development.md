# 开发指南

本文介绍从源码构建、本地调试、检查和打包。运行边界和模块职责见[架构说明](architecture.md)，配置文件和数据目录见[安装与配置](INSTALL.md)。

## 1. 本地启动与调试

### 环境要求

- **Rust**：1.96.0+（MSVC 工具链）
- **C++ 构建工具**：Visual Studio Build Tools（勾选 Desktop development with C++）
- **Node.js**：v24.x 与 npm 11.x
- **Git for Windows**
- **Microsoft Edge WebView2 Evergreen Runtime**（安装说明见 [系统要求](INSTALL.md#系统要求)）

### 首次拉取与完整编译

```powershell
git clone https://github.com/qjcnmd/singularity-agent.git
Set-Location singularity-agent

# 1. 安装前端依赖
npm --prefix apps/desktop ci

# 2. 构建前端静态资源
npm --prefix apps/desktop run build

# 3. 编译并启动 Tauri 桌面应用
cargo run -p app --bin singularity-desktop --locked
```

### 日常迭代流程

前端资源与 Rust 应用服务一同编入 `singularity-desktop.exe`。修改前端后重跑 Vite 构建。修改前端或 Rust 后都先从托盘退出正在运行的调试程序，再执行 `cargo run -p app --bin singularity-desktop --locked` 更新并启动。<kbd>Ctrl</kbd> + <kbd>R</kbd> 加载当前可执行文件内的界面。

无界面协议入口可单独运行 `cargo run -p app --bin singularity --locked`，从标准输入逐行读取 JSON-RPC 请求。两个入口共享数据目录锁。

### 独立隔离调试环境

若不想污染日常的本地配置与会话，可通过指定 `SINGULARITY_HOME` 环境变量启动独立数据环境：

```powershell
$env:SINGULARITY_HOME = "$PWD/outputs/dev-sandbox"
cargo run -p app --bin singularity-desktop --locked
```

## 2. 质量检查与代码格式化

推荐直接使用统一脚本运行与 CI 一致的检查：

```powershell
# 按改动范围执行：rust | protocol | desktop | size | arch | all（默认 all；可加 -Check 走只读校验，不改写工作区）
pwsh -File scripts/check.ps1 -Scope rust
pwsh -File scripts/check.ps1 -Scope protocol
pwsh -File scripts/check.ps1 -Scope desktop          # 含前端构建、桌面程序编译与 E2E
pwsh -File scripts/check.ps1 -Scope desktop -SkipE2E # 仅 lint + 严格构建
pwsh -File scripts/check.ps1 -Scope size             # 仅生产源码行数（~600 行软参考、不机械压行 / 800 硬上限，含 styles/*.css）、测试增量与巨批/混装预警
pwsh -File scripts/check.ps1 -Scope arch -Check      # 仅校验 Rust crate DAG 与 Rust/TS 身份常量一致
pwsh -File scripts/check.ps1 -Scope all -Check       # 只读全量门禁（与 CI 一致）
```

如需分项执行，参考以下完整命令：

### 代码排版与格式化
仓库根目录下配置了统一的 `rustfmt.toml`（行宽上限 110 字符）：

```powershell
# 自动格式化所有 Rust 代码
cargo fmt --all

# 检查格式是否符合规范
cargo fmt --all -- --check
```

### 静态分析与编译检查
```powershell
# 运行 Rust Clippy 静态检查
cargo clippy --workspace --all-targets --all-features --locked --no-deps -- -D warnings

# 运行前端 Lint（oxlint）及严格 TypeScript 构建检查
npm --prefix apps/desktop run lint
npm --prefix apps/desktop run build

# 只读验证跨端协议 TypeScript 声明与 Rust DTO 同步（无漂移，不改写文件）
cargo run -p protocol --features typescript --example export_types --locked -- --check
```

### 常驻自动化回归测试

```powershell
# 1. 构建前端后运行 Rust 全部常驻测试（含属性测试和无界面黑盒测试）
npm --prefix apps/desktop run build
cargo test --workspace --locked

# 2. 编译桌面程序后运行 WebView2 + Playwright 冒烟测试
cargo build -p app --bin singularity-desktop --locked
npm --prefix apps/desktop run test:e2e

# 3. 指定打包产物运行完整 5 段 E2E（--exe）或快速打包冒烟（--packaged）
node apps/desktop/e2e/smoke.mjs "--exe=<打包目录>/singularity-desktop.exe"
node apps/desktop/e2e/smoke.mjs "--packaged=<打包目录>/singularity-desktop.exe"
```

E2E 从 Cargo 的目标目录定位默认 Debug 程序，使用 `SINGULARITY_CDP_PORT` 为本次 WebView2 启动启用 CDP，再由 Playwright 连接。

### 测试保留与清理标准

- **允许长期保留的测试**（`crates/app/tests/`、`apps/desktop/e2e/` 与 `crates/{model,agent}/src/property_tests.rs`）：必须满足其一——① 从外部边界进入的黑盒测试（通过 `singularity.exe` 测 JSON-RPC 和磁盘，或通过 `singularity-desktop.exe` 测用户可见流程），只断言**系统级不变量与跨模块契约**（协议合法性、超窗收敛、并发停止/删除不死锁、持久化重启一致、不串流、故障不污染上下文等）；② 针对高组合复杂度纯逻辑的**属性测试（`proptest`）**，用随机输入验证通用铁律（如分帧边界无关、编码角色/工具配对不变量、压缩切块不孤立工具、编辑后的分支前缀与选中叶一致）。两类均**不绑定内部实现拆分、具体策略阈值或参数常数**——后续重构压缩策略、工具实现或内部模块时，测试应基本无需修改且仍能发现真问题。
- **通过后必须清理的测试**：针对局部函数细节、具体参数/阈值（如固定占比阈值、固定重试次数、固定缓存上限）、单次 bug 复现或特定样式动效的临时测试与脚本，验证通过后立即删除，不留在仓库形成常绿维护负担。
- **新增常驻测试前先确认**：在常驻套件里新增独立场景或引入新测试依赖前，先说明覆盖哪条系统不变量及代价，用户同意后再加。

## 3. 跨端协议同步 (TypeScript DTO)

`protocol` crate 定义前后端通信的 DTO 与 RPC 方法。修改 `crates/protocol/src/` 中的结构体或枚举后，需要重新导出 TypeScript 类型声明：

```powershell
# 自动重新生成 apps/desktop/src/protocol.generated.ts
cargo run -p protocol --features typescript --example export_types --locked
```

导出后请通过 `git status` 和 `git diff --ignore-cr-at-eol --exit-code -- apps/desktop/src/protocol.generated.ts` 确认生成的前端类型定义，并检查前端调用方的类型匹配。

## 4. 现场验证

### 数据目录与测试桩边界
- **自动化测试隔离**：常驻自动化测试一律使用临时隔离的 `SINGULARITY_HOME`，测试结束自动清理整个临时目录（含 WebView2 数据）。
- **真实模型验收**：生产代码与功能现场验收只用真实的提供方和模型。按 [wf-qa](../.agents/skills/wf-qa/SKILL.md) 创建临时 `SINGULARITY_HOME`，只复制 `~/.singularity/config.json`，派独立 QA 子代理探索验证。日常桌面实例可照常运行。验证结束后清理临时目录。
- **测试桩范围**：仅在测试目录内（`crates/app/tests/`、`apps/desktop/e2e/`）允许使用本地 HTTP SSE 回放/故障注入桩与测试用 MCP stdio 脚本，进程内部不做 Mock。
- **临时文件**：一次性验证脚本、调查脚本、不符合保留标准的临时测试和临时数据用完即删，不留在仓库。

### Windows 自动化环境排障
- **继承完整环境**：从普通 PowerShell 启动 Playwright 的 Node 验证脚本，让桌面程序继承完整的 Windows 环境。若已安装 Git Bash 却报找不到，先检查验证进程的 `ProgramFiles`、`PATH` 与实际 `bash.exe` 路径。

### 验收范围与专项检查
- 功能完成后，按 [wf-qa](../.agents/skills/wf-qa/SKILL.md) 模式 A 在隔离的 Tauri 工作台中由独立 QA 子代理用真实模型实际操作本次改动与关联主流程，核查控制台、`logs/singularity.log` 与关键截图；需要全应用摸底时手动触发 `/wf-qa`（模式 B）。
- 布局和动效的观感由用户判断：交付时说明要看哪个界面、怎么操作、看什么。
- 公式渲染和样式共用 `apps/desktop/package.json` 中指定的 KaTeX 版本（`overrides` 同时约束 Markdown 插件的传递依赖），更新时检查行内公式、独立公式、矩阵和错误公式；Mermaid 图同样固定版本，更新时检查流程图、时序图、语法错误的图和横向很宽的图；同时在系统“减少动态效果”开启时检查一次（Playwright 默认按未开启模拟，需设 `reducedMotion: 'reduce'`），这时全局过渡样式会让刚改的尺寸读回旧值。

## 5. 打包构建与发布

### 本地打包免安装产物

```powershell
npm --prefix apps/desktop run build
cargo build --release --locked -p app --bin singularity-desktop
$targetDirectory = (cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json).target_directory
Get-Item (Join-Path $targetDirectory 'release/singularity-desktop.exe')
```

发布文件为嵌入前端资源的 `singularity-desktop.exe`，依赖系统 WebView2 Runtime。更新本地试用包时，从托盘退出当前实例，再替换运行目录中的该文件并从同一目录启动验证。用户数据保存在 `~/.singularity`。本机运行目录与构建缓存清理阈值见 `AGENTS.local.md`（如有）。

### CI
- **CI 工作流** (`.github/workflows/ci.yml`)：推送到 `main`，以及目标分支为 `main` 的 pull request，运行生产源码行数检查（~600 行软参考、不机械压行，硬上限 800 行，含 CSS）、架构边界校验（Rust crate DAG 与 Rust/TS 身份常量一致）、前端 Lint（含循环与分层约束）与严格构建、Rust 格式化检查、跨端协议只读同步校验、Clippy、编译、属性测试与后端黑盒不变量测试，以及依赖安全检查。
