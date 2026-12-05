/**
 * Minimal hash router: home (chat workspace) / knowledge / the two settings
 * groups.
 *
 * Routes:
 * - `#/`                     → home, the chat workspace (默认落点)
 * - `#/import`               → local file ingestion (文件入库)
 * - `#/skills`               → skill manager (store install + installed list)
 * - `#/files`                → the unified file library (all agent artifacts)
 * - `#/notes`                → notes two-pane workspace
 * - `#/mindmap`              → knowledge mind maps (library)
 * - `#/mindmap/:id`          → one mind map editor (full-bleed canvas)
 * - `#/settings/system`      → settings, 系统设置 tab
 * - `#/settings/api`         → settings, API 设置 tab
 * - `#/settings/remote`      → settings, 远程服务器（SSH 会话 / 交互终端） tab
 *
 * Anything unparsable degrades to home — a desktop app must never blank out
 * because of a stale hash.
 */

import { useEffect, useState } from "react";

export type SettingsTab = "system" | "api" | "agent" | "remote";

export type Route =
  | { view: "home" }
  | { view: "notes" }
  | { view: "mindmap" }
  | { view: "mindmap-edit"; mapId: string }
  | { view: "files" }
  | { view: "import" }
  | { view: "skills" }
  | { view: "research" }
  | { view: "settings"; tab: SettingsTab };

export const HOME_HASH = "#/";
export const NOTES_HASH = "#/notes";
export const MINDMAP_HASH = "#/mindmap";
export const FILES_HASH = "#/files";
export const IMPORT_HASH = "#/import";
export const SKILLS_HASH = "#/skills";
export const RESEARCH_HASH = "#/research";
export const SETTINGS_SYSTEM_HASH = "#/settings/system";
export const SETTINGS_API_HASH = "#/settings/api";
export const SETTINGS_AGENT_HASH = "#/settings/agent";
export const SETTINGS_REMOTE_HASH = "#/settings/remote";

/** Hash of one mind map's editor page. */
export function mindMapHash(id: string): string {
  return `#/mindmap/${encodeURIComponent(id)}`;
}

/** Parse the current location hash into a [`Route`]. */
export function parseHash(): Route {
  const match = /^#\/settings\/(system|api|agent|remote)\/?$/.exec(window.location.hash);
  if (match !== null) {
    return { view: "settings", tab: match[1] as SettingsTab };
  }
  if (/^#\/notes\/?$/.test(window.location.hash)) {
    return { view: "notes" };
  }
  const mindMapMatch = /^#\/mindmap\/([^/]+)\/?$/.exec(window.location.hash);
  if (mindMapMatch !== null) {
    return { view: "mindmap-edit", mapId: decodeURIComponent(mindMapMatch[1]) };
  }
  if (/^#\/mindmap\/?$/.test(window.location.hash)) {
    return { view: "mindmap" };
  }
  if (/^#\/files\/?$/.test(window.location.hash)) {
    return { view: "files" };
  }
  if (/^#\/import\/?$/.test(window.location.hash)) {
    return { view: "import" };
  }
  if (/^#\/skills\/?$/.test(window.location.hash)) {
    return { view: "skills" };
  }
  if (/^#\/research\/?$/.test(window.location.hash)) {
    return { view: "research" };
  }
  return { view: "home" };
}

/** Subscribe to hash changes; returns the current route. */
export function useHashRoute(): Route {
  const [route, setRoute] = useState<Route>(parseHash);

  useEffect(() => {
    const onHashChange = (): void => setRoute(parseHash());
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  return route;
}

/** Navigate by setting the location hash. */
export function navigate(hash: string): void {
  window.location.hash = hash;
}

/**
 * A cross-view jump requested by the command palette. Views with internal
 * selection state (chat / notes) receive it as a prop and consume it via
 * `onPendingConsumed` — plain navigation alone cannot select an item inside
 * an already-mounted view.
 */
export type PendingJump =
  | { kind: "open-session"; id: string }
  | { kind: "new-session" }
  | { kind: "open-note"; id: string }
  | { kind: "new-note" }
  | { kind: "draft"; text: string }
  | { kind: "view"; hash: string };
