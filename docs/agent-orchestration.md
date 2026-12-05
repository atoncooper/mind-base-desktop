# Agent 编排 v2：一个主 Agent + 动态子代理

> 状态：已落地（本仓库）。旧版「chat / memory / note / code / search / academic / research 七个专职 agent」的委托模型已移除。

## 1. 为什么要改

v1 把「谁会干什么」写死在代码里：`AgentKind` 枚举 + 每种 kind 一个固定工具集 + 一个固定系统提示词，`delegate_to_agent` 只能委托给这七个目标。结果是：

- 用户说「做个简历」，模型只能想到 `generate_resume` 这一个专用工具；
- 需要多角度检索时，没有并行的概念，只能串行委托；
- 想加一种新角色（比如「审查员」），必须改 Rust 枚举、工具表、提示词三处；
- 用户要自己建 agent（`create_agent`）才能扩展，等于把编排责任推回给用户。

v2 把编排权交回主 Agent：它只有一个身份，但可以在运行时**派生任意角色的子代理**，并给每个子代理分配工具、预算和是否后台执行。

## 2. 模型

```text
用户 ⇄ 主 Agent (lead, depth 0)
            │ spawn_agent(role, instructions, task, tools?, background?)
            ├── worker (depth 1)  ── 可继续派生 (depth 2 … depth 3, 到此为止)
            └── worker (depth 1)  ── 同一批用 spawn_team 并发
```

- **子代理看不到对话历史**：它只拿到 `system = worker/base.md + 角色要求 + 任务书`。因此任务书必须自包含（背景 / 输入 / 输出格式 / 验收标准），这条写进了主 Agent 的提示词。
- **结构上限**：`MAX_SPAWN_DEPTH = 3`（根 depth 0，`AgentProfile::can_spawn` 要求 `depth < 3`，即最多派到 depth 3）、`MAX_TEAM_MEMBERS = 4`、worker 默认 12 步（上限 30）。这些是 runtime 的硬约束，不是提示词里的建议。
- **工具白名单**：worker 默认用 `WORKER_TOOLS`（检索 / 读写文件 / 记忆 / 计划 / 技能），不含 `ask_user`、不含编排工具；主 Agent 可以按任务收窄或放宽（`tools` 参数）。
- **内置角色预设**：`researcher / writer / critic / coder / analyst`，用 `role_preset` 引用，也可以用 `role` + `instructions` 完全自定义。

## 2.1 默认直接执行（提示词纪律）

`prompts/core/base.md` 对主 Agent 有硬性要求：

- **修复 / 改造 / 清理类请求直接做**：能备份的先备份（`.bak` 或副本），然后动手、改完验证；
  禁止用「你回一句我就执行」「要不要我继续」「等你确认后我再动手」收尾。
- **只有三种情况才问**（优先 `ask_user`，一次一个）：不可逆且无法备份的破坏；必须用户主观取舍；
  缺关键输入、继续只能编造。其余按最合理假设继续，并在结果里注明假设。
- **执行类答复默认极简**：≤5 行，只写「做了什么 + 验证结果 + 需要知道的差异/风险」；
  长篇审计/方案只在用户明确要求时输出。
- 覆盖/修改用户文件前先备份再直接执行；`ask_user` 的 `confirm` 只用于不可逆操作，不用来征求日常修改许可。
- 相关的「先让用户确认」旧规则已从 `common/排版规范`、`work/word文档`、`work/ppt生成`、`research/科研` 中移除。

## 3. 工具面

| 工具 | 作用 |
|---|---|
| `spawn_agent` | 派生一个子代理。`background=true` 时立即返回 agent id，任务进后台。 |
| `spawn_team` | 最多 4 个成员并发执行互不依赖的子任务，按成员分节返回汇总；失败成员单独标注。 |
| `agent_status` | 列/查后台代理（角色、状态、耗时、步数、结果摘要）。 |
| `agent_result` | 取回某个后台代理的完整结果。 |
| `agent_message` | 给运行中的后台代理追加指令（下一步边界生效）。 |
| `agent_stop` | 停止后台代理。 |
| `list_agent_roles` | 查内置角色与全部可用工具名（组装 spawn 请求前查一次）。 |

旧工具 `delegate_to_agent`、`create_agent`、`list_agents` 已删除；`agent_task_spawn` 命令也已删除——**后台子代理与 `run_background` 任务都只能由 Agent 创建，UI 只读 / 可停止**。

## 4. 后台子代理（团队）

> 注意：这里的「后台」指子代理异步执行，属于「团队」概念；与顶栏的「后台任务（进程）」是两套东西。

- 入口：`spawn_agent(background=true)` → `harness::tasks::spawn_profile_task`。
- 每个任务有预算（步数 / 工具调用数 / 截止时间），在 ReAct 步边界检查；超预算强制收尾。
- 结果落在会话黑板（`record_session_finding`）与 `conversations/<session>` 的 turn 日志里，可在对话里通过 `agent_result` 取回。
- 前端「团队」面板只是观察窗（列表 / 注入 / 停止），不再有「新建后台任务」按钮。

## 4.1 后台任务（进程）：按会话记录与隔离

- 入口：`run_background`（start / list / output / stop）→ `toolkit::process::spawn_detached`，
  把脚本 / 项目服务作为**独立进程**跑起来；`run_command` 是同步命令，二者都在
  「后台任务」面板分栏展示。
- **按会话隔离**：每次登记都带 `session_id`，面板只列当前对话的任务；
  工具侧 `list / output / stop` 也只作用于当前会话，跨会话释放会被拒绝。
- **历史记录**：内存注册表只保留运行中的单元；登记即写 `background_tasks` 表
  （SQLite），pid / 日志路径 / 结束状态（exited / failed / stopped / timeout /
  interrupted）逐步补写。进程结束或被释放后仍能在该会话的「历史记录」里回看
  输出尾部。应用重启时先 `reconcile` 把上次遗留的 running 标成 interrupted，
  再从进程记录册接管仍然存活的进程（保留原会话与日志路径，状态恢复为 running）。
- 历史保留 30 天、每会话最多 200 条，由启动时 `prune` 清理；删除会话时历史随
  `delete_session_cascade` 一起删除。

## 5. 提示词层

| 目录 | 用途 |
|---|---|
| `src-tauri/prompts/core/base.md` | 主 Agent：判断体量、并行、派生协议、团队纪律、交付规范、默认直接执行。 |
| `src-tauri/prompts/core/{code,common,research,work}/*.md` | 可加载提示词（`load_prompt` 按需载入）：代码规约、排版/数学/可视化/联网、科研、Word/PPT/日常交付。 |
| `src-tauri/prompts/worker/base.md` | 子代理铁律：只做任务书的事、没有用户可问、不编造、产物落盘、预算意识。 |

提示词在数据目录里可编辑，改完下一轮立即生效；删掉会回落到编译内置的默认值。

## 6. 文件产物

专用的「简历页 / PPT 页」已删除，改为一个**文件库**：

- 所有产物落在 `<data>/exports`，`library_list` 递归扫描并按扩展名归类（doc / slide / sheet / markdown / pdf / image / data / code / archive）；
- `library_resolve` / `library_delete` 在后端校验路径必须落在库内，前端只拿绝对路径去 `openPath`；
- 聊天里的产物卡片仍然实时出现，历史产物统一到文件库页面查看。

## 7. 工作区（Workspace）与项目模式

**工作区是一等公民**（Codex 式）：先选项目，再在这个项目里开对话。

- `workspaces` 表（id / name / path / last_opened_at）只是「最近打开」索引；会话的绑定仍存在
  `chat_sessions.workspace_dir`，工具层拿到的就是一个普通路径。
- 创建会话或绑定目录时自动把该文件夹登记进 `workspaces`（幂等：同一路径只有一行，刷新 last_opened_at）。
- 路径统一做 `\\?\` 前缀剥离（`plain_path`）：Windows `canonicalize` 会返回 verbatim 路径，不去掉就会和会话里存的普通路径不相等，导致工作区高亮对不上、列表出现重复行。
- 三个入口，任意窗口宽度都可用：
  1. 会话侧栏「工作区」区块（展开态）：普通对话 / 最近工作区 / + 文件夹；
  2. 顶栏常驻「选择工作区」按钮（下拉菜单：普通对话 / 最近工作区 / 打开文件夹…）；
  3. 侧栏收起成 64px 窄脊时的文件夹按钮（打开同一个菜单）。
- 注意：`chat-google.css` 的 `@media (max-width: 980px)` 会把会话侧栏强制收起，默认 800×600 窗口正好命中——这就是旧版「看不到工作区」的原因。窗口默认值已改为 1320×880（minWidth 960），窄窗仍可用顶栏入口。

### 绑定后的行为

新建对话时可以绑定一个真实文件夹（Codex 式工作区）：

- 会话级存储：`chat_sessions.workspace_dir`（空 = 未绑定）；`chat_session_create` 与 `chat_session_set_workspace` 都会校验目录真实存在。
- 工具行为随绑定改变：
  - `read_file` / `write_file` / `list_dir` 的相对路径落到项目里，绝对路径必须在项目内（文件库 `exports/` 与数据目录仍可用）；
  - `run_command` 默认 cwd = 项目目录；
  - `git` / `gh` 省略 `repo` 时用项目目录，且显式 repo 也必须在项目内。
- 系统提示注入「当前工作目录（项目模式）」一节：先读再改、改动聚焦、不碰无关文件、不做破坏性操作、改完跑构建/测试。
- 子代理与后台 agent 共享同一绑定（按 session_id 解析），所以 writer/coder 也在项目里干活。
- 成品文件（Word/PPT/报告）仍写 `exports/` 进文件库，不塞进源码目录。

## 8. 已知边界

- 科研工作台（`research_ask`）仍走 `run_kind_agent(AgentKind::Research)`：它是功能级 ReAct 运行，不属于「委托」模型，暂未改成 spawn（后续可迁移为 `spawn_agent(role="research") + 项目简报`）。
- 文件库暂未做版本（v1/v2）与 DB 索引：`exports` 的扁平扫描对单机规模足够，需要时可在此基础上加 `files` / `file_versions` 表。


## 9. 模型列表与选择

- **数据源**：`provider_models` 命令合并「提供方实时 `GET /models`」与目录静态清单，去重排序；
  OpenCode Zen/Go 的模型列表是公开端点，**没有 key 也能拉到**（Zen 当前 110+，Go 37），
  其它提供方无 key 时退回目录清单，保证选择器永远有内容。
- **目录维护**：`src-tauri/src/llm/ai_providers.rs` 里四个 OpenCode 提供方（Zen / Zen-Claude /
  Go / Go-Claude）的 `models` 已按官方当前清单刷新；新增 `catalog_tests` 断言：
  清单非空、无重复、覆盖 claude/gpt/gemini/glm/deepseek/kimi/qwen/minimax/grok 各家族，
  且**默认模型必须在清单里**（防止「默认值指向已下架 id」）。
- **分页拉取**：`provider_models_page(provider, offset, limit, query, refresh)` 每次只返回一段
  （默认 50 条，上限 200），过滤在服务端做，搜索同样分页；完整清单按 `provider|base_url`
  缓存 10 分钟，`refresh=true` 强制重拉。提供方 `/models` 本身不分页，所以首次仍是一次
  HTTP 拉全量，但**不会一次性传到前端、也不会每次展开都重打网络**。
- **菜单形态**：按提供方折叠（手风琴），默认只展开当前选中的提供方；搜索时自动展开命中分组。OpenRouter 这类 400+ 模型的提供方不会一次性铺开。
- **每轮覆盖模型**：`chat_ask(model)` → `chat_client_for_with_model`；空串/None 回落到
  该提供方在「模型配置」里保存的模型，再回落到目录默认值。选择结果存在
  `localStorage["mb.chat.model-selection"]`，刷新后仍生效。


## 10. 文件库的应用内预览

点文件库里的文件名即可预览，不调用系统 Office：

| 类型 | 渲染方式 | 后端 |
|---|---|---|
| docx | docx-preview 原样排版（分页、表格、行内格式） | `library_preview_bytes` |
| pdf | pdfium 逐页渲染 PNG，翻页 + 缩放 | `library_preview_pdf_page`（复用科研模块） |
| xlsx / csv | openpyxl / csv 读表 → 前端表格，多 sheet 切换 | `library_preview_sheets` |
| pptx | python-pptx 读页 → 幻灯片卡片（标题 / 要点 / 备注） | `library_preview_slides` |
| md / 文本 / 代码 | Markdown 渲染或等宽预排版 | `library_preview_text` |
| 图片 | data URI 原图 | `library_preview_bytes` |

- 依赖按需安装到嵌入式 Python（`ensure_python_packages`）：openpyxl 首次用表格预览时安装，python-pptx 首次用 PPT 预览时安装，pdfium 走已有的文档解析依赖。
- 预览弹窗用 React Portal 挂到 `document.body`：页面里的动画 `transform` 会让 `position: fixed` 相对祖先定位（此前标题被顶出视口的根因）。
- 能力边界：pptx 是「文字卡片」预览，复杂版式/图表不按像素还原；旧版 `.xls` 不支持（请另存为 .xlsx）；实在需要原版式时仍可点「外部打开」。


## 11. 思考强度（Intensity rheostat）

- UI：模型菜单底部常驻滑块，**连续值 1.0–4.0（0.01 步进）**，可自由拖动，滑块与颜色实时跟手；
  轨道颜色按位置在「浅黄 → 琥珀 → 紫罗兰 → 深紫」之间连续插值，滑块圆环颜色同步变化。
  四个刻度「轻 / 标准 / 加强 / 极致」只是参考点（点击可直接跳到该档），不是唯一可选值。
  支持拖动、点击轨道任意位置、方向键（±0.1）、Home/End。
- 语义（不是装饰）：
  - ReAct 步数预算在 8（轻）到 24（极致）之间**线性映射**：`round(8 + (i-1) * 16/3)`（夹取 8–24），例如 2.5 → 16 步；
  - 系统提示追加「思考强度（x.x/4）」与对应纪律（按 <1.75 / <2.5 / <3.25 / 其余 分档）：轻=少工具直奔结论，极致=先方案与验收标准、交叉验证、可派子代理复核；
  - 选择存 `localStorage["mb.chat.intensity"]`，随每轮 `chat_ask(intensity)` 下发。
