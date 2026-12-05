/**
 * 工作区目录抽屉（右侧，VSCode 资源管理器风格）：
 * 按目录懒加载——展开哪个目录才请求哪层，因此不限制深度与文件数量。
 * 点击文本/图片文件在左侧预览；Word/PPT 等用系统程序打开。
 */
import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { openPath } from "@tauri-apps/plugin-opener";

import { workspaceTree, type WorkspaceNode } from "../../lib/workspace";
import { toErrorMessage } from "../../lib/updater";

interface Props {
  sessionId: string;
  workspacePath: string | null;
  workspaceName: string;
  onClose: () => void;
  onPreview: (path: string) => void;
}

const EXTERNAL_EXT = new Set([
  "doc", "docx", "ppt", "pptx", "xls", "xlsx", "pdf",
  "zip", "rar", "7z", "tar", "gz", "exe", "dll", "msi", "bin", "iso", "dmg",
  "mp4", "mov", "avi", "mkv", "mp3", "wav", "flac",
  "ttf", "otf", "woff", "woff2", "db", "sqlite", "sqlite3",
]);

/** 全部展开的护栏：目录数上限（防止误展开 node_modules 这种巨型目录）。 */
const EXPAND_ALL_DIR_CAP = 2000;

function extensionOf(name: string): string {
  const index = name.lastIndexOf(".");
  return index < 0 ? "" : name.slice(index + 1).toLowerCase();
}

function bytes(size: number): string {
  if (size < 1024) return size + " B";
  if (size < 1024 * 1024) return (size / 1024).toFixed(0) + " KB";
  return (size / 1024 / 1024).toFixed(1) + " MB";
}

function FileIcon(): React.JSX.Element {
  return (
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" aria-hidden="true">
      <path d="M4 2h5l3 3v9H4z" strokeLinejoin="round" />
      <path d="M9 2v3h3" strokeLinejoin="round" />
    </svg>
  );
}

function FolderIcon({ open }: { open: boolean }): React.JSX.Element {
  return (
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" aria-hidden="true">
      {open ? (
        <path d="M2 5V3.5h4l1.2 1.4H14L12.4 13H3.4L2 5z" strokeLinejoin="round" />
      ) : (
        <path d="M2 13V3.5h4l1.2 1.4H14V13H2z" strokeLinejoin="round" />
      )}
    </svg>
  );
}

interface RowProps {
  node: WorkspaceNode;
  depth: number;
  childrenOf: (path: string) => WorkspaceNode[];
  expanded: Set<string>;
  loading: Set<string>;
  toggle: (node: WorkspaceNode) => void;
  filter: string;
  onOpen: (node: WorkspaceNode) => void;
}

function matches(node: WorkspaceNode, visible: WorkspaceNode[], filter: string): boolean {
  if (filter === "") return true;
  const needle = filter.toLowerCase();
  if (node.path.toLowerCase().includes(needle)) return true;
  return visible.some((child) => matches(child, visible, filter));
}

function TreeRow({ node, depth, childrenOf, expanded, loading, toggle, filter, onOpen }: RowProps): React.JSX.Element | null {
  const isDir = node.kind === "dir";
  const open = isDir && (expanded.has(node.path) || filter !== "");
  const kids = childrenOf(node.path);
  if (!matches(node, kids, filter)) return null;
  return (
    <>
      <div
        className={isDir ? "ws-tree__row ws-tree__row--dir" : "ws-tree__row"}
        style={{ paddingLeft: 10 + depth * 14 }}
        onClick={() => (isDir ? toggle(node) : onOpen(node))}
        role="treeitem"
        aria-expanded={isDir ? open : undefined}
        title={node.path}
      >
        <span className={isDir ? "ws-tree__chevron" : "ws-tree__chevron is-leaf"}>
          {isDir ? (loading.has(node.path) ? "…" : open ? "▾" : "▸") : ""}
        </span>
        <span className={isDir ? "ws-tree__icon is-dir" : "ws-tree__icon"}>
          {isDir ? <FolderIcon open={open} /> : <FileIcon />}
        </span>
        <span className="ws-tree__name">{node.name}</span>
        {!isDir && <span className="ws-tree__size">{bytes(node.size)}</span>}
      </div>
      {open &&
        kids.map((child) => (
          <TreeRow
            key={child.path}
            node={child}
            depth={depth + 1}
            childrenOf={childrenOf}
            expanded={expanded}
            loading={loading}
            toggle={toggle}
            filter={filter}
            onOpen={onOpen}
          />
        ))}
    </>
  );
}

export default function WorkspaceTreeDrawer({
  sessionId,
  workspacePath,
  workspaceName,
  onClose,
  onPreview,
}: Props): React.JSX.Element {
  const [root, setRoot] = useState<WorkspaceNode | null>(null);
  const [children, setChildren] = useState<Map<string, WorkspaceNode[]>>(new Map());
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [loading, setLoading] = useState<Set<string>>(() => new Set());
  const [filter, setFilter] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  // 初始加载工作区根目录的一层。
  useEffect(() => {
    let cancelled = false;
    if (sessionId === "" && (workspacePath === null || workspacePath === "")) {
      setError("当前对话没有绑定工作区：先在顶栏选择项目文件夹。");
      return () => {
        cancelled = true;
      };
    }
    void workspaceTree({
      sessionId: sessionId === "" ? null : sessionId,
      path: workspacePath,
    }).then(
      (node) => {
        if (cancelled) return;
        setRoot(node);
        setChildren((prev) => new Map(prev).set(node.path, node.children));
      },
      (err) => {
        if (!cancelled) setError(toErrorMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [sessionId, workspacePath]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === "Escape" && !document.querySelector(".file-preview")) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  async function loadDir(node: WorkspaceNode): Promise<WorkspaceNode[]> {
    if (children.has(node.path)) return children.get(node.path) ?? [];
    setLoading((prev) => new Set(prev).add(node.path));
    try {
      const dir = await workspaceTree({ sessionId: sessionId === "" ? null : sessionId, path: node.path });
      setChildren((prev) => new Map(prev).set(node.path, dir.children));
      return dir.children;
    } catch (err) {
      setError(toErrorMessage(err));
      return [];
    } finally {
      setLoading((prev) => {
        const next = new Set(prev);
        next.delete(node.path);
        return next;
      });
    }
  }

  async function toggle(node: WorkspaceNode): Promise<void> {
    const isOpen = expanded.has(node.path);
    if (isOpen) {
      setExpanded((prev) => {
        const next = new Set(prev);
        next.delete(node.path);
        return next;
      });
      return;
    }
    await loadDir(node);
    setExpanded((prev) => new Set(prev).add(node.path));
  }

  /** 逐层展开已加载的目录，最多 EXPAND_ALL_DIR_CAP 个（防止展开 node_modules）。 */
  async function expandAll(): Promise<void> {
    if (root === null) return;
    setNotice("");
    const opened = new Set<string>();
    const queue: WorkspaceNode[] = [root];
    let directories = 0;
    while (queue.length > 0 && directories < EXPAND_ALL_DIR_CAP) {
      const current = queue.shift() as WorkspaceNode;
      const kids = current.path === root.path ? children.get(root.path) ?? [] : await loadDir(current);
      opened.add(current.path);
      for (const child of kids) {
        if (child.kind === "dir" && child.hasChildren) {
          directories += 1;
          if (directories <= EXPAND_ALL_DIR_CAP) queue.push(child);
        }
      }
    }
    setExpanded(opened);
    if (directories >= EXPAND_ALL_DIR_CAP) {
      setNotice("已展开 " + EXPAND_ALL_DIR_CAP + " 个目录（达到安全上限），其余目录可手动继续展开。");
    }
  }

  function openFile(node: WorkspaceNode): void {
    const ext = extensionOf(node.name);
    if (EXTERNAL_EXT.has(ext)) {
      setNotice("." + ext + " 不支持内嵌预览，已用系统程序打开");
      void openPath(node.path);
      return;
    }
    setNotice("");
    onPreview(node.path);
  }

  function childrenOf(path: string): WorkspaceNode[] {
    return children.get(path) ?? [];
  }

  const nodes = useMemo(() => (root === null ? [] : childrenOf(root.path)), [root, children]);

  return createPortal(
    <div className="ws-drawer-overlay" role="presentation" onClick={onClose}>
      <aside
        className="ws-drawer"
        role="dialog"
        aria-label="工作区目录"
        onClick={(event) => event.stopPropagation()}
      >
        <header className="ws-drawer__head">
          <div className="ws-drawer__title">
            <strong>{workspaceName}</strong>
            <span>目录结构 · 按需展开，不限层级</span>
          </div>
          <span className="ws-drawer__actions">
            <button type="button" className="ws-drawer__toggle-all" onClick={() => void expandAll()}>
              展开全部
            </button>
            <button
              type="button"
              className="ws-drawer__refresh"
              onClick={() => {
                setChildren(new Map());
                setExpanded(new Set());
                setRoot(null);
                setNotice("");
                void workspaceTree({
                  sessionId: sessionId === "" ? null : sessionId,
                  path: workspacePath,
                }).then((node) => {
                  setRoot(node);
                  setChildren(new Map([[node.path, node.children]]));
                });
              }}
              aria-label="刷新目录"
              title="刷新"
            >
              ⟳
            </button>
            <button type="button" className="ws-drawer__close" onClick={onClose} aria-label="关闭">
              ✕
            </button>
          </span>
        </header>
        <div className="ws-drawer__filter">
          <input
            value={filter}
            placeholder="筛选已展开的目录…"
            onChange={(event) => setFilter(event.target.value)}
            aria-label="筛选文件"
          />
        </div>
        {error !== "" ? (
          <p className="ws-drawer__empty">{error}</p>
        ) : root === null ? (
          <p className="ws-drawer__empty">正在读取目录…</p>
        ) : nodes.length === 0 ? (
          <p className="ws-drawer__empty">这个工作区是空的。</p>
        ) : (
          <div className="ws-tree" role="tree">
            {nodes.map((node) => (
              <TreeRow
                key={node.path}
                node={node}
                depth={0}
                childrenOf={childrenOf}
                expanded={expanded}
                loading={loading}
                toggle={(target) => void toggle(target)}
                filter={filter}
                onOpen={openFile}
              />
            ))}
          </div>
        )}
        <footer className="ws-drawer__foot">
          {notice !== "" ? notice : "点击文件在左侧预览；Word/PPT 等用系统程序打开"}
        </footer>
      </aside>
    </div>,
    document.body,
  );
}
