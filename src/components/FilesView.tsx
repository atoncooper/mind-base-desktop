/**
 * 文件库：所有 agent 产出的文件都在这里（后端递归扫描 <data>/exports）。
 *
 * 布局：标题 + 统计 → 搜索/排序/类型筛选 → 表格（名称 / 类型 / 大小 / 修改时间 / 操作）。
 * 点击任意一行在应用内预览（docx / pptx / pdf / xlsx / 文本 / 图片），不调系统 Office。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { openPath, revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  KIND_LABELS,
  countByKind,
  deleteLibraryFile,
  formatBytes,
  formatModified,
  kindBadge,
  listLibrary,
  resolveLibraryPath,
  type LibraryEntry,
} from "../lib/library";
import { useToast } from "../lib/toast";
import { toErrorMessage } from "../lib/updater";
import FilePreview from "./files/FilePreview";
import { confirmDeleteWithDetail } from "../lib/confirm";

const FILTER_ORDER = ["all", "doc", "slide", "sheet", "markdown", "pdf", "image", "data", "code", "other"];
const KIND_NAMES: Record<string, string> = {
  doc: "Word",
  slide: "演示",
  sheet: "表格",
  markdown: "Markdown",
  pdf: "PDF",
  image: "图片",
  data: "数据",
  code: "代码",
  archive: "压缩包",
  other: "其它",
};

type SortKey = "updated" | "name" | "size";

const SORTS: { key: SortKey; label: string }[] = [
  { key: "updated", label: "最近修改" },
  { key: "name", label: "名称" },
  { key: "size", label: "大小" },
];

function dirOf(entry: LibraryEntry): string {
  const slash = entry.relPath.lastIndexOf("/");
  return slash < 0 ? "" : entry.relPath.slice(0, slash);
}

function FilesView(): React.JSX.Element {
  const toast = useToast();
  const [entries, setEntries] = useState<LibraryEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState<string>("all");
  const [sort, setSort] = useState<SortKey>("updated");
  const [preview, setPreview] = useState<LibraryEntry | null>(null);

  const refresh = useCallback(async (): Promise<void> => {
    setLoading(true);
    setError("");
    try {
      setEntries(await listLibrary());
    } catch (err) {
      setError(toErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const counts = useMemo(() => countByKind(entries), [entries]);
  const totalBytes = useMemo(
    () => entries.reduce((sum, entry) => sum + entry.sizeBytes, 0),
    [entries],
  );

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const filtered = entries.filter((entry) => {
      if (kind !== "all" && entry.kind !== kind) return false;
      if (needle === "") return true;
      return (
        entry.name.toLowerCase().includes(needle) ||
        entry.relPath.toLowerCase().includes(needle)
      );
    });
    const sorted = [...filtered];
    sorted.sort((a, b) => {
      if (sort === "name") return a.name.localeCompare(b.name, "zh-Hans-CN");
      if (sort === "size") return b.sizeBytes - a.sizeBytes;
      return b.modifiedAt - a.modifiedAt;
    });
    return sorted;
  }, [entries, kind, query, sort]);

  async function openExternal(entry: LibraryEntry): Promise<void> {
    try {
      const path = await resolveLibraryPath(entry.path);
      await openPath(path);
    } catch (err) {
      toast.error(toErrorMessage(err), { title: "打开失败", duration: 3000 });
    }
  }

  async function reveal(entry: LibraryEntry): Promise<void> {
    try {
      const path = await resolveLibraryPath(entry.path);
      await revealItemInDir(path);
    } catch (err) {
      toast.error(toErrorMessage(err), { title: "定位失败", duration: 3000 });
    }
  }

  async function remove(entry: LibraryEntry): Promise<void> {
    const confirmed = await confirmDeleteWithDetail(
      "删除后无法恢复，文件将从文件库中移除。",
      entry.relPath,
      "删除文件",
    );
    if (!confirmed) return;
    try {
      await deleteLibraryFile(entry.path);
      setEntries((prev) => prev.filter((item) => item.path !== entry.path));
      toast.success("已删除", { duration: 2000 });
    } catch (err) {
      toast.error(toErrorMessage(err), { title: "删除失败", duration: 4000 });
    }
  }

  return (
    <div className="files-view">
      <header className="files-head">
        <div className="files-head__text">
          <p className="files-head__sub">
            {entries.length} 个文件 · {formatBytes(totalBytes)}
            {entries.length > 0 && entries[0].modifiedAt > 0
              ? " · 最近更新 " + formatModified(entries[0].modifiedAt)
              : ""}
          </p>
        </div>
        <div className="files-head__actions">
          <button type="button" className="button" onClick={() => void refresh()} disabled={loading}>
            {loading ? "刷新中…" : "刷新"}
          </button>
        </div>
      </header>

      <div className="files-toolbar">
        <div className="files-search">
          <span className="files-search__icon" aria-hidden="true">⌕</span>
          <input
            className="files-search__input"
            type="search"
            placeholder="搜索文件名或目录…"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            aria-label="搜索文件"
          />
        </div>
        <label className="files-sort">
          <span>排序</span>
          <select value={sort} onChange={(event) => setSort(event.target.value as SortKey)}>
            {SORTS.map((item) => (
              <option key={item.key} value={item.key}>
                {item.label}
              </option>
            ))}
          </select>
        </label>
        <div className="files-chips" role="tablist" aria-label="按类型筛选">
          {FILTER_ORDER.filter((key) => key === "all" || (counts[key] ?? 0) > 0).map((key) => (
            <button
              key={key}
              type="button"
              role="tab"
              aria-selected={kind === key}
              className={kind === key ? "chip chip--on" : "chip"}
              onClick={() => setKind(key)}
            >
              {KIND_LABELS[key] ?? key}
              <span className="chip__count">{counts[key] ?? 0}</span>
            </button>
          ))}
        </div>
      </div>

      {error !== "" && <p className="files-error">{error}</p>}

      {loading && entries.length === 0 ? (
        <p className="files-empty">正在读取文件库…</p>
      ) : visible.length === 0 ? (
        <div className="files-empty files-empty--card">
          <span className="files-empty__icon" aria-hidden="true">▤</span>
          <p className="files-empty__title">
            {entries.length === 0 ? "文件库还是空的" : "没有匹配的文件"}
          </p>
          <p className="files-empty__hint">
            {entries.length === 0
              ? "在对话里让核心 Agent 做一份简历、PPT 或表格，成品会自动出现在这里。"
              : "换个关键词，或切回「全部」看看。"}
          </p>
        </div>
      ) : (
        <div className="files-content">
          <div className="files-table" role="table" aria-label="文件列表">
            <div className="files-table__head" role="row">
              <span role="columnheader">名称</span>
              <span role="columnheader">类型</span>
              <span role="columnheader">大小</span>
              <span role="columnheader">修改时间</span>
              <span role="columnheader" className="files-table__actions-head">操作</span>
            </div>
            <div className="files-table__body">
              {visible.map((entry) => {
                const dir = dirOf(entry);
                return (
                  <div
                    key={entry.path}
                    className="files-row"
                    role="row"
                    tabIndex={0}
                    onClick={() => setPreview(entry)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        setPreview(entry);
                      }
                    }}
                    title={"预览 " + entry.relPath}
                  >
                    <div className="files-row__name" role="cell">
                      <span className={"files-icon files-icon--" + entry.kind}>{kindBadge(entry.kind)}</span>
                      <span className="files-row__text">
                        <span className="files-row__title">{entry.name}</span>
                        <span className="files-row__dir">{dir !== "" ? dir + "/" : " "}</span>
                      </span>
                    </div>
                    <span className="files-row__kind" role="cell">{KIND_NAMES[entry.kind] ?? entry.kind}</span>
                    <span className="files-row__size" role="cell">{formatBytes(entry.sizeBytes)}</span>
                    <span className="files-row__time" role="cell">{formatModified(entry.modifiedAt)}</span>
                    <span className="files-row__actions" role="cell">
                      <button
                        type="button"
                        className="files-action"
                        title="预览"
                        aria-label="预览"
                        onClick={(event) => { event.stopPropagation(); setPreview(entry); }}
                      >
                        ◉
                      </button>
                      <button
                        type="button"
                        className="files-action"
                        title="用系统应用打开"
                        aria-label="外部打开"
                        onClick={(event) => { event.stopPropagation(); void openExternal(entry); }}
                      >
                        ↗
                      </button>
                      <button
                        type="button"
                        className="files-action"
                        title="在文件夹中定位"
                        aria-label="定位"
                        onClick={(event) => { event.stopPropagation(); void reveal(entry); }}
                      >
                        ⌖
                      </button>
                      <button
                        type="button"
                        className="files-action files-action--danger"
                        title="删除"
                        aria-label="删除"
                        onClick={(event) => { event.stopPropagation(); void remove(entry); }}
                      >
                        ✕
                      </button>
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      )}

      {preview !== null && <FilePreview entry={preview} onClose={() => setPreview(null)} />}
    </div>
  );
}

export default FilesView;
