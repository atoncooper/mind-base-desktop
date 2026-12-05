/**
 * 右侧代码查看器：显示某个文件在「会话基线 → 当前」之间的改动。
 *
 * - 双栏（旧 / 新）对齐展示，带行号、增删底色；
 * - 用 Prism 做语法高亮（按行高亮，跨行结构会有少量降级）；
 * - Esc 或点遮罩关闭。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import Prism from "prismjs";
import "prismjs/components/prism-rust";
import "prismjs/components/prism-typescript";
import "prismjs/components/prism-javascript";
import "prismjs/components/prism-json";
import "prismjs/components/prism-css";
import "prismjs/components/prism-markdown";
import "prismjs/components/prism-python";
import "prismjs/components/prism-markup";
import "prismjs/components/prism-toml";
import { toErrorMessage } from "../../lib/updater";
import { workspaceFileDiff, type WorkspaceFileDiff } from "../../lib/chat";

interface Props {
  workspace: string;
  sessionId: string | undefined;
  file: string;
  onClose: () => void;
  /** 抽屉内算出的增删数回传，用来同步卡片上的数字。 */
  onStats?: (file: string, added: number, removed: number) => void;
}

interface Row {
  leftNo: number | null;
  left: string | null;
  rightNo: number | null;
  right: string | null;
  kind: "same" | "del" | "add" | "change";
}

const LANG_BY_EXT: Record<string, string> = {
  rs: "rust",
  ts: "typescript",
  tsx: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  json: "json",
  css: "css",
  scss: "css",
  md: "markdown",
  markdown: "markdown",
  py: "python",
  html: "markup",
  xml: "markup",
  svg: "markup",
  toml: "toml",
};

function languageOf(file: string): string {
  const ext = file.split(".").pop()?.toLowerCase() ?? "";
  return LANG_BY_EXT[ext] ?? "markup";
}

function escapeHtml(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function highlightLine(line: string, lang: string): string {
  if (line === "") return "&nbsp;";
  try {
    const grammar = Prism.languages[lang];
    if (grammar === undefined) return escapeHtml(line);
    return Prism.highlight(line, grammar, lang);
  } catch {
    return escapeHtml(line);
  }
}

/** 行级 LCS diff：先剪掉公共前后缀，中间部分做 DP（上限 1200 行）。 */
function buildRows(oldText: string, newText: string): Row[] {
  // 统一换行：工作树 CRLF、git blob LF 时不至于把每一行都判成改动。
  const a = oldText.replace(/\r\n/g, "\n").split("\n");
  const b = newText.replace(/\r\n/g, "\n").split("\n");
  if (a.length > 0 && a[a.length - 1] === "") a.pop();
  if (b.length > 0 && b[b.length - 1] === "") b.pop();

  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start += 1;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA -= 1;
    endB -= 1;
  }

  const midA = a.slice(start, endA);
  const midB = b.slice(start, endB);
  const rows: Row[] = [];
  for (let i = 0; i < start; i += 1) {
    rows.push({ leftNo: i + 1, left: a[i], rightNo: i + 1, right: b[i], kind: "same" });
  }

  if (midA.length === 0 && midB.length === 0) {
    // 只有公共部分
  } else if (midA.length > 1200 || midB.length > 1200) {
    // 过大文件：退化为整体替换
    midA.forEach((line, i) => rows.push({ leftNo: start + i + 1, left: line, rightNo: null, right: null, kind: "del" }));
    midB.forEach((line, i) => rows.push({ leftNo: null, left: null, rightNo: start + i + 1, right: line, kind: "add" }));
  } else {
    const n = midA.length;
    const m = midB.length;
    const dp: Uint16Array[] = [];
    for (let i = 0; i <= n; i += 1) dp.push(new Uint16Array(m + 1));
    for (let i = n - 1; i >= 0; i -= 1) {
      for (let j = m - 1; j >= 0; j -= 1) {
        dp[i][j] = midA[i] === midB[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    let pendingDel: number[] = [];
    let pendingAdd: number[] = [];
    const flush = (): void => {
      const count = Math.max(pendingDel.length, pendingAdd.length);
      for (let k = 0; k < count; k += 1) {
        const li = pendingDel[k];
        const rj = pendingAdd[k];
        rows.push({
          leftNo: li === undefined ? null : start + li + 1,
          left: li === undefined ? null : midA[li],
          rightNo: rj === undefined ? null : start + rj + 1,
          right: rj === undefined ? null : midB[rj],
          kind: li !== undefined && rj !== undefined ? "change" : li !== undefined ? "del" : "add",
        });
      }
      pendingDel = [];
      pendingAdd = [];
    };
    while (i < n && j < m) {
      if (midA[i] === midB[j]) {
        flush();
        rows.push({ leftNo: start + i + 1, left: midA[i], rightNo: start + j + 1, right: midB[j], kind: "same" });
        i += 1;
        j += 1;
      } else if (dp[i + 1][j] >= dp[i][j + 1]) {
        pendingDel.push(i);
        i += 1;
      } else {
        pendingAdd.push(j);
        j += 1;
      }
    }
    while (i < n) { pendingDel.push(i); i += 1; }
    while (j < m) { pendingAdd.push(j); j += 1; }
    flush();
  }

  for (let k = 0; k < a.length - endA; k += 1) {
    rows.push({
      leftNo: endA + k + 1,
      left: a[endA + k],
      rightNo: endB + k + 1,
      right: b[endB + k],
      kind: "same",
    });
  }
  return rows;
}

export default function FileDiffDrawer({ workspace, sessionId, file, onClose, onStats }: Props): React.JSX.Element {
  const [diff, setDiff] = useState<WorkspaceFileDiff | null>(null);
  const [error, setError] = useState("");
  const closeRef = useRef<HTMLButtonElement | null>(null);
  // 抽屉宽度（可拖拽左边缘调整）与全屏状态。
  const [width, setWidth] = useState<number>(() => {
    const raw = Number(window.localStorage.getItem("mb.diff.width"));
    return Number.isFinite(raw) && raw >= 420 ? raw : 760;
  });
  const [full, setFull] = useState(false);
  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null);

  function startResize(event: React.PointerEvent<HTMLDivElement>): void {
    if (full) return;
    event.preventDefault();
    dragRef.current = { startX: event.clientX, startWidth: width };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function resize(event: React.PointerEvent<HTMLDivElement>): void {
    const drag = dragRef.current;
    if (drag === null) return;
    const next = Math.min(window.innerWidth - 60, Math.max(420, drag.startWidth + (drag.startX - event.clientX)));
    setWidth(next);
  }

  function endResize(event: React.PointerEvent<HTMLDivElement>): void {
    if (dragRef.current === null) return;
    dragRef.current = null;
    event.currentTarget.releasePointerCapture(event.pointerId);
    try {
      window.localStorage.setItem("mb.diff.width", String(Math.round(width)));
    } catch {
      // 隐私模式下忽略
    }
  }

  useEffect(() => {
    let cancelled = false;
    setDiff(null);
    setError("");
    void workspaceFileDiff(workspace, sessionId, file).then(
      (result) => {
        if (!cancelled) setDiff(result);
      },
      (err) => {
        if (!cancelled) setError(toErrorMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [workspace, sessionId, file]);

  useEffect(() => {
    function onKey(event: KeyboardEvent): void {
      if (event.key === "Escape") onClose();
    }
    window.addEventListener("keydown", onKey);
    closeRef.current?.focus();
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const lang = languageOf(file);
  const rows = useMemo(() => (diff === null ? [] : buildRows(diff.old, diff.new)), [diff]);
  const stats = useMemo(() => {
    let added = 0;
    let removed = 0;
    for (const row of rows) {
      if (row.kind === "add" || row.kind === "change") added += 1;
      if (row.kind === "del" || row.kind === "change") removed += 1;
    }
    return { added, removed };
  }, [rows]);

  useEffect(() => {
    if (onStats !== undefined && rows.length > 0) {
      onStats(file, stats.added, stats.removed);
    }
    // 只在行集变化时回传，避免父组件重复渲染。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rows.length, stats.added, stats.removed]);

  return createPortal(
    <div className="diff-overlay" role="presentation" onClick={onClose}>
      <aside
        className={full ? "diff-drawer diff-drawer--full" : "diff-drawer"}
        style={full ? undefined : { width: width + "px" }}
        role="dialog"
        aria-modal="true"
        aria-label={"文件改动：" + file}
        onClick={(event) => event.stopPropagation()}
      >
        {!full && (
          <div
            className="diff-drawer__resize"
            role="separator"
            aria-orientation="vertical"
            aria-label="拖动调整宽度"
            onPointerDown={startResize}
            onPointerMove={resize}
            onPointerUp={endResize}
          />
        )}
        <header className="diff-drawer__head">
          <div className="diff-drawer__title">
            <span className="diff-drawer__path" title={file}>{file}</span>
            <span className="diff-drawer__stats">
              <span className="diff-plus">+{stats.added}</span>
              <span className="diff-minus">−{stats.removed}</span>
            </span>
          </div>
          <button
            type="button"
            className="diff-drawer__icon"
            aria-label={full ? "退出全屏" : "全屏"}
            title={full ? "退出全屏" : "全屏"}
            onClick={() => setFull((value) => !value)}
          >
            {full ? "⤡" : "⛶"}
          </button>
          <button ref={closeRef} type="button" className="diff-drawer__close" onClick={onClose} aria-label="关闭">
            ✕
          </button>
        </header>

        {error !== "" && <p className="diff-drawer__error">{error}</p>}
        {diff === null && error === "" && <p className="diff-drawer__loading">正在读取改动…</p>}

        {diff !== null && (
          <div className="diff-body">
            <div className="diff-col diff-col--old">
              <div className="diff-col__label">旧</div>
              {rows.map((row, index) => (
                <div
                  key={"l" + index}
                  className={
                    "diff-line" +
                    (row.kind === "del" || row.kind === "change" ? " diff-line--del" : "")
                  }
                >
                  <span className="diff-line__no">{row.leftNo ?? ""}</span>
                  <code
                    className="diff-line__code"
                    dangerouslySetInnerHTML={{
                      __html: row.left === null ? "" : highlightLine(row.left, lang),
                    }}
                  />
                </div>
              ))}
            </div>
            <div className="diff-col diff-col--new">
              <div className="diff-col__label">新</div>
              {rows.map((row, index) => (
                <div
                  key={"r" + index}
                  className={
                    "diff-line" +
                    (row.kind === "add" || row.kind === "change" ? " diff-line--add" : "")
                  }
                >
                  <span className="diff-line__no">{row.rightNo ?? ""}</span>
                  <code
                    className="diff-line__code"
                    dangerouslySetInnerHTML={{
                      __html: row.right === null ? "" : highlightLine(row.right, lang),
                    }}
                  />
                </div>
              ))}
            </div>
          </div>
        )}
      </aside>
    </div>,
    document.body,
  );
}
