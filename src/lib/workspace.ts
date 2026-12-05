/** 工作区目录树（右侧抽屉）：按目录懒加载，一次只取一层。 */
import { invoke } from "@tauri-apps/api/core";

export interface WorkspaceNode {
  name: string;
  /** 绝对路径；展开该目录时直接把它传回 workspace_tree。 */
  path: string;
  kind: "dir" | "file";
  size: number;
  hasChildren: boolean;
  children: WorkspaceNode[];
}

/** 列出某目录的一层内容；都不传时取当前会话绑定的工作区根。 */
export function workspaceTree(options: {
  sessionId?: string | null;
  /** 要展开的目录绝对路径。 */
  path?: string | null;
}): Promise<WorkspaceNode> {
  return invoke<WorkspaceNode>("workspace_tree", {
    sessionId: options.sessionId ?? null,
    path: options.path ?? null,
  });
}

export interface WorkspaceFilePreview {
  name: string;
  path: string;
  size: number;
  /** text | image | binary | too_large */
  kind: "text" | "image" | "binary" | "too_large";
  content: string;
  language: string;
  truncated: boolean;
}

export function workspaceReadFile(path: string, sessionId?: string | null): Promise<WorkspaceFilePreview> {
  return invoke<WorkspaceFilePreview>("workspace_read_file", {
    path,
    sessionId: sessionId ?? null,
  });
}
