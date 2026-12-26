# 架构说明

Singularity 是本地单用户 AI 编程工作台：原生桌面 GUI（`singularity-desktop.exe`，`crates/desktop/`）使用 Rune GPU 渲染界面并在进程内直连 `EmbeddedServer`（零 JSON-RPC 序列化开销）；无头服务（`singularity`，Windows & Linux）通过 stdio JSON-RPC 暴露同一套 `AppServer` 能力。完整执行流见 [architecture.html](../architecture.html)。

## 进程与 Crates 分层

* **双入口共享装配**（[startup.rs](../crates/app/src/startup.rs)）：桌面 GUI（`singularity-desktop`，经 [embedded.rs](../crates/app/src/embedded.rs) 启动并持有进程内 `EmbeddedServer` 与 `instance.lock` 独占锁）与无头 stdio JSON-RPC（`singularity`，支持 Windows 与 Linux，512 槽有界写入）共享数据目录定位、`instance.lock` 与 `AppServer`；诊断日志写入 `logs/singularity.log`。
* **单向依赖**（由 `scripts/check.ps1 -Scope arch` 强制）：`desktop → app → agent → {model, mcp} → {app_core, protocol}`（`desktop` 仅额外依赖 `app_core` 与 `protocol`）。
  * `app_core`：产品身份常量、数据根目录、规范工作区路径、分层 `AGENTS.md` / `SKILL.md` 加载、UTF-8 BOM 剥离、原子写盘与启发式 Token 估算。
  * `protocol`：共享 RPC 契约、DTO、`BuiltinToolName` 枚举与流事件定义。
  * `model`：协议无关 `ModelClient`、`config.json` 脱敏与同源密钥复用、独立联网客户端与 Messages / Responses 编解码。
  * `mcp`：`McpManager` / `McpActor` 连接池、配置校验脱敏与 rmcp 客户端。
  * `agent`：Agent 主循环、模块化上下文与 `PrefixCache`、工具并发/提问屏障、上下文估算与单轮压缩、SQLite WAL/DAG/FTS5 会话账本及内置工具集。
  * `app`：`AppServer`、`EmbeddedServer`、`RegistryActor`、`SessionActor`、`StreamHub`、文件/Git 差异查询、滚动日志与 Windows 本地打开/附件读取（[local_ops.rs](../crates/app/src/local_ops.rs)）。
  * `desktop`：原生桌面 UI、有界事件桥接（`crates/desktop/src/bridge/`）、单一状态归约层（`crates/desktop/src/state/`）与视图/交互分发（`crates/desktop/src/ui/`）；内置工具渲染元数据穷举匹配 `protocol::BuiltinToolName`。

## 状态所有权与停机顺序

* **`RegistryActor`**：串行管理会话打开、创建、删除（占位挡新请求 → 排空 → 删存储）与项目移除（确认空闲 → 停会话 → 断目录 MCP）；会话缓存目标容量 16，忙碌会话可临时超限。
* **`SessionActor`**：串行维护单会话回合（`TurnLifecycle`）、后台任务、内存历史投影（`HistoryProjector`）与视图，长耗时 I/O（模型请求、压缩、存储）在独立任务执行。
* **`McpActor` & 停机**：独占连接槽位表；停机顺序严格为「排空应用请求 → 并发停止会话 → 取消并等待 MCP 当前及已撤销连接」。
* **`StreamHub`**：单一临界区内校验焦点过滤、分配全局 `revision` 并 `try_reserve` 投递（高吞吐流式事件为生命周期控制帧预留缓冲余量）；满载处理遵循[已确认的取舍](decisions.md)。
* **桌面端单一来源**（`crates/desktop/src/`）：`bridge/` 统一收口全部 `EmbeddedServer` 调用与有界流队列；`state/` 对齐后端 `revision` 并复用 `app_core::identity::APP_NAME`、`app_core::workspace_key` 与 `protocol::BuiltinToolName`；`bootstrap_load` 处于错误态时停止消费流帧，仅走重试或 `Ctrl+R` 重建基线；配置校验收口在后端。

模型选择在回合内固定。生成和压缩在准备上下文时刷新模型预算，每次发送（含重试）再按该选择解析当前地址、协议和凭据。选择失效或准备期间预算变化时停止发送。已发出的请求沿用发送时的配置。

### 子代理

`SessionActor` 持有会话级 `Collaboration`，由 `agent/collaboration/tools.rs` 按当前任务和子代理设置生成委派工具定义。每个子代理在 `child_session.rs` 中运行独立的 Agent 循环，使用自己的会话库、工具状态、收件箱和取消信号。子代理只可向父级发消息，不能继续分派。父会话有活动子代理时不可驱逐或切换分支。委派配置读取失败时仍可管理活动子代理。指定的 MCP 服务器范围由 MCP Actor 在发现连接前按同一份配置筛选。

子会话保存在父任务输出目录的 `subagents/<id>/`。父会话用委派消息定位子会话的历史分支。消息和结果经收件箱投递，`wait_agent` 只负责唤醒。重开会话时按消息 ID 补投未写入父会话的结果。

父子会话独立压缩。压缩后的每次请求按需补充协作信息。主代理看到活动任务和已移出上下文的待答问题，子代理看到被压缩的本轮委派及最近一条补充指示。这些信息计入请求预算，不写入历史。

## 核心状态机视图

### `RegistryActor` 会话生命周期

```mermaid
stateDiagram-v2
    [*] --> Creating : create_session
    [*] --> Opening : open_session
    Creating --> Active : loaded
    Opening --> Active : loaded
    Opening --> [*] : open_failed
    Active --> Evicting : lru_evict_idle
    Evicting --> Opening : waiter_reopen
    Evicting --> [*] : evicted
    Active --> Deleting : delete_or_remove_ws
    Deleting --> [*] : drained_and_deleted
```

### `SessionActor` 回合、压缩与溢出恢复生命周期

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running : send_or_resume
    Idle --> Compacting : manual_compact
    Running --> Compacting : auto_80pct_or_overflow
    Compacting --> Running : compacted_or_tail_cleared
    Running --> Stopping : cancel_token
    Compacting --> Stopping : cancel_token
    Running --> Idle : settled_or_failed
    Compacting --> Idle : manual_settled
    Stopping --> Idle : stopped
```

### 桌面端 `StreamHub` 与 `revision` 同步生命周期

```mermaid
stateDiagram-v2
    [*] --> Bootstrapping
    Bootstrapping --> Synced : bootstrap_ok
    Bootstrapping --> FrozenError : bootstrap_error
    FrozenError --> Bootstrapping : retry_or_reload
    Synced --> Coalescing : text_delta_batch
    Coalescing --> Synced : flush_newer_revision
    Synced --> Synced : accept_newer_or_drop_stale
    Synced --> Bootstrapping : resync_or_reload
```

## 运行边界

1. **单实例本地应用**：桌面 GUI 面向 Windows 本地单用户，无头 stdio CLI（`singularity`）同时支持 Windows 与 Linux 本地运行；数据集中保存在 `~/.singularity`（或 `SINGULARITY_HOME`）并加独占目录锁 `instance.lock`；不处理多实例并发写入，不扩展跨平台服务端或网络接入。
2. **项目归类而非强沙箱**：工作区登记只决定 `AGENTS.md`、项目 Skills、MCP 目录键和默认工作目录，不对文件或命令施加内核级路径限制。
3. **存储格式**：SQLite schema 固定 v1（由 `scripts/check.ps1 -Scope arch` 校验），不写旧格式迁移。
4. **本地直接交互模式**：不包含后台常驻守护进程、定时任务、外部 IM 网关或自动评测基础设施；扩展取舍见[已确认的取舍](decisions.md)。
