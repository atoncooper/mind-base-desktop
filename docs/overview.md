# mind-base-desktop — 桌面端（Tauri 2）

> 全本地运行的桌面版 MindBase：Windows / macOS / Linux（源码构建）。与 MindBase Web 端**无运行时依赖**——不连服务端，数据（文档、向量、笔记、会话、API Key、思维导图）全部落在本机一个可迁移目录的 SQLite 中；Agent/RAG 设计与 Web 端同源。

## 定位

| 维度 | 说明 |
|------|------|
| 技术栈 | Tauri 2（Rust shell）+ React 19 + TypeScript + Vite 8 |
| 版本 | 0.3.0（`src-tauri/tauri.conf.json` / `src-tauri/Cargo.toml` / `package.json`；三处已对齐） |
| 数据 | 本机 SQLite（Tauri IPC → Rust 层读写），无网络后端依赖 |
| 外部调用 | 仅 LLM Provider、联网搜索/抓取（DeepSeek Search/Fetch，回退 SearxNG → Bing → Baidu）、Context7 文档搜索、GitHub 更新检查 |
| 打包 | Windows NSIS（currentUser，中/英）/ MSI；macOS dmg（Apple Silicon，Beta）；Linux 源码构建（未发布安装包） |

## 功能

- **Chat 工作台**：单主 Agent（core）+ 运行时动态派生子代理（`spawn_agent` / `spawn_team`，最多 4 并发、depth ≤3）、DAG `plan`、`ask_user` 交互卡片、实时步骤/团队状态；提示词默认**直接执行**（可逆修改先备份后动手、不请求许可），执行类答复保持精简
- **团队与后台任务**：后台子代理（`spawn_agent(background=true)`）在「团队」面板观察/注入/停止；`run_background` 进程按会话隔离，面板展示运行中 + 历史（SQLite `background_tasks`），可查看日志尾部 / 释放
- **知识库**：本地/云文档导入 → 文本抽取（图片走 OCR）→ 切块 → embedding → SQLite 存储；混合检索（BM25 + 向量 RRF）+ 可选 DashScope gte-rerank 精排（失败自动回退融合顺序）；网页抓取入库；ASR 双模式（云端 / 本地 faster-whisper）
- **文件库与预览**：所有产物落 `exports/`，统一文件库按类型归档；应用内预览 docx / pptx / pdf / xlsx / markdown / 图片，聊天产物卡片与文件库共用一套数据
- **笔记与画布**：Markdown 笔记（自动保存、乐观并发、修订快照/回滚、编辑/分屏/阅读三视图）；simple-mind-map 导图 + Excalidraw 白板
- **科研工作台**：六阶段推进、计划与事件流；文献库（检索/导入/BibTeX 导出/引用核验）、稿件、数据集与实验记录；AI 选刊 / 研究计划 / 引用检查；写作台（大纲/AI 续写/润色/导出）、论文导入（PDF/DOCX/MD/TXT/TeX/HTML，自动拆章、Word 公式转 LaTeX、参考文献解析）
- **简历 / 幻灯片**：Agent 工具生成 Markdown 简历 / pptx 幻灯片，产物进统一文件库
- **自动化长任务**：AI 启动训练/构建/批处理并立即返回，日志按任务/日期落盘；调度器定期产出有界上下文，支持查看、重试、终止，应用重启自动标记中断任务（见 [automation.md](automation.md)）
- **SSH 远程**：主机管理、xterm 交互终端、会话日志，凭据走系统钥匙串；后端保留 SFTP / 端口转发命令，前端面板已随旧版远程设置页清理
- **Agent 能力**：
  - `ask_user` 结构化交互（clarify / confirm / form，调用即结束本轮，作答作为下一条消息）；`plan` DAG；后台子代理的 checkpoint 检查点；
  - 产物卡片：本轮写入 `exports/` 的文件通过 `artifact` 事件推到消息内，可一键打开；
  - 联网搜索 `web_search`：DeepSeek Search 优先，回退 SearxNG（`MIND_BASE_SEARXNG_URL` 优先自建实例）→ Bing → Baidu；`web_crawl` 优先 DeepSeek Fetch，再回退直接抓 HTML；搜索/抓取内容一律视为外部数据；
  - 主动图片输入：粘贴/拖拽/选择图片（≤4 张、单张 ≤5MB、总计 ≤15MB），仅视觉模型启用，不落库；
  - token 计量：每轮汇总全部 ReAct 轮次（含子代理）usage，落 `chat_messages.usage` 并在消息底部展示；流式默认带 `stream_options.include_usage`，`MIND_BASE_STREAM_USAGE=off` 关闭；
  - 工具执行硬超时：每个工具独立线程执行，`MIND_BASE_TOOL_TIMEOUT_SECS`（默认 180s）；卡死工具降级为「工具执行超时」文本、本轮继续；
  - 文件工具沙箱：绑定工作区时会话内相对路径落项目、绝对路径限项目/数据目录；未绑定时落 `agent-files/<agent>/`（数据目录内）；
  - 本机执行：`run_command`（默认关闭，pwsh / cmd / bash）与 `run_sandboxed`（Windows AppContainer / Linux bubblewrap / macOS seatbelt，可断网）；结构化 `git` / `gh` 工具。

## 运行与打包

前置：Node ≥ 22、Rust stable（≥1.88）+ Tauri 2 依赖、Python 3。

```bash
npm ci
npm run fetch:ffmpeg:win    # Windows：下载/复制 ffmpeg + ffprobe sidecar
npm run fetch:ffmpeg        # macOS / Linux：需系统已装 ffmpeg，或 --source 指定目录

npm run tauri dev           # 开发（Vite devUrl http://localhost:1420）
npm run tauri build         # 打包（Windows NSIS/MSI、macOS dmg 等）
```

> ⚠️ 已知待办：FFmpeg sidecar 未做哈希/版本锁定（供应链 TODO，见本项目根 README）。

## 目录结构

```text
mind-base-desktop/                  # 独立仓库根 = 应用根
├── README.md
├── LICENSE                         # MIT
├── package.json / package-lock.json / vite.config.ts / tsconfig*.json
├── index.html
├── docs/                           # overview / cross-platform / rust-architecture / automation / agent-orchestration
├── public/                         # 静态资源
├── scripts/                        # fetch-ffmpeg.ps1 / fetch-ffmpeg.mjs（sidecar 准备）
├── src/                            # React 19 前端（components/ + lib/ IPC 封装 + types/）
└── src-tauri/                      # Rust shell
    ├── tauri.conf.json / Cargo.toml / Cargo.lock / build.rs
    ├── src/
    │   ├── app/                    # Builder / setup / tray / IPC 命令注册
    │   ├── agent/                  # core（会话/流式/相关性）、harness（ReAct/工具/子代理/后台任务）、skills、profile
    │   ├── workspace/              # notes / mindmap / research / literature / dataset / manuscript / resume / slides / library
    │   ├── repositories/           # 数据访问层（SQL 只写这里）：chat / background_tasks / checkpoint / research / …
    │   ├── knowledge/ media/ llm/  # 知识链路 / 媒体运行时 / 模型访问
    │   ├── automation/ toolkit/ sandbox/
    │   └── infra/                  # db / config / logging / python_runtime / ssh / updater
    ├── prompts/                    # core/base.md + 可加载提示词、worker/base.md（可编辑数据）
    ├── resources/ / capabilities/ / tests/
    └── binaries/                   # ffmpeg/ffprobe sidecar（gitignored）
```

## 发布

CI：PR / main 由 `.github/workflows/ci.yml` 跑前端构建 + `cargo check/test`（Windows + macOS）；
tag `v<version>`（与 `src-tauri/tauri.conf.json` 版本一致）触发 `.github/workflows/release.yml`——Tauri 签名构建（Windows NSIS/MSI + macOS dmg、`.app.tar.gz`）+ FFmpeg sidecar，上传安装包与 `latest.json` 到 GitHub Release。详见根 README。
