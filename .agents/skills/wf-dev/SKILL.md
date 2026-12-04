---
name: wf-dev
description: Singularity 开发与交付流程：开工对齐与子代理分工、实机 UI 迭代、check.ps1 门禁、独立审查与 .reviews/ 归档、main/PR 分流。
---

# Singularity 研发流程

## 1. 开工对齐、子代理分工与 UI 迭代

* **干净基线与范围对齐**：工作区有无关未提交改动先提醒拆分。从开放调研转入写代码前，用 5 行列清「做什么 / 复用哪些模块 / 同步哪些平行入口 / 不做什么」；跨模块共享状态或新交互先讲清思路与耦合代价。
* **子代理分工**：
  * 调研/排查鼓励派子代理；同一批写代码最多配 1 个实现子代理，简报明确目标、`docs/decisions.md`、复用清单与“排错先跑最小 Scope”。局部小改由主代理直接完成。
  * 送审前主代理先查 `git diff --stat` 与新增函数；净增 > 300 行或亮 `Large batch` 黄灯时，抽读新增大文件与同步原语排查过度设计与过度防御。
* **单主题与阶段收口**：每批只做单一主题，业务改动与工作流/规则修改分开提交。每个大主题或 PR 合入后顺口提醒可新开干净会话，但不硬性打断用户要求连续推进的任务。

涉及界面或交互改动时，按轻量开发态迭代（迭代期不跑 Release 打包）：

1. **视觉比选与真实前端预览**：多方案视觉/大布局比选先用轻量 HTML 对比拍板；定案后直接改 `apps/desktop/src/` 真实前端，明显布局改动渲染截图自检。
2. **开发态启动与预览**：运行 `npm --prefix apps/desktop run build` 与 `cargo build -p app --bin singularity-desktop --locked`。首次预览请用户在本机终端执行 `npm --prefix apps/desktop start`（连真实 `~/.singularity/`）；后续微调重跑构建后重启预览。
3. **确认闸门**：用户确认界面与交互满意后，接通剩余后端/协议导出并进入门禁。

## 2. 本地检查与收口确认

按影响面运行 `pwsh -File scripts/check.ps1 -Scope <rust|protocol|desktop|size|arch|all>`（排错先跑最小 Scope 如 `-Scope rust` / `-Scope desktop -SkipE2E`，全绿后补跑完整 Scope）。若 `size` 亮出测试增量、巨批或混装黄灯，先说明原因。

* **自测与测试盘点**：送审前验证核心路径与边界；涉及大架构、协议或并发改造的，收口前主动附新增边界的黑盒测试覆盖盘点。
* **应用改动实机 QA**：
  * 改动 `crates/` 后端或 `apps/desktop/` 前端逻辑且门禁全绿后，按 [wf-qa](../wf-qa/SKILL.md) 模式 A 派独立空白上下文 QA 子代理做 1 轮真实模型隔离验收，修完确认的功能缺陷后再收口；自主推进时未完成 `wf-qa` 也不得合入或更新桌面包。
  * 豁免范围：纯文档/脚本/测试跳过；纯静态样式/文案微调改做渲染截图自检；纯死代码删除或零行为变化的内部整理且自动化门禁（Rust + E2E）已完整覆盖时，可在汇报中说明后跳过真机 QA。
  * 若审查 R1/R2 修复改动了交互、持久化或运行时状态机，合入前对受影响路径补跑定向 `wf-qa`。
* **收口确认**：门禁与验收通过后，简报改动行为、实测发现与手测项。若用户未预先指定审查方式，同一次收口中请用户 2 选 1：
  * **空白上下文子代理审查**（核心业务代码、大改动、改工作流/脚本/规则或反过度设计体检时推荐）；
  * **免审直接入库**（纯文档/配置/样式微调或明显局部小改时放首位）。

## 3. 独立审查与 `.reviews/` 归档

1. **结构化审查简报**（只写仓库外信息，不贴大段源码或复述 `AGENTS.md`）：
   * `## 目标与边界`：1～2 句目标、确认范围及不做范围（除 `docs/decisions.md` 外）；
   * `## 审查范围`：基准（如 `git diff origin/main`）与关键文件；
   * `## 已跑验证`：已通过的 `check.ps1` Scope 与实机验证项；
   * 第 2 轮另附：R1 已修复的阻断项与驳回理由，不把非阻断项带入复审。
   * 审查准则、证据等级与输出格式统一见 [review-rubric.md](review-rubric.md)。
2. **执行并归档 `.reviews/`**：
   * 以同一 4 段简报启动全新空白上下文子代理：涉及代码逻辑、并发、协议或持久化时派完整执行能力子代理（`self`），允许在 `$env:TEMP` 写临时脚本、跑定向测试与复现并在结束前清净，但不修改仓库源码；纯文档或配置小改可用轻量 `research` 子代理。
   * 要求其完整读取 [review-rubric.md](review-rubric.md)、输出标准 `## Verdict` 与证据等级，并对简报声称通过的门禁至少核查一次脚本实际命令。
   * 收回后主代理**原样落盘** `.reviews/<yyyy-MM-dd_HHmmss>_wf-dev_r<N>_<shortHead>.md`（完整保留 YAML frontmatter `ts, reviewer: "subagent", model, kind, round, head, verdict`、`# Review Brief` 与未改动的 `# Review Report`；事后分诊处置写在独立段落或对话中，不覆盖原始报告）。
3. **去黑盒分流与 2 轮熔断**：
   * 收到报告严禁盲修；每轮审查后在回复里贴极简白话清单（修了哪几条、驳回哪几条及理由、`.reviews/` 链接）。
   * **分流准则**：`[静态推导]` 仅作非阻断备注、默认驳回（核实为必错缺陷才按确定性缺陷处理）；`[已复现]` 或 `[确定性缺陷]` 中，≤ 30 行且不引新机制、不改既有体验的直接修；单条 > 30 行或需新增解析器/拦截器/协议/状态的，按 `docs/decisions.md` 与运行边界优先驳回，存在真实取舍则说明触发场景、代价与「拒收并记入 `docs/decisions.md`」选项交用户拍板。
   * **2 轮硬上限与同特性熔断**：仅修复了阻断项才跑第 2 轮（硬上限 2 轮；跨端改动入库前补跑 1 次 `-Scope all`）。同一子特性连续 2 轮触发阻断或重要修补时立即停手，首选推荐砍掉或降级为简单版并记入 `docs/decisions.md`。

## 4. 入库、PR 分流与打包

* **中小改动**：确认收口后直接提交 `main` 并 `git push origin main`，随后跟踪 GitHub Actions CI（`gh run watch`）确认 `Supply-chain policy` 与 `Windows` 全绿后再汇报完成。
* **大改动或依赖变更**（> 5 个代码文件、净增 > 200 行或改 `Cargo.toml`/`Cargo.lock`/`apps/desktop/package*.json`）：切分支提交推送并 `gh pr create`，待 `Supply-chain policy` 与 `Windows` 全绿后 `gh pr merge --squash --delete-branch`、同步本地 `main` 并确认 `main` CI 转绿。
* **交付摘要与运行包**：汇报检查结果、白话审查摘要与提交/PR 链接；桌面运行包仅在整批应用生产代码改动最终收口或用户要求时按 `docs/development.md §5` 及 `AGENTS.local.md` 更新一次。
