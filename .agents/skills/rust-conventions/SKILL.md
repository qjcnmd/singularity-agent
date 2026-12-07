---
name: rust-conventions
description: Singularity Rust 编写与审查准则（聚焦 Clippy 与编译器无法自动兜底的建模、并发、所有权与错误边界；修改或审查 crates/**/*.rs 时按需加载）。
---

# Singularity Rust 编写与审查准则

本项目是本地单用户桌面应用（`publish = false`，`Cargo.toml` 已强制 `unsafe_code = "forbid"`、`unwrap_used`/`await_holding_lock`/`allow_attributes_without_reason`/`redundant_clone` 等 35+ 条 lint）。本技能只保留编译器与 Clippy 抓不到的核心判断，写代码与审查共用同一标准。

## 1. 状态建模与 API 简洁度

* **让非法状态不可表达**：用 `enum` 替代多个 `bool` 组合与“如果 X 则必须 Y”注释；在构造或外部边界做一次校验，内部直接消费已校验类型。
* **应用代码优先直白**：默认用具体类型（`&str` / `&[T]` / `String` / `Vec<T>`），不写投机性泛型、`impl Into<T>` 或 Builder；仅在确需多态或扩展时定义 trait，不为了“组织代码”硬拆 trait。
* **可见性最小化**：默认私有，按需收窄到 `pub(super)` / `pub(crate)`；不把 `Arc`/`Mutex`/`RefCell` 暴露到外部签名（需共享状态时内部封装 `Arc<Inner>`）。

## 2. 所有权、借用与确定性

* **禁止顺手 `.clone()` 绕过借用检查器**：优先用 `std::mem::take` / `std::mem::replace` / `Option::take`、缩短借用块或拆字段；确需克隆小而不可变的数据时做到有意识而非糊弄编译。
* **不泄漏 `HashMap` 遍历顺序**：输出、序列化、日志快照或测试断言要求稳定顺序时，用 `BTreeMap` 或显式排序。
* **Trait 契约一致**：手写 `Ord` 时必须同步手写匹配的 `PartialEq` / `PartialOrd` / `Hash`（比较和忽略完全相同的字段），避免破坏 `BTreeMap`/`HashMap`/`sort`/`dedup`。

## 3. 错误边界与防 Panic

* **外部输入可达路径零意外 Panic**：对来自用户、文件、网络、MCP、SQLite 或模型流的数据，禁止裸切片/数组索引与可能溢出的算术，改用 `.get()`、`checked_*` / `saturating_*` 与显式模式匹配（`let Some(v) = ... else`）。
* **错误保留根因与上下文**：用 `thiserror` 错误类型保留 `source` 与关键定位信息（路径、ID、键值），禁止 `map_err(|_| ...)` 静默吞掉上游错误；不把 `panic!` / `catch_unwind` 当常规控制流。
* **显式资源清理与 `Drop` 守卫**：`Drop` 不得 panic、失败或长阻塞；需要可失败关闭时提供显式 `close`/`shutdown`，`Drop` 仅做尽力兜底。Drop guard 必须绑定具名变量（`let _guard = ...`），严禁 `let _ = ...`（会立即释放）。

## 4. 并发与异步（Tokio）

* **优先消息传递，缩短锁域**：共享状态按关联不变量合在同一锁内、持锁仅限数行内存操作；持锁期间严禁调用外部回调或阻塞 I/O，严禁把 `MutexGuard` 返回给调用方，不用 `into_inner` 盲目吞掉 poisoned lock。
* **避免阻塞异步运行时**：长耗时 CPU 计算或阻塞 I/O（如同步 SQLite、大文件/进程等待）放入 `spawn_blocking`，不占死 Tokio worker 线程。
