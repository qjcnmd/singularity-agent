---
name: rust-conventions
description: Singularity Rust 编写与审查准则（仅保留 Rustc/Clippy 无法自动兜底的非机械化边界；修改或审查 crates/**/*.rs 时按需加载）。
---

# Singularity Rust 编写与审查准则

* **应用代码优先直白**：默认用具体类型（`&str` / `&[T]` / `String` / `Vec<T>`），不写投机性泛型、`impl Into<T>`、无必要 trait 或 Builder。
* **禁止顺手 `.clone()` 绕过借用检查器**：优先用 `std::mem::take` / `Option::take`、缩短借用作用域或拆字段。
* **异步不阻塞**：长耗时 CPU 计算与阻塞 I/O（同步 SQLite、大文件/进程等待）放入 `spawn_blocking`，不占死 Tokio worker。
* **锁边界、错误根因与确定性**：持有同步 `Mutex` 期间严禁执行 I/O 或调用外部回调；错误保留根因上下文，不静默吞错；需要稳定顺序的输出、序列化或快照统一用 `BTreeMap`。
