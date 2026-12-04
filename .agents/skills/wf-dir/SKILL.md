---
name: wf-dir
description: 按需现场生成仓库源码目录树快照 directory.html（仅手动触发）
disable-model-invocation: true
---

# 按需生成源码目录快照（`directory.html`）

1. **扫描源码树**：遍历 `crates/`（含 `src/`、`examples/`、`tests/` 及 `build.rs`、`tauri.conf.json`，排除 `target/` 与 `gen/`）与 `apps/desktop/`（`index.html`、`vite.config.ts`、`e2e/`、`src/`，排除 `node_modules/` 与 `dist/`）。按需抽读关键模块确认职责与主要公开导出。
2. **套用固定模板渲染**：读取同目录 [template.html](template.html)，原样保留 `<head>`、全部 CSS 与 `<article class="markdown-body">` 结构，仅替换 `{{CRATES_TREE}}` 与 `{{DESKTOP_TREE}}`：
   * 树形前缀统一使用 `├── `、`└── `、`│   `、`    `；每行路径对齐后用 `<span class="c"># 一句话职责</span>` 标注（不写手工文件数）；
   * 核心入口文件下可列 2～6 个关键公开类型或函数；同质前端小组件可按 `A.tsx / B.tsx` 合并一行，`styles/` 汇总为一行；
   * 注释中的 `<`、`>`、`&` 必须转义为 `&lt;`、`&gt;`、`&amp;`。
3. **落盘并核对完成**：写入仓库根目录 `directory.html`（已由 `.gitignore` 忽略，不提交入库）。核对 `crates/*/src/**/*.rs`、`crates/*/tests/**/*.rs` 与 `apps/desktop/src/**/*.{ts,tsx}` 均已覆盖且无失效路径后，回复可点击的 `file:///` 链接。
