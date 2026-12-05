/**
 * 会话历史侧栏（参考 frontendv2 的新建策略）：
 *
 * - 顶部「开启新对话」是分裂按钮：主体直接开普通对话，右侧箭头弹出类型菜单
 *   （普通对话 / 工作区 / 科研项目）；
 * - 菜单里可以「选择文件夹…」新开工作区，也可以从列表里移除（不删文件）；
 * - 下面是会话搜索框 + 按日期分组的会话列表（今天 / 昨天 / 上周 / 更早）；
 * - 收起态仍是 64px 窄脊：折叠 / 新建 / 工作区 / 会话圆点。
 */

import { useEffect, useRef, useState } from "react";
import { confirmDelete } from "../../lib/confirm";

/** Sidebar session shape (subset of lib/chat ChatSessionRow). */
export interface SidebarSession {
  chatSessionId: string;
  title: string;
  updatedAt: number;
  /** Bound project folder (empty = 普通对话). */
  workspaceDir?: string;
  /** 绑定的科研项目 id（空 = 非科研对话）。 */
  researchProjectId?: string;
}

export interface WorkspaceItem {
  id: string;
  name: string;
  path: string;
}

export interface ResearchItem {
  id: string;
  title: string;
}

/** 工作区路径的最后一段（会话行上的小标签）。 */
function workspaceLeaf(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length === 0 ? path : parts[parts.length - 1];
}

/** Epoch seconds → 相对时间标签。 */
function relativeTime(epochSecs: number): string {
  const deltaMs = Date.now() - epochSecs * 1000;
  const minutes = Math.floor(deltaMs / 60000);
  if (minutes < 1) return "刚刚";
  if (minutes < 60) return minutes + " 分钟前";
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return hours + " 小时前";
  const days = Math.floor(hours / 24);
  if (days < 7) return days + " 天前";
  return new Date(epochSecs * 1000).toLocaleDateString("zh-CN", { month: "short", day: "numeric" });
}

/** 会话类别：科研项目 / 工作区 / 普通对话。 */
type SessionKind = "research" | "workspace" | "plain";

const KIND_META: Record<SessionKind, { label: string; glyph: string }> = {
  research: { label: "科研项目", glyph: "⚗" },
  workspace: { label: "工作区", glyph: "▸" },
  plain: { label: "普通对话", glyph: "·" },
};

function kindOf(session: SidebarSession): SessionKind {
  if ((session.researchProjectId ?? "") !== "") return "research";
  if ((session.workspaceDir ?? "") !== "") return "workspace";
  return "plain";
}

function PanelIcon({ folded }: { folded: boolean }): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
      <rect x="4" y="5" width="16" height="14" rx="2" />
      <path d="M9.5 5v14" />
      {folded && <path d="m15 10-2 2 2 2" strokeLinecap="round" strokeLinejoin="round" />}
    </svg>
  );
}

function PlusIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
      <path d="M12 5v14" strokeLinecap="round" />
      <path d="M5 12h14" strokeLinecap="round" />
    </svg>
  );
}

function ChevronIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
      <path d="m6 9 6 6 6-6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function SearchIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
      <circle cx="11" cy="11" r="6.4" />
      <path d="m16 16 4 4" strokeLinecap="round" />
    </svg>
  );
}

function FolderGlyphSmall(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
      <path d="M3 7.5A2.5 2.5 0 0 1 5.5 5h3.2l2 2.2h7.8A2.5 2.5 0 0 1 21 9.7v7.8A2.5 2.5 0 0 1 18.5 20h-13A2.5 2.5 0 0 1 3 17.5z" />
    </svg>
  );
}
interface SessionSidebarProps {
  sessions: SidebarSession[];
  workspaces: WorkspaceItem[];
  researchProjects: ResearchItem[];
  currentWorkspace: string | null;
  onSelectWorkspace: (path: string | null) => void;
  onOpenWorkspaceFolder: () => void;
  onForgetWorkspace: (id: string) => void;
  onToggleWorkspaceMenu: () => void;
  onCreateWithResearch: (projectId: string) => void;
  activeId: string | null;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  onSelect: (sessionId: string) => void;
  onCreate: () => void;
  onRename: (sessionId: string, title: string) => void;
  onDelete: (sessionId: string) => void;
  onSummarize: (sessionId: string) => void;
}

function SessionSidebar({
  sessions,
  workspaces,
  researchProjects,
  currentWorkspace,
  onSelectWorkspace,
  onOpenWorkspaceFolder,
  onForgetWorkspace,
  onToggleWorkspaceMenu,
  onCreateWithResearch,
  activeId,
  collapsed,
  onToggleCollapsed,
  onSelect,
  onCreate,
  onRename,
  onDelete,
  onSummarize,
}: SessionSidebarProps): React.JSX.Element {
  const [editingId, setEditingId] = useState("");
  const [draftTitle, setDraftTitle] = useState("");
  const [query, setQuery] = useState("");
  const [menuOpen, setMenuOpen] = useState(false);
  const [folded, setFolded] = useState<Record<string, boolean>>(() => {
    try {
      const raw = window.localStorage.getItem("mb.chat.sidebar-folded");
      return raw === null ? {} : (JSON.parse(raw) as Record<string, boolean>);
    } catch {
      return {};
    }
  });
  const menuRef = useRef<HTMLDivElement>(null);

  function toggleFold(kind: string): void {
    setFolded((prev) => {
      const next = { ...prev, [kind]: !prev[kind] };
      try {
        window.localStorage.setItem("mb.chat.sidebar-folded", JSON.stringify(next));
      } catch {
        // 隐私模式下写不进去也不影响本次交互。
      }
      return next;
    });
  }

  useEffect(() => {
    if (!menuOpen) return;
    function onPointerDown(event: MouseEvent): void {
      if (menuRef.current !== null && !menuRef.current.contains(event.target as Node)) {
        setMenuOpen(false);
      }
    }
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [menuOpen]);

  function startRename(session: SidebarSession): void {
    setEditingId(session.chatSessionId);
    setDraftTitle(session.title);
  }

  function commitRename(): void {
    const trimmed = draftTitle.trim();
    const current = sessions.find((item) => item.chatSessionId === editingId);
    if (editingId !== "" && trimmed !== "" && trimmed !== current?.title) {
      onRename(editingId, trimmed);
    }
    setEditingId("");
  }

  const normalized = query.trim().toLowerCase();
  const visible = normalized === ""
    ? sessions
    : sessions.filter((session) => session.title.toLowerCase().includes(normalized));
  const sections = (["research", "workspace", "plain"] as SessionKind[])
    .map((kind) => ({
      kind,
      items: visible.filter((session) => kindOf(session) === kind),
    }))
    .filter((section) => section.items.length > 0);
  const searching = normalized !== "";

  function pick(action: () => void): void {
    setMenuOpen(false);
    action();
  }
  return (
    <aside className={collapsed ? "chat-sidebar chat-sidebar--collapsed" : "chat-sidebar"}>
      {/* 收起态：窄脊 */}
      <div className="chat-sidebar__spine" aria-hidden={!collapsed}>
        <button type="button" className="icon-button spine-btn" aria-label="展开历史" title="展开历史 (Ctrl+B)" tabIndex={collapsed ? 0 : -1} onClick={onToggleCollapsed}>
          <PanelIcon folded={false} />
        </button>
        <button type="button" className="icon-button spine-btn" aria-label="新建对话" title="新建对话" tabIndex={collapsed ? 0 : -1} onClick={onCreate}>
          <PlusIcon />
        </button>
        <button type="button" className={currentWorkspace === null ? "icon-button spine-btn" : "icon-button spine-btn is-active"} aria-label="工作区" title={currentWorkspace === null ? "选择工作区" : currentWorkspace} tabIndex={collapsed ? 0 : -1} onClick={onToggleWorkspaceMenu}>
          <FolderGlyphSmall />
        </button>
        <span className="spine-divider" aria-hidden="true" />
        <ul className="spine-list">
          {sessions.map((session) => {
            const active = session.chatSessionId === activeId;
            return (
              <li key={session.chatSessionId}>
                <button type="button" className={active ? "spine-item spine-item--active" : "spine-item"} title={session.title} tabIndex={collapsed ? 0 : -1} onClick={() => onSelect(session.chatSessionId)}>
                  <span className="spine-item__glyph" aria-hidden="true" />
                </button>
              </li>
            );
          })}
        </ul>
      </div>

      {/* 展开态 */}
      <div className="chat-sidebar__body" aria-hidden={collapsed}>
        <div className="chat-sidebar__top">
          <button type="button" className="icon-button" aria-label="折叠历史" title="折叠历史 (Ctrl+B)" tabIndex={collapsed ? -1 : 0} onClick={onToggleCollapsed}>
            <PanelIcon folded />
          </button>
        </div>

        <div className="newchat" ref={menuRef}>
          <div className="newchat__row">
            <button type="button" className="newchat__main" tabIndex={collapsed ? -1 : 0} onClick={onCreate}>
              <PlusIcon />
              <span>开启新对话</span>
            </button>
            <button type="button" className={menuOpen ? "newchat__chevron is-open" : "newchat__chevron"} aria-haspopup="menu" aria-expanded={menuOpen} aria-label="选择新对话类型" tabIndex={collapsed ? -1 : 0} onClick={() => setMenuOpen((open) => !open)}>
              <ChevronIcon />
            </button>
          </div>

          {menuOpen && (
            <div className="newchat__menu" role="menu" aria-label="新建对话选项">
              <div className="newchat__label">选择对话类型</div>
              <button type="button" role="menuitem" className="newchat__item" onClick={() => pick(onCreate)}>
                <span className="newchat__dot" aria-hidden="true" />
                普通对话
              </button>

              <div className="newchat__label">工作区</div>
              <div className="newchat__scroll">
                {workspaces.length === 0 && <p className="newchat__empty">还没有打开的文件夹</p>}
                {workspaces.map((workspace) => (
                  <button key={workspace.id} type="button" role="menuitem" className="newchat__item" title={workspace.path} onClick={() => pick(() => onSelectWorkspace(workspace.path))}>
                    <span className="newchat__folder" aria-hidden="true">▸</span>
                    <span className="newchat__ellipsis">{workspace.name}</span>
                    <span className="newchat__forget" title="从列表移除（不删除文件）" onClick={(event) => { event.stopPropagation(); onForgetWorkspace(workspace.id); }}>×</span>
                  </button>
                ))}
                <button type="button" role="menuitem" className="newchat__item newchat__item--action" onClick={() => pick(onOpenWorkspaceFolder)}>
                  + 选择文件夹…
                </button>
              </div>

              {researchProjects.length > 0 && (
                <>
                  <div className="newchat__label">科研项目</div>
                  <div className="newchat__scroll">
                    {researchProjects.map((project) => (
                      <button key={project.id} type="button" role="menuitem" className="newchat__item" onClick={() => pick(() => onCreateWithResearch(project.id))}>
                        <span className="newchat__flask" aria-hidden="true">⚗</span>
                        <span className="newchat__ellipsis">{project.title}</span>
                      </button>
                    ))}
                  </div>
                </>
              )}
            </div>
          )}
        </div>

        <div className="session-search">
          <span className="session-search__icon" aria-hidden="true"><SearchIcon /></span>
          <input type="search" className="session-search__input" placeholder="搜索会话" value={query} aria-label="搜索会话" tabIndex={collapsed ? -1 : 0} onChange={(event) => setQuery(event.target.value)} />
        </div>

        <div className="session-groups">
          {sections.length === 0 ? (
            <p className="chat-sidebar__empty">{searching ? "无匹配会话" : "开始你的第一段对话"}</p>
          ) : (
            sections.map((section) => {
              const meta = KIND_META[section.kind];
              const isFolded = !searching && folded[section.kind] === true;
              return (
                <section key={section.kind} className="session-group">
                  <button
                    type="button"
                    className={isFolded ? "session-group__head is-folded" : "session-group__head"}
                    aria-expanded={!isFolded}
                    onClick={() => toggleFold(section.kind)}
                  >
                    <span className="session-group__chevron" aria-hidden="true">▾</span>
                    <span className="session-group__glyph" aria-hidden="true">{meta.glyph}</span>
                    <span className="session-group__label">{meta.label}</span>
                    <span className="session-group__count">{section.items.length}</span>
                  </button>
                  {!isFolded && (
                    <ul className="session-list mode-in">
                      {section.items.map((session) => {
                        const active = session.chatSessionId === activeId;
                        const editing = session.chatSessionId === editingId;
                        const projectTitle =
                          session.researchProjectId === undefined
                            ? ""
                            : (researchProjects.find((item) => item.id === session.researchProjectId)?.title ?? "");
                        return (
                          <li key={session.chatSessionId} className={active ? "session-item session-item--active" : "session-item"}>
                            {editing ? (
                              <input
                                type="text"
                                className="cfg-input session-item__input"
                                value={draftTitle}
                                autoFocus
                                onChange={(event) => setDraftTitle(event.target.value)}
                                onKeyDown={(event) => {
                                  if (event.key === "Enter") commitRename();
                                  if (event.key === "Escape") setEditingId("");
                                }}
                                onBlur={commitRename}
                              />
                            ) : (
                              <>
                                <button
                                  type="button"
                                  className="session-item__body"
                                  title={session.title}
                                  tabIndex={collapsed ? -1 : 0}
                                  onClick={() => onSelect(session.chatSessionId)}
                                >
                                  <span className="session-item__title">{session.title}</span>
                                  <span className="session-item__time">
                                    {session.researchProjectId !== undefined && session.researchProjectId !== "" && (
                                      <span className="session-item__tag" title={projectTitle || session.researchProjectId}>
                                        {projectTitle !== "" ? projectTitle : "科研"}
                                      </span>
                                    )}
                                    {(session.researchProjectId ?? "") === "" && (session.workspaceDir ?? "") !== "" && (
                                      <span className="session-item__ws" title={session.workspaceDir}>
                                        {workspaceLeaf(session.workspaceDir ?? "")}
                                      </span>
                                    )}
                                    {relativeTime(session.updatedAt)}
                                  </span>
                                </button>
                                <span className="session-item__actions">
                                  <button
                                    type="button"
                                    className="icon-button"
                                    aria-label="总结会话"
                                    title="生成会话总结（可保存为笔记）"
                                    tabIndex={collapsed ? -1 : 0}
                                    onClick={() => onSummarize(session.chatSessionId)}
                                  >
                                    ≡
                                  </button>
                                  <button
                                    type="button"
                                    className="icon-button"
                                    aria-label="重命名"
                                    tabIndex={collapsed ? -1 : 0}
                                    onClick={() => startRename(session)}
                                  >
                                    ✎
                                  </button>
                                  <button
                                    type="button"
                                    className="icon-button"
                                    aria-label="删除会话"
                                    tabIndex={collapsed ? -1 : 0}
                                    onClick={() => {
                                      void confirmDelete(
                                        "删除会话「" + session.title + "」及其全部消息？",
                                        "删除会话",
                                      ).then((confirmed) => {
                                        if (confirmed) onDelete(session.chatSessionId);
                                      });
                                    }}
                                  >
                                    ✕
                                  </button>
                                </span>
                              </>
                            )}
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </section>
              );
            })
          )}
        </div>
      </div>
    </aside>
  );
}

export default SessionSidebar;
