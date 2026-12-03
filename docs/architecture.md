# 架构说明

Singularity 是面向 Windows 本地的单用户桌面 AI 编程工作台。Tauri v2 用 WebView2 渲染 React 界面，并在 Rust 桌面进程内运行 `AppServer`。源码索引见 [directory.html](../directory.html)，完整执行与数据流见 [architecture.html](../architecture.html)。

## 进程与通信

- **共享启动**。GUI 和无界面入口共用数据目录定位、`instance.lock` 和 `AppServer` 装配。持锁后初始化日志和应用存储。诊断日志写入数据目录下的 `logs/singularity.log`。 [startup.rs](../crates/app/src/startup.rs) · [logging.rs](../crates/app/src/logging.rs)
- **桌面入口 `singularity-desktop.exe`**。同一数据目录已有 GUI 时，再次启动通过 Windows 本地命名管道唤起已有窗口。管道名由规范化数据目录路径的 SHA-256 派生。WebView2 从可执行文件内加载 Vite 产物，应用源为 `https://tauri.localhost/`，浏览数据放在数据目录下的 `webview/`。启动主题从 SQLite 的界面偏好读取。 [gui_main.rs](../crates/app/src/gui_main.rs) · [gui.rs](../crates/app/src/gui.rs) · [instance.rs](../crates/app/src/gui/instance.rs) · [tauri.conf.json](../crates/app/tauri.conf.json)
- **GUI 通信与生命周期**。前端用 Tauri `invoke` 调用同进程的 RPC 分发，用 `Channel` 接收 `StreamEnvelope`。导航开始时撤销旧订阅，新页面连接时收到带当前 `revision` 的 `Ready` 帧并重新同步。刷新和完全退出前等待草稿、界面偏好的写入回执，最长 1.5 秒。隐藏到托盘和重载页面时会话继续运行。完全退出时先取消查询并等待已接受的 RPC，再关闭应用服务。 [bridge.rs](../crates/app/src/gui/bridge.rs) · [rpcClient.ts](../apps/desktop/src/rpcClient.ts)
- **无界面入口 `singularity.exe`**。逐行读取 stdin JSON-RPC。独立的有界写入协程（512 槽）向 stdout 输出响应与 `StreamEnvelope`。停机先取消查询、收齐已接受的 RPC 并关闭应用服务，再以非阻塞方式排空剩余事件。运行时使用 `shutdown_background()`，避免 stdin 阻塞导致目录锁滞留。 [main.rs](../crates/app/src/main.rs) · [transport.rs](../crates/app/src/desktop/transport.rs)

## Rust Crates 分层与职责

| Crate | 核心职责与入口 |
| --- | --- |
| `app_core` | 产品身份与环境常量（`identity.rs`）、数据目录定位（`user_home.rs`）、规范工作区路径、统一 `workspace_key` / `same_saved_path` 与 Git 项目根查找（`workspace.rs`，`canonicalize_workspace` 直接返回 `PathBuf`）、分层 `AGENTS.md` 加载与 `PROJECT_INSTRUCTIONS_FILE_NAME` 导出（`project_instructions.rs`）、`SKILL.md` 发现与规范路径去重（`skills.rs`）、UTF-8 BOM 剥离（`strip_utf8_bom` / `strip_utf8_bom_bytes`）、原子写盘、UTC ISO-8601 时间差计算（`iso_elapsed_secs`）与中英文启发式 Token 估算（`lib.rs`） |
| `protocol` | 共享 RPC 方法枚举（含 `model.saveWebSearch`、`session.focus`、`session.changedFiles`、`session.fileDiff`、`session.rewind`、`session.switchBranch`、`session.search` 与客户端状态保存方法；改动/差异统一必传 `workspaceRoot` 且 `changedFiles` 直返 `Vec<ChangedFile>`，提交与回溯共用拍平必填 `MessageInput`）、请求/响应 DTO（含 `RedactedWebSearchConfig`、`ChangedFile`、`ContextModule` 等，`app.rs`/`inspection.rs`，上下文直接下发 `Vec<ContextModule>`）、公开历史条目标识（`history.rs`）、内部账本/请求观测与后台输出快照结构（`ledger.rs`，与前端可见 `VisibleBackgroundTask` 在 `background.rs` 分离）、`McpTransportConfig` 脱敏 `Debug` 隐藏原始 `args`（`mcp.rs`）、运行期流事件（`event.rs`，`TurnStarted`/`TurnCompleted` 移除冗余 `Turn` 包装）与 TypeScript 契约导出示例（`export_types.rs`） |
| `model` | 协议无关模型客户端 `ModelClient`（`client.rs`）；`config.json` 读写、脱敏与同源密钥复用（`config/`，仅同 `scheme+host+port` 复用留空密钥）；`ProviderConfig` / `SelectedModel` 解析与容量校验（`selection.rs`）；独立联网 HTTP 客户端 `WebSearchAccess`（`web.rs`，禁重定向、8 MiB 上限与错误脱敏）；纯 LLM 消息与工具定义（`types.rs`）；统一截断前 `api_key` 脱敏与超窗归类（`error.rs`）；共享 `reqwest` 连接池与 SSE 切帧/终态校验（`transport/`）；Messages（Anthropic / DeepSeek 兼容，同源思考块回传与 ≤4 `cache_control` 断点）与 OpenAI Responses（加密续接、`prompt_cache_key`、推理摘要）双协议编解码 |
| `mcp` | `McpManager` 异步门面（`lib.rs`），`McpActor` 串行处理配置和按目录/服务器索引的连接槽位（`actor.rs`），每个槽位独立握手、查询工具和关闭，连接状态经 `watch` 发布；`mcp.json` 校验与诊断脱敏（`config.rs`），rmcp HTTP 禁重定向、工具调用不重放（`client.rs`），发现结果和工具类型（`result.rs`） |
| `agent` | `Agent` 主循环（`agent/mod.rs`）；请求重试与 16ms 流式文本合批（`request_execution.rs`）；模块化上下文拼装与会话级前缀缓存 `PrefixCache`（`modules.rs`、`request.rs`，MCP 统一按工具粒度延迟加载，经 `mcp_schema`/`mcp_call` 代理按需访问）；工具并发屏障与提问屏障（`dispatch.rs`、`tools/registry.rs`：只读工具并发、变更/提问工具串行排空）；上下文估算、10 分钟空闲冷缓存清理、90% 压力/手动压缩与超窗单轮折叠回退（`session/context.rs`、`session/compaction.rs`、`agent/compaction.rs`，保留最近 15% 工具配对平衡尾部，清缓存或压缩后清空 `FileReadTracker`）；统一 SQLite 会话账本与 FTS5/子串搜索（`session/store.rs`、`manager.rs`、`search.rs`、`schema.sql`）；内置工具集与输出截断/磁盘溢写边界（`tools/`：Windows Job Object `bash` 进程树与 `vte` 单轨解码、`read`/`edit`/`write` 共用 `FileReadTracker` 与 BOM/CRLF 原子写盘、BurntSushi 并行 `grep`/`glob`、`todo`、`view_image`、`web_search`/`web_fetch`、`skill`） |
| `app` | `AppServer`（`desktop/app_server.rs`）提供独立于 stdio 的应用入口；`RegistryActor`（`app_server/registry.rs`）拥有会话注册表、LRU、删除和项目移除的占位，并排队发布快照；`SessionActor`（`runtime/conversation/actor.rs`）拥有单会话运行状态和视图；`StreamHub`（`desktop/stream_hub.rs`）串行分配并发布全局 `revision`，按聚焦会话过滤高频帧；文件/Git 差异查询（`desktop/file_view.rs`、`desktop/git_diff.rs`），历史与用量投影（`runtime/history.rs`），滚动日志（`logging.rs`） |

## Actor 所有权、消息与缓存

- **应用注册表**：`RegistryActor` 串行接受会话打开、创建、删除和项目移除。冷打开共享同一读盘任务，完成时核对登记序号。删除先挡住同 ID 的新请求并废弃未完成的打开，再排空会话工作和删除存储；写入失败时解除关闭标记，成功时终止会话。移除项目在登记期间挡住新任务，逐会话确认空闲；忙碌或写入失败时恢复已标记的会话，成功时停止会话并断开该目录的 MCP。
- **会话缓存与发布**：注册表优先淘汰最久未访问、无 RPC 借用且由会话报告可淘汰的条目，目标容量为 16；繁忙会话可以暂时超出这一容量。冷打开继承当前全局 `revision`。注册表把应用快照与模型目录排入同一发布队列，读盘和 SQLite 在工作任务执行。
- **会话运行态**：`Conversation` 经 `mpsc` 发送命令并以 `oneshot` 等待结果。`SessionActor` 按消息顺序更新回合、后台任务和视图，并向 `StreamHub` 发布。模型请求、压缩、上下文发现和会话存储工作在独立任务执行，停止和提问回答由会话及时处理。既有 `SessionWriter` 和 `SteeringInbox` 同步 agent 与会话对数据的访问。
- **MCP 与停机**：`McpActor` 独占连接槽位表，目录查询先读取配置，再读取对应槽位的状态快照。配置变更撤销旧槽位，已接收的发现完成后再回收。工具仍持有已取得的连接。重连等待同键旧槽位结束。移除项目时取消并等待该目录的连接任务。停机先排空应用请求，再由 `RegistryActor` 并发停止会话，最后由 `AppServer` 取消并等待 MCP 当前与已撤销的连接任务。
- **事件顺序**：`StreamHub` 在单一临界区内读取焦点、查容量、分配序号并提交 `StreamEnvelope`。聚焦过滤和通道饱和的处理遵循 [已确认的取舍](decisions.md) 中的事件流通道策略。

- **前端状态单一来源**（`apps/desktop/src/`）：`main.tsx` 单次调用 `appStore.start()` 启动订阅与首包同步；`SessionStore` / `AppStore` 持有与后端单一 `revision` 对齐的会话、目录和流式增量状态，文件标签状态抽离至 `fileTabs.ts`，模型容量与档位逻辑收口于 `models.ts`。`bootstrapLoad.status === 'error'` 时暂停消费后续流帧，仅走「重试」或 `Ctrl+R` 重建基线（`sync.ts` `resetBaseline`）。编辑回溯（`session.rewind`）与分支切换（`session.switchBranch`）均用回包替换所选会话历史；侧栏跨任务搜索命中其他分支时由切换 RPC 空闲守卫决定是否切换。`RunPanel` 按需拉取 `session.context` 与 `workspaceRoot` 改动统计，`FilePanel` 承载只读文件与项目级 `changes` 标签（按需拉 `session.fileDiff`）；设置校验（URL/ID/档位）收口至后端，`McpSettings` 以单一 `requestId` 去陈旧；`app.bootstrap` 首包恢复草稿与界面偏好，草稿防抖落盘并在发送/删除/刷新/退出前刷盘，样式与设计令牌集中于 `styles/app.css` 与 `styles/tokens.css`。

## 持久化与历史分支

- 数据目录锁内打开 `singularity.db`。SQLite 使用 WAL、`synchronous=NORMAL`、外键和 5 秒忙等待。工作区登记、会话摘要及账本、搜索索引、草稿与界面偏好共用数据库。配置、日志、图片和大体积工具输出仍为数据目录下的文件。
- 追加条目、用户或助手正文索引、活动叶和摘要在同一事务中提交。冷打开沿活动叶回溯父边，再按账本顺序投影历史。编辑保留原分支，回退到原回合的有效前缀，必要时补回合结束、模型选择和标题记录。保存编辑图片后，替代消息、回合开始、原消息 ID 关联、索引与活动叶一起提交。执行直接读取已保存的编辑输入，准备阶段取消也会封闭该回合。切换选择目标记录最新的后代叶，并更新所选分支的摘要。
- 搜索覆盖已登记工作区及其历史分支。长短查询共用 Unicode 小写文本。至少三个字符使用 FTS5 trigram 短语匹配，一至两个字符使用子串匹配，摘要保留原文。删除任务时先同卷暂存图片与溢写输出目录，数据库提交后清理暂存目录，失败时复位。数据库通过外键与触发器清理所有分支和索引。移除项目只撤销登记。

## 运行边界

1. **单实例本地桌面应用**：面向 Windows 本地单用户，数据集中保存在单一 `~/.singularity`（或 `SINGULARITY_HOME`）下并加独占目录锁；不处理多实例并发写入同一数据目录，也不扩展跨平台服务端或网络接入。
2. **项目归类而非强沙箱**：工作区登记只决定 `AGENTS.md`、项目 Skills、MCP 目录键和工具默认工作目录，不对文件或命令施加额外内核级路径限制（由用户自行判断操作边界）。
3. **存储格式**：SQLite 架构版本固定 v1，不写旧格式迁移。从旧 JSONL、浏览器草稿和视图存储切换时直接建立新库。
4. **本地直接交互模式**：不包含后台常驻守护进程、定时任务、外部 IM 网关或自动评测基础设施；扩展能力见 [已确认的取舍](decisions.md)。
