## 快速开始

* **桌面端（Windows）**：需要 Windows 10 / 11 x86-64 和 [Git for Windows](https://git-scm.com/install/windows)（自动探测 `ProgramFiles\Git` 下的 Bash）。原生 GPU 渲染单文件运行，无需 WebView2 或 Node.js。
* **无头 CLI（Windows & Linux）**：`singularity` 二进制通过 stdio JSON-RPC 提供完整后端能力（Linux 使用系统 `bash`），源码构建见[开发指南](docs/development.md)。

桌面端使用步骤：
1. 运行免安装单文件 `singularity-desktop.exe`。
2. 在左下角 **“设置 → 模型”** 里添加提供方、模型和 API Key。
3. 添加本机项目，新建任务，选好模型后发送消息。

配置文件、MCP、技能和数据目录见[安装与配置](docs/INSTALL.md)。

> Agent 继承当前进程的本机权限，可以读写任意文件和运行命令；项目只用来提供上下文和分组，不限制访问范围。应用不监听网络端口，只连接你配置的模型和 MCP 服务。

## 仓库结构

* **纯 Rust 工作区（`crates/`）**：7 个 crate 按单向依赖分层 `desktop → app → agent → {model, mcp} → {app_core, protocol}`（`desktop` 亦可直接复用 `app_core` 与 `protocol` 类型）。
  * `crates/desktop/`：基于 Rune 的原生桌面客户端（`singularity-desktop`），进程内直连 `EmbeddedServer`。
  * `crates/app/`：应用服务、状态协调与 Windows/Linux 无头 stdio JSON-RPC 入口（`singularity`）。
* 详细模块职责、状态所有权与核心状态机见[架构说明](docs/architecture.md)。

## 文档

| 文档 | 内容 |
| --- | --- |
| [安装与配置](docs/INSTALL.md) | 安装、模型和 MCP 配置、项目指令与技能、数据目录 |
| [开发指南](docs/development.md) | 源码构建、调试、检查和打包 |
| [架构说明](docs/architecture.md) | 运行边界、模块职责、状态由谁维护、核心状态机视图 |
| [架构图](architecture.html) | 完整运行流程、执行顺序与分支 |
| [已确认的取舍](docs/decisions.md) | 讨论后决定保留的设计和接受的限制 |

## 许可证

[MIT License](LICENSE)
