use std::collections::BTreeMap;

use protocol::{
    AppBootstrap, BackgroundTaskState, ChangedFile, ChangedFileStatus, ContextGroup, ContextModule,
    DiffStats, HistoryItem, HistoryMessageRole, McpConnectionState, McpServerInput, McpServerState,
    McpToolInfo, McpTransportConfig, ModelSelection, ProviderApiProtocol, RedactedModel,
    RedactedModelCatalog, RedactedProvider, RedactedWebSearchConfig, SessionModelUsage, SessionPhase,
    SessionReadResult, SessionRuntime, SessionStatus, SkillCatalog, SkillMetadata, TextDocument,
    ThreadHistory, ThreadSummary, ThreadTurn, TokenUsageSummary, ToolResult, ToolStatus, TurnStatus,
    VisibleBackgroundTask, Workspace,
};
use serde_json::json;

use crate::state::workspace::workspace_key;

pub const FIXTURE_WORKSPACE_ROOT: &str = "C:/demo/singularity";
pub const FIXTURE_SESSION_ID: &str = "fixture-session-rich";
pub const FIXTURE_SECOND_SESSION_ID: &str = "fixture-session-notes";

pub const FIXTURE_MARKDOWN: &str = r#"## 渲染性能与架构对比

当前工作台需要同时处理 **Markdown 排版**、代码高亮、数学公式与流程图。例如质能方程 $E = mc^2$ 可直接嵌入正文，独立公式如下：

$$
\text{Speedup} = \frac{1}{(1 - p) + \frac{p}{s}}
$$

| 指标 | Tauri v2 + WebView2 | 原生 Rune (wgpu) |
| --- | ---: | ---: |
| 进程模型 | 多进程 Chromium | 单进程原生 GPU |
| 数学渲染 | KaTeX (DOM/字体) | RaTeX Wasm (按需) |
| 文本选区 | 浏览器 Selection | 原生选区 + 工具栏 |

```rust
pub fn measure_frame(items: usize, cached: bool) -> f64 {
    let base = if cached { 0.008 } else { 0.794 };
    base * (items as f64 / 2000.0).max(0.25)
}
```

```mermaid
flowchart LR
    A["AppServer (Rust)"] --> B["StreamHub"]
    B --> C["原生 GPU 视图"]
    B --> D["增量 Markdown"]
    C --> E["零 IPC 损耗"]
```

> 中文排版与跨块划词测试：选中这一段文字或跨过上面的表格与代码，用于验证批注浮层是否一致。
"#;

pub fn offline_bootstrap() -> AppBootstrap {
    let ws_key = workspace_key(FIXTURE_WORKSPACE_ROOT);
    let summary_rich = ThreadSummary {
        thread_id: FIXTURE_SESSION_ID.to_owned(),
        cwd: FIXTURE_WORKSPACE_ROOT.to_owned(),
        created_at: "2026-12-20T08:00:00Z".to_owned(),
        updated_at: "2026-12-20T08:30:00Z".to_owned(),
        title: Some("原生 Rune 重构设计评审".to_owned()),
        status: Some(TurnStatus::Completed),
    };
    let summary_notes = ThreadSummary {
        thread_id: FIXTURE_SECOND_SESSION_ID.to_owned(),
        cwd: FIXTURE_WORKSPACE_ROOT.to_owned(),
        created_at: "2026-12-20T07:10:00Z".to_owned(),
        updated_at: "2026-12-20T07:45:00Z".to_owned(),
        title: Some("上下文预算与工具卡梳理".to_owned()),
        status: Some(TurnStatus::Completed),
    };
    let mut sessions_by_workspace = BTreeMap::new();
    sessions_by_workspace.insert(ws_key, vec![summary_rich, summary_notes]);

    let mut session_states = BTreeMap::new();
    session_states
        .insert(FIXTURE_SESSION_ID.to_owned(), SessionStatus { phase: SessionPhase::Idle, failure: None });
    session_states.insert(
        FIXTURE_SECOND_SESSION_ID.to_owned(),
        SessionStatus { phase: SessionPhase::Idle, failure: None },
    );

    AppBootstrap {
        drafts: Some(BTreeMap::new()),
        ui_prefs: Some(json!({
            "theme": "light",
            "modelPickerStyle": "auto",
            "accentColor": "blue",
            "selectedWorkspaceRoot": workspace_key(FIXTURE_WORKSPACE_ROOT),
            "selectedSessionId": FIXTURE_SESSION_ID
        })),
        user_home: Some("C:/Users/demo".to_owned()),
        session_states,
        revision: 1,
        workspaces: vec![Workspace { root: FIXTURE_WORKSPACE_ROOT.to_owned() }],
        sessions_by_workspace,
        model_catalog: offline_model_catalog(),
    }
}

pub fn offline_model_catalog() -> RedactedModelCatalog {
    let default_selection = ModelSelection {
        provider: "demo".to_owned(),
        model: "singularity-pro".to_owned(),
        reasoning: Some("high".to_owned()),
    };
    RedactedModelCatalog {
        error: None,
        default_selection: Some(default_selection),
        providers: vec![RedactedProvider {
            api_protocol: ProviderApiProtocol::Messages,
            provider_id: "demo".to_owned(),
            display_name: Some("Demo Provider".to_owned()),
            base_url: "https://api.example.invalid/v1".to_owned(),
            credential_configured: true,
            models: vec![
                RedactedModel {
                    model_id: "singularity-pro".to_owned(),
                    max_context_tokens: 200_000,
                    max_output_tokens: 16_384,
                    reasoning_variants: Some(vec![
                        "off".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                    ]),
                },
                RedactedModel {
                    model_id: "singularity-fast".to_owned(),
                    max_context_tokens: 128_000,
                    max_output_tokens: 8_192,
                    reasoning_variants: Some(vec!["off".into(), "on".into()]),
                },
            ],
        }],
        web_search: RedactedWebSearchConfig {
            base_url: String::new(),
            credential_configured: false,
        },
    }
}

pub fn offline_session_read() -> SessionReadResult {
    let summary = ThreadSummary {
        thread_id: FIXTURE_SESSION_ID.to_owned(),
        cwd: FIXTURE_WORKSPACE_ROOT.to_owned(),
        created_at: "2026-12-20T08:00:00Z".to_owned(),
        updated_at: "2026-12-20T08:30:00Z".to_owned(),
        title: Some("原生 Rune 重构设计评审".to_owned()),
        status: Some(TurnStatus::Completed),
    };
    let stats = SessionModelUsage {
        ttft_ms: 820,
        ttft_requests: 1,
        decode_tokens: 1_260,
        decode_ms: 9_800,
        tokens: Some(TokenUsageSummary {
            input_tokens: 18_400,
            cached_input_tokens: Some(12_880),
            total_tokens: 19_660,
        }),
    };
    let turn = ThreadTurn {
        started_at: "2026-12-20T08:28:10Z".to_owned(),
        finished_at: Some("2026-12-20T08:28:24Z".to_owned()),
        turn_id: "turn-1".to_owned(),
        status: TurnStatus::Completed,
        error: None,
        stats: Some(stats.clone()),
        items: vec![
            HistoryItem::Message {
                id: "u1".to_owned(),
                status: TurnStatus::Completed,
                role: HistoryMessageRole::User,
                text: "请对比 Tauri v2 WebView2 与原生 Rune 桌面端的架构、排版和状态同步设计。".to_owned(),
                branch: None,
                at: Some("2026-12-20T08:28:10Z".to_owned()),
                stats: None,
                images: Vec::new(),
                files: Vec::new(),
                annotations: Vec::new(),
                skills: Vec::new(),
            },
            HistoryItem::Thinking {
                id: "th1".to_owned(),
                status: TurnStatus::Completed,
                text: "先整理状态层单一事实来源与零 IPC 桥接路径，再列出渲染与选区对比表。".to_owned(),
            },
            HistoryItem::Tool {
                id: "tl1".to_owned(),
                status: ToolStatus::Completed,
                name: protocol::BuiltinToolName::Todo.as_str().to_owned(),
                args: json!({
                    "todos": [
                        { "content": "移植 Bridge 与状态归约器", "status": "completed" },
                        { "content": "对齐主题令牌与图标库", "status": "in_progress" },
                        { "content": "完成端到端录屏对比", "status": "pending" }
                    ]
                }),
                result: Some(ToolResult {
                    output: "updated".to_owned(),
                    background_task_id: None,
                    images: Vec::new(),
                    read_source: None,
                    file_created: None,
                    diff_stats: None,
                    is_error: false,
                    duration_ms: Some(4),
                }),
            },
            HistoryItem::Tool {
                id: "tl2".to_owned(),
                status: ToolStatus::Completed,
                name: protocol::BuiltinToolName::Edit.as_str().to_owned(),
                args: json!({ "path": "crates/desktop/src/bridge.rs" }),
                result: Some(ToolResult {
                    output: "edited".to_owned(),
                    background_task_id: None,
                    images: Vec::new(),
                    read_source: None,
                    file_created: Some(false),
                    diff_stats: Some(DiffStats {
                        added: 142,
                        deleted: 18,
                        truncated: false,
                    }),
                    is_error: false,
                    duration_ms: Some(12),
                }),
            },
            HistoryItem::Message {
                id: "a1".to_owned(),
                status: TurnStatus::Completed,
                role: HistoryMessageRole::Assistant,
                text: FIXTURE_MARKDOWN.to_owned(),
                branch: None,
                at: Some("2026-12-20T08:28:24Z".to_owned()),
                stats: Some(stats.clone()),
                images: Vec::new(),
                files: Vec::new(),
                annotations: Vec::new(),
                skills: Vec::new(),
            },
        ],
    };

    SessionReadResult {
        revision: 1,
        history: ThreadHistory { summary, turns: vec![turn] },
        runtime: SessionRuntime {
            phase: SessionPhase::Idle,
            selection: ModelSelection {
                provider: "demo".to_owned(),
                model: "singularity-pro".to_owned(),
                reasoning: Some("high".to_owned()),
            },
            context_usage: Some(protocol::ContextUsage { used: 19_660, capacity: 200_000 }),
            model_usage: Some(stats),
            pending_question: None,
            pending_messages: Vec::new(),
            failure: None,
        },
        background_tasks: vec![VisibleBackgroundTask {
            task_id: "bg-demo-1".to_owned(),
            command: "cargo test -p desktop --lib".to_owned(),
            description: "运行离线单元验证".to_owned(),
            output: "running 12 tests ... ok".to_owned(),
            state: BackgroundTaskState::Exited { exit_code: 0, duration_ms: 1_840 },
        }],
        context: Some(offline_context_modules()),
    }
}

/// Per `docs/decisions.md`, MCP preview tokens remain `0` before real session measurement.
pub fn offline_context_modules() -> Vec<ContextModule> {
    vec![
        ContextModule {
            id: "agents".to_owned(),
            group: ContextGroup::Instructions,
            label: "AGENTS.md".to_owned(),
            detail: "仓库根指令".to_owned(),
            tokens: 640,
            locked: true,
            enabled: true,
        },
        ContextModule {
            id: "builtin-tools".to_owned(),
            group: ContextGroup::Tools,
            label: "内置工具".to_owned(),
            detail: "bash / read / grep / edit / write".to_owned(),
            tokens: 3_120,
            locked: true,
            enabled: true,
        },
        ContextModule {
            id: "skill:rust-conventions".to_owned(),
            group: ContextGroup::Skills,
            label: "rust-conventions".to_owned(),
            detail: "Rust 编写与审查准则".to_owned(),
            tokens: 180,
            locked: false,
            enabled: true,
        },
        ContextModule {
            id: "mcp:filesystem".to_owned(),
            group: ContextGroup::Mcp,
            label: "filesystem".to_owned(),
            detail: "2 tools".to_owned(),
            tokens: 0,
            locked: false,
            enabled: true,
        },
    ]
}

pub fn offline_mcp_servers() -> Vec<McpServerState> {
    vec![McpServerState {
        server: McpServerInput {
            server_id: "filesystem".to_owned(),
            startup_timeout_sec: 15,
            tool_timeout_sec: 30,
            transport: McpTransportConfig::Stdio {
                command: "npx".to_owned(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into()],
                cwd: None,
                env: BTreeMap::new(),
            },
        },
        connection: McpConnectionState::Connected {
            tools: vec![
                McpToolInfo {
                    name: "read_file".to_owned(),
                    description: "Read a file from disk.".to_owned(),
                },
                McpToolInfo {
                    name: "list_directory".to_owned(),
                    description: "List directory entries.".to_owned(),
                },
            ],
        },
    }]
}

pub fn offline_skills() -> SkillCatalog {
    SkillCatalog {
        skills: vec![
            SkillMetadata {
                name: "rust-conventions".to_owned(),
                description: "Singularity Rust 编写与审查准则".to_owned(),
                path: ".agents/skills/rust-conventions/SKILL.md".to_owned(),
                user_invocable: true,
                disable_model_invocation: false,
            },
            SkillMetadata {
                name: "wf-qa".to_owned(),
                description: "独立实机验收".to_owned(),
                path: ".agents/skills/wf-qa/SKILL.md".to_owned(),
                user_invocable: true,
                disable_model_invocation: false,
            },
        ],
        diagnostics: Vec::new(),
    }
}

pub fn offline_changed_files() -> Vec<ChangedFile> {
    vec![ChangedFile {
        path: "crates/desktop/src/bridge.rs".to_owned(),
        added: 142,
        deleted: 18,
        status: ChangedFileStatus::Modified,
    }]
}

pub fn offline_instructions() -> TextDocument {
    TextDocument {
        path: format!("{FIXTURE_WORKSPACE_ROOT}/AGENTS.md"),
        content: "# Singularity 离线示例指令\n\n仅在显式离线模式使用。\n".to_owned(),
    }
}
