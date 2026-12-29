# 架构说明

Singularity 是本地单用户 AI 编程工作台：原生桌面 GUI（`singularity-desktop.exe`，`crates/desktop/`）使用 Rune GPU 渲染界面并在进程内直连 `EmbeddedServer`（零 JSON-RPC 序列化开销）；无头服务（`singularity`，Windows & Linux）通过 stdio JSON-RPC 暴露同一套 `AppServer` 能力。完整执行流见 [architecture.html](../architecture.html)。

## 进程与 Crates 分层

* **双入口共享装配**（[startup.rs](../crates/app/src/startup.rs)）：桌面 GUI（`singularity-desktop`，经 [embedded.rs](../crates/app/src/embedded.rs) 启动并持有进程内 `EmbeddedServer` 与 `instance.lock` 独占锁）与无头 stdio JSON-RPC（`singularity`，支持 Windows 与 Linux，512 槽有界写入）共享数据目录定位、`instance.lock` 与 `AppServer`；诊断日志写入 `logs/singularity.log`。
* **单向依赖**（由 `scripts/check.ps1 -Scope arch` 强制）：`desktop → app → agent → {model, mcp} → {app_core, protocol}`（`desktop` 仅额外依赖 `app_core` 与 `protocol`）。
  * `app_core`：产品身份常量、数据根目录、规范工作区路径、分层 `AGENTS.md` / `SKILL.md` 按启用模块按需加载、全局配置代数 `ConfigEpoch`、UTF-8 BOM 剥离、原子写盘与启发式 Token 估算。
  * `protocol`：共享 RPC 契约、DTO、`BuiltinToolName` 枚举与流事件定义。
  * `model`：协议无关 `ModelClient`、`config.json` 脱敏与同源密钥复用、独立联网客户端与 Messages / Responses 编解码。
  * `mcp`：`McpManager` / `McpActor` 连接池、按服务器条目隔离的配置校验与凭据脱敏/复用、rmcp 客户端。
  * `agent`：Agent 主循环、模块化上下文与 `PrefixCache`、工具并发/提问屏障、上下文估算与单轮压缩、SQLite WAL/DAG/FTS5 会话账本及内置工具集。
  * `app`：`AppServer`、`EmbeddedServer`、`RegistryActor`、`SessionActor`、`StreamHub`、文件/Git 差异查询、滚动日志与 Windows 本地打开/附件读取（[local_ops.rs](../crates/app/src/local_ops.rs)）。
  * `desktop`：原生桌面 UI、有界事件桥接（`crates/desktop/src/bridge/`）、单一状态归约层（`crates/desktop/src/state/`）与视图/交互分发（`crates/desktop/src/ui/`）；状态层分为 `BackendMirror`、`UiViewState`、`PendingRequests` 三个子结构，内置工具渲染元数据穷举匹配 `protocol::BuiltinToolName`。

## 状态所有权与停机顺序

* **`RegistryActor`** 串行管理会话打开、创建、删除（占位挡新请求 → 排空 → 删存储）与项目移除（确认空闲 → 停会话 → 断目录 MCP）。会话缓存目标容量 16，忙碌会话可临时超限。模型目录按保存顺序通知会话，打开或创建期间错过的更新在交付会话前补发。
* **`SessionActor`** 串行维护单会话回合（`TurnLifecycle`）、后台任务、内存历史投影（`HistoryProjector`）与视图。模型请求、压缩、存储在独立任务执行。`todo` 调用成功落盘后，历史投影将该工具项的结构化待办同步到 `SessionRuntime.todos`。
* **`McpActor` & 停机**：独占连接槽位表；停机顺序严格为「排空应用请求 → 并发停止会话 → 取消并等待 MCP 当前及已撤销连接」。
* **`StreamHub` 与 `ConfigEpoch`**：`StreamHub` 是流事件的唯一焦点过滤、分类与限流点，在单一临界区内分配全局 `revision` 并 `try_reserve` 投递（高吞吐流式事件为生命周期控制帧预留缓冲余量）；`ConfigEpoch` 在任一持久化配置变化时单调递增，使活跃会话、子代理与 MCP 连接共用同一失效信号并广播 `ContextInvalidated`，前缀缓存在下一次请求重新加载。满载处理遵循[已确认的取舍](decisions.md)。
* **桌面端单一来源**（`crates/desktop/src/`）：`bridge/` 统一收口全部 `EmbeddedServer` 调用，桌面端先处理 RPC 回执，等待基线期间流帧留在 `StreamHub` 的有界通道中，基线就绪后由 `Bridge` 直接读取，`BridgeQueue` 缓存 RPC 结果并合并两类事件的唤醒；`state/` 对齐后端 `revision` 并复用 `app_core::identity::APP_NAME`、`app_core::workspace_key` 与 `protocol::BuiltinToolName`，其中 `BackendMirror` 保存后端镜像、`UiViewState` 保存视图临时状态、`PendingRequests` 统一保存进行中动作、请求序号、完成队列与错误，全部 Settings 保存完成前阻止关闭弹窗；视图回调统一经 `ui/dispatch` 触发操作；`SessionRuntime.todos` 与历史工具项中的结构化 `todos` 是 todo 的唯一来源，后端已处理 ANSI 控制序列，桌面不再解析参数 JSON 或重复剥离 ANSI；`bootstrap_load` 处于错误态时停止消费流帧，仅走重试或 `Ctrl+R` 重建基线；配置校验收口在后端。
* **桌面草稿与偏好**：桌面 `DraftStore` 按任务在内存中保存输入、附件和批注。Bridge 负责指令文件读写和界面偏好保存的顺序，退出时在停机时限内等候提交完成。无头 `app.bootstrap` 仍返回含持久化草稿的完整快照。

内置 `edit` 和 `write` 按规范路径共享进程内互斥锁，覆盖读取、版本检查、原子替换与读取记录更新。嵌套工具和其他会话遵循同一规则，外部编辑器与 shell 命令不受该锁控制。

模型选择在回合内固定。生成和压缩在准备上下文时刷新模型预算，每次发送（含重试）再按该选择解析当前地址、协议和凭据。选择失效或准备期间预算变化时停止发送。已发出的请求沿用发送时的配置。

### 子代理

`SessionActor` 持有会话级 `Collaboration`。每个子代理都是独立会话，与主会话共用 `SessionHandles` 初始化、`Agent` 运行循环、输入队列和压缩流程。子会话有自己的模型、工具范围、指令配置、历史和取消信号，只能与父级通信。委派配置读取失败时仍可管理活动子代理。指定的 MCP 服务器范围由 MCP Actor 在发现连接前按同一份配置筛选。

子会话保存在父任务输出目录的 `subagents/<id>/`，续派沿用同一份历史。父库的 `subagents` 表记录各子代理的配置、状态和未读结果。父会话切换分支不切换子历史。活动子代理阻止父会话被驱逐或切换分支。停止主回合只暂停自动唤醒，子代理仍可收尾或等回复。退出时取消活动子代理。

新建子会话只接收委派内容及自身配置。父级用 `subagent` 创建子会话并固定标题，之后用 `send_message` 补充指令或回复，空闲时自动恢复该子会话。子代理的消息和结果带来源进入父收件箱。子代理用 `send_message` 向父级发消息，需要回复时另调 `wait_agent`。等待结束会跳过同批剩余调用，让模型先读取新消息。子代理交付回答后，未结束的后台命令由原子会话继续管理，命令完成后通过该会话的收件箱继续下一轮。停止子代理或关闭会话时回收其进程。结果写入父历史后确认送达。重开时只恢复从未写入父历史的结果，等下一次输入时处理。

历史搜索先按查询和工作区选出候选消息，再从候选会话的当前叶节点沿父链核对。每个会话只返回活跃分支上最新的匹配消息。

父子会话独立压缩。重新构建父会话前缀时，环境信息用 `<subagents>` 列出当时活动子代理的 ID 和任务标题。主代理用 `list_agents` 按需查询各子会话当前状态、任务标题及待答消息。

用户显式引用的技能、工具结果清理与压缩标记在消息/历史项中以结构化 `InjectedBlock` 或专用字段传递，正文不再作为识别依据。`mcp.json` 的单个无效服务器条目只隔离该条目，不影响其他服务器与设置页；管理 RPC 以 `[configured]` 脱敏凭据，回传该占位值表示复用磁盘上的旧凭据。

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
