# Singularity 仓库指令

Windows 本地单用户桌面端 + Windows/Linux 无头服务 AI 编程工作台（Rust `crates/` + Tauri v2 / React `apps/desktop/`；所有 `crates/` 改动须通过 Linux CI 编译与测试）。

## 按需阅读

| 文档 | 什么时候读 |
| --- | --- |
| [已确认的取舍](docs/decisions.md) | 审查、修复、精简前（表内限制不当缺陷，也不再提议修改） |
| [架构说明](docs/architecture.md) | 判断状态归属、Actor 边界与运行边界 |
| [开发指南](docs/development.md) | 门禁口径、测试保留与清理标准、打包交付 |
| [安装与配置](docs/INSTALL.md) | 改配置文件、数据目录、指令或技能加载规则 |
| [研发执行流程](.agents/skills/wf-dev/SKILL.md) | 改代码、UI/UX 迭代、独立审查与交付时 |
| `AGENTS.local.md`（若存在） | 本机检索索引、默认真实模型、运行包路径与构建缓存 |

## 决策边界

* **先问再做**：不越出[架构说明#运行边界](docs/architecture.md#运行边界)；未明确要求的界面/文案变化、常驻测试套件新增独立场景或依赖、大块删改既有机制、`architecture.html` 结构改版前先确认。
* **存储与锁**：不写 SQLite 旧格式迁移（改存储格式直接退出应用并清空 `~/.singularity/singularity.db*` 与 `sessions/`）；仅更新运行包或改存储格式时先退出占锁实例。

## 红线与检查

* **红线**：生产代码与功能验收只用真实模型，进程内不做 Mock；测试保留与隔离细则见[测试保留与清理标准](docs/development.md#测试保留与清理标准)。
* **门禁与同步**：按影响面跑 `pwsh -File scripts/check.ps1 -Scope <rust|protocol|desktop|size|arch|all>`（`crates/protocol/src/` 改动须跑 `-Scope protocol` 同步前端类型）；`architecture.html` 仅在架构/主流程结构性变更或用户明确要求时更新。仅触及真实厂商协议编解码、新增或修改主交互链路、持久化/运行时状态机或发版前，门禁全绿后按 [wf-dev §2](.agents/skills/wf-dev/SKILL.md) 触发独立 `wf-qa` 实机验收。
