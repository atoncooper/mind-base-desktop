/**
 * 文件预览抽屉（左侧，类似 VSCode 的编辑器区）：
 * 文本/代码高亮展示，图片直接渲染，二进制提示用系统程序打开。
 * 与右侧工作区目录抽屉互不关闭，可同时展开。
 */
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { convertFileSrc } from "@tauri-apps/api/core";
import { openPath } from "@tauri-apps/plugin-opener";

import { highlightCode } from "../../lib/prism";
import { workspaceReadFile, type WorkspaceFilePreview } from "../../lib/workspace";
import { toErrorMessage } from "../../lib/updater";

interface Props {
  path: string;
  sessionId: string | null;
  onClose: () => void;
}

function bytes(size: number): string {
  if (size < 1024) return size + " B";
  if (size < 1024 * 1024) return (size / 1024).toFixed(0) + " KB";
  return (size / 1024 / 1024).toFixed(1) + " MB";
}

export default function FilePreviewDrawer({ path, sessionId, onClose }: Props): React.JSX.Element {
  const [file, setFile] = useState<WorkspaceFilePreview | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setFile(null);
    setError("");
    void workspaceReadFile(path, sessionId).then(
      (preview) => {
        if (!cancelled) setFile(preview);
      },
      (err) => {
        if (!cancelled) setError(toErrorMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [path, sessionId]);

  useEffect(() => {
    function onKey(event: KeyboardEvent): void {
      if (event.key === "Escape") onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const name = file?.name ?? path.split(/[\\/]/).pop() ?? "文件";
  return createPortal(
    <aside className="file-preview" role="dialog" aria-label="文件预览">
      <header className="file-preview__head">
        <div className="file-preview__title">
          <strong title={path}>{name}</strong>
          <span>{file === null ? "读取中…" : bytes(file.size)}</span>
        </div>
        <span className="file-preview__actions">
          <button type="button" onClick={() => void openPath(path)} title="用系统程序打开">
            打开
          </button>
          <button type="button" onClick={onClose} aria-label="关闭预览">
            ✕
          </button>
        </span>
      </header>
      {error !== "" ? (
        <p className="file-preview__empty">{error}</p>
      ) : file === null ? (
        <p className="file-preview__empty">正在读取文件…</p>
      ) : file.kind === "image" ? (
        <div className="file-preview__image">
          <img src={convertFileSrc(file.path)} alt={file.name} />
        </div>
      ) : file.kind === "text" ? (
        <>
          <pre className="file-preview__code">
            <code
              className={"language-" + (file.language || "text")}
              dangerouslySetInnerHTML={{
                __html: highlightCode(file.content, file.language || "text"),
              }}
            />
          </pre>
          {file.truncated && <p className="file-preview__hint">文件较大，已截断显示</p>}
        </>
      ) : (
        <div className="file-preview__empty">
          <p>{file.kind === "too_large" ? "文件太大，不适合预览。" : "二进制文件，无法直接预览。"}</p>
          <button type="button" className="file-preview__open" onClick={() => void openPath(file.path)}>
            用系统程序打开
          </button>
        </div>
      )}
    </aside>,
    document.body,
  );
}
