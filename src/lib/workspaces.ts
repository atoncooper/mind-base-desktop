/** Workspaces: project folders the user opened (Codex-style). */

import { invoke } from "@tauri-apps/api/core";

export interface WorkspaceRow {
  id: string;
  name: string;
  path: string;
  createdAt: number;
  lastOpenedAt: number;
}

export function listWorkspaces(): Promise<WorkspaceRow[]> {
  return invoke<WorkspaceRow[]>("workspace_list");
}

/** Open a folder as a workspace (validates it, bumps recency, returns the row). */
export function openWorkspace(path: string): Promise<WorkspaceRow> {
  return invoke<WorkspaceRow>("workspace_open", { path });
}

/** Forget a workspace from the list (files on disk are untouched). */
export function removeWorkspace(id: string): Promise<void> {
  return invoke<void>("workspace_remove", { id });
}
