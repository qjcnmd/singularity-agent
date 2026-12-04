---
name: wf-dev
description: Singularity 开发与交付流程：开工对齐与子代理分工、实机 UI 迭代、check.ps1 门禁、独立审查与 .reviews/ 归档、main/PR 分流。
---

# Singularity 研发流程

## 1. 开工对齐、子代理分工与 UI/UX 迭代

* **干净基线与范围对齐**：动工前工作区有无关未提交改动先提醒拆分；从开放调研转入写代码前，先用 5 行列清「做什么 / 复用哪些现有模块 / 哪些平行入口要同步 / 不做什么」；涉及跨模块共享状态或新交互方案，先用 3 行讲清实现思路与耦合代价再写代码。
* **子代理分工**：只读调研/排查鼓励派子代理；同一批写代码最多配 1 个实现子代理（简报包含本次目标、`docs/decisions.md`、复用/平行入口清单与“排错先跑最小 Scope”约束），局部小改由主代理直接完成；各环节按当前可用额度与场景灵活选工具，不固定绑定某一家模型或 CLI。如选用本机 Codex（调研、实现或审查），统一经 `scripts/codex-run.ps1`（默认 `-Mode run`，审查传 `-Mode review`），**派 Codex `-Mode run` 实现时简报须显式禁止其自跑 `wf-qa`/Playwright 真机验收**（留给主代理的独立空白上下文 QA 子代理）。送审前主代理必须核查 `git diff --stat` 与新增函数（净增 > 300 行或亮 `Large batch` 黄灯时，须抽读新增大文件与同步原语排查过度设计与过度防御），确认复用、平行入口与测试增量。
* **单主题小批**：每批只包含一个独立主题，不在业务提交/PR 中混入无关工作流或规则修改（互不依赖的变更拆为独立 commit，流程优化另提提交或由 `wf-retro` 集中收口）。
* **阶段收口清零**：独立后端能力全绿后，若接下来要大改界面或改工作流，先提醒用户“先审/先合入清零，再换主题或开新会话”，避免跨主题滚雪球与长会话反复压缩。

涉及界面或交互改动时，按轻量开发态迭代（**迭代期不反复跑 Release 打包**）：

1. **视觉比选与真实前端预览**：多方案视觉/大布局比选优先用轻量内联 HTML 交互对比（1 轮拍板）；定案后一律直接改 `apps/desktop/src/` 真实前端（后端未完先最小占位，不动 `crates/`），明显布局/视觉改动先渲染截图自检对齐、换行与截断。
2. **开发态启动与预览**：先运行 `npm --prefix apps/desktop run build` 与 `cargo build -p app --bin singularity-desktop --locked`。
   * 首次预览：**请用户在本机终端运行 `npm --prefix apps/desktop start`**（连真实数据目录 `~/.singularity/`；Antigravity 无交互终端勿盲拉 GUI 窗口以免不可见并占锁）。
   * 后续微调：重跑 `npm --prefix apps/desktop run build` 与增量 Debug 构建后重启预览。
3. **确认闸门**：用户确认界面与交互满意后，再接通剩余后端/协议导出并进入门禁。

## 2. 本地检查与收口确认

按受影响范围运行 `pwsh -File scripts/check.ps1 -Scope <rust|protocol|desktop|size|arch|all>`（排错先跑最小 Scope 如 `-Scope rust` / `-Scope desktop -SkipE2E`，全绿后补跑完整 Scope）；若 `size` 亮出**测试增量、巨批或业务/规则混装黄灯**，先向用户说明原因。

* **送审前先自测**：送审前对本次新增或改动的核心路径与边界做最小验证（应用生产代码改动按下条执行 `wf-qa`）；涉及大架构、协议或并发改造的，收口前主动附新增边界的黑盒测试覆盖盘点。
* **生产代码改动自动实机 QA**：凡改动 `crates/` 后端或 `apps/desktop/` 前端逻辑且门禁全绿后（纯静态样式/文案微调改做渲染截图自检，纯文档/脚本/测试跳过），按 [wf-qa](../wf-qa/SKILL.md) 模式 A 派 1 个独立空白上下文 QA 子代理做 1 轮真实模型隔离探索验收（覆盖本次改动、关联老路径、控制台/日志与关键截图），修完确认的功能缺陷后再进入收口确认；即使自主推进，未完成 `wf-qa` 也不得合入或更新桌面运行包。若独立审查 R1/R2 修复改动了交互、持久化或运行时状态机，合入前须补跑一次受影响路径的定向 `wf-qa`。
* 门禁与实机验收通过后，简要汇报改动行为、实测发现与手测项。独立审查的核心是**空白上下文、只读与统一准则**，不绑定特定工具或模型；仅当同时有另一可用且有额度的跨模型通道（如本机已登录且可用的 Codex）时，优先交叉复核以减少同源盲区；外部通道未配置、无额度、未订阅或不可用时，直接使用**空白上下文子代理审查**（不因同模型阻塞）。若用户未在开场指定审查方式，**在同一次收口确认中**按当前可用通道请用户选定：
  * **空白上下文子代理审查**（始终可用；无可用跨模型通道、改工作流/脚本/规则或反过度设计体检时放首位）；
  * **跨模型外部通道审查**（可选，仅在对应通道可用且未在 `AGENTS.local.md` 停用时提供；非同一通道实现的核心业务代码或大改动时可放首位）；
  * **免审直接入库**（纯文档/配置/样式微调或明显局部小改时放首位）。

## 3. 独立审查与 `.reviews/` 归档

1. **结构化审查简报**（只写仓库外信息，不贴大段源码或复述 `AGENTS.md`）：
   * `## 目标与边界`：1～2 句目标、确认范围及不做范围（除 `docs/decisions.md` 外）；
   * `## 审查范围`：基准（如 `git diff origin/main`）与关键文件；
   * `## 已跑验证`：已通过的 `check.ps1` Scope 与实机/运行验证项；
   * 第 2 轮另附：R1 已修复的阻断项与驳回理由，严禁将非阻断项带入复审。
   * 审查准则、证据等级与输出格式统一定义在 [review-rubric.md](review-rubric.md)（`scripts/codex-run.ps1 -Mode review` 按 `-Round` 自动附加；子代理通道直接读取该文件）。
2. **执行并归档 `.reviews/`**：
   * **空白上下文子代理通道**（通用默认）：以同一 4 段简报启动全新只读子代理，要求其完整读取 [review-rubric.md](review-rubric.md)、按标准输出 `## Verdict` 与证据等级，并对简报声称已通过的门禁项至少核查一次脚本实际执行命令；收回后主代理**原样落盘** `.reviews/<yyyy-MM-dd_HHmmss>_wf-dev_r<N>_<shortHead>.md`（完整保留 YAML frontmatter `ts, reviewer: "subagent", model, kind, round, head, verdict` 以及 `# Review Brief` 与未改动的 `# Review Report`，事后分诊处置写在独立段落或对话中，不覆盖原始报告）。
   * **外部 Codex 通道（可选）**：仅在用户选择且本机可用时使用；简报写 `$env:TEMP` 唯一 UTF-8 无 BOM 文件 `$promptFile`，运行（默认 `-Model codex/gpt-6.2-sol -Effort medium` 且禁桌面 hooks，自动记真实 model/effort 并归档 `.reviews/`；仅需深度核查时显式传 `-Effort high` 或 `-Effort xhigh`）：
     ```powershell
     pwsh -File scripts/codex-run.ps1 -Mode review -PromptFile $promptFile -Kind wf-dev -Round <1|2> -DeletePrompt
     # 附多图时改用表达式调用：& ./scripts/codex-run.ps1 -Mode review -PromptFile $promptFile -Kind wf-dev -Round <1|2> -Images @('<图1>','<图2>') -DeletePrompt
     ```
     后台等待超时提醒按档位设置：`medium` 设 10 分钟，`high` / `xhigh` 设 15 分钟；若脚本返回 `CODEX_UNAVAILABLE`（无额度、未订阅、鉴权过期或未安装），直接切换空白上下文子代理通道。
3. **去黑盒、客观分流与 2 轮熔断**：
   * 收到报告**严禁照单盲修**；**每轮审查后必须在回复里贴出极简白话清单**（修了哪几条现象、驳回哪几条过度建议及理由、`.reviews/` 归档链接），绝不做黑盒。
   * **分流准则**：先判证据与确定性——`[静态推导]` 仅作非阻断备注、默认驳回（仅核实为必错缺陷时再按确定性缺陷处理）；`[已复现]` 或 `[确定性缺陷]` 中，≤ 30 行且不引入新机制、不改变既有体验的直接修复；单条预计 > 30 行或需新增解析器/拦截器/协议/状态的，按 `docs/decisions.md` 与运行边界优先驳回，存在真实取舍则说明触发场景、实现代价与「拒收并记入 `docs/decisions.md`」选项交用户决定。
   * **2 轮硬上限与同特性熔断**：仅确认并修复了阻断项才跑第 2 轮（重跑受影响 Scope 后复审；硬上限 2 轮，不再自动追加第 3 轮；涉及跨端入库前补跑 1 次 `-Scope all`）。若**同一子特性连续 2 轮触发阻断或重要修补**，立即停手并首选推荐砍掉或降级为简单版（记入 `docs/decisions.md`）。

## 4. 入库、PR 分流与打包

* **中小改动**：确认收口后直接提交 `main` 并 `git push origin main`。
* **大改动或依赖变更**（> 5 个代码文件、净增 > 200 行或改 `Cargo.toml`/`Cargo.lock`/`apps/desktop/package*.json`）：切分支提交推送并 `gh pr create`，待 `Supply-chain policy` 与 `Windows` 全绿后 `gh pr merge --squash --delete-branch` 并同步本地 `main`。
* **交付摘要与运行包**：汇报检查结果、白话审查摘要（通道、轮次、修复/驳回类目与 `.reviews/` 路径）及提交/PR 链接；桌面运行包（见 `AGENTS.local.md`）仅在整批应用生产代码改动最终收口或用户要求时按 `docs/development.md §5` 更新一次。
