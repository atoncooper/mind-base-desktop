/**
 * 文件库预览器：docx / pptx / pdf / xlsx / markdown / 图片全部在应用内渲染，
 * 不需要系统 Word / PowerPoint / Acrobat。
 *
 * - docx → docx-preview（原样排版，分页）
 * - pdf  → 后端逐页渲染 PNG（翻页 + 缩放）
 * - xlsx → 后端读表 → HTML 表格（多 sheet 切换）
 * - pptx → 后端读页 → 幻灯片卡片（标题/要点/备注）
 * - md   → MarkdownContent；其它文本 → 等宽 pre
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { openPath } from "@tauri-apps/plugin-opener";
import { MarkdownContent } from "../chat/MarkdownContent";
import {
  base64ToArrayBuffer,
  formatBytes,
  kindBadge,
  libraryPreviewBytes,
  libraryPreviewPdfPage,
  libraryPreviewSheets,
  libraryPreviewSlides,
  libraryPreviewText,
  toDataUri,
  type LibraryEntry,
  type LibrarySheets,
  type LibrarySlides,
} from "../../lib/library";
import { useToast } from "../../lib/toast";
import { toErrorMessage } from "../../lib/updater";

interface Props {
  entry: LibraryEntry;
  onClose: () => void;
}

function Loading({ text }: { text: string }): React.JSX.Element {
  return <p className="fp-hint">{text}</p>;
}

function ErrorText({ text }: { text: string }): React.JSX.Element {
  return <p className="fp-error">{text}</p>;
}

/** DOCX：字节 → docx-preview 原样排版。 */
function DocxBody({ path }: { path: string }): React.JSX.Element {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    const container = containerRef.current;
    if (container !== null) container.innerHTML = "";
    setLoading(true);
    setError("");
    void (async () => {
      try {
        const file = await libraryPreviewBytes(path);
        if (cancelled) return;
        const buffer = base64ToArrayBuffer(file.base64);
        const docx = await import("docx-preview");
        if (cancelled || containerRef.current === null) return;
        await docx.renderAsync(buffer, containerRef.current, undefined, {
          className: "docx",
          inWrapper: true,
          breakPages: true,
          ignoreLastRenderedPageBreak: false,
        });
        if (!cancelled) setLoading(false);
      } catch (err) {
        if (!cancelled) {
          setError(toErrorMessage(err));
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
      if (containerRef.current !== null) containerRef.current.innerHTML = "";
    };
  }, [path]);

  return (
    <div className="fp-docx-wrap">
      {loading && <Loading text="正在渲染 Word 文档…" />}
      {error !== "" && <ErrorText text={error} />}
      <div className="fp-docx docx" ref={containerRef} />
    </div>
  );
}

/** PDF：后端逐页渲染 + 翻页 / 缩放。 */
function PdfBody({ path }: { path: string }): React.JSX.Element {
  const [page, setPage] = useState(1);
  const [pageCount, setPageCount] = useState(0);
  const [dpi, setDpi] = useState(144);
  const [pageInput, setPageInput] = useState("1");
  const [dataUri, setDataUri] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    void (async () => {
      try {
        const result = await libraryPreviewPdfPage(path, 1, dpi);
        if (cancelled) return;
        setPage(result.page);
        setPageCount(result.pageCount);
        setPageInput(String(result.page));
        setDataUri(toDataUri(result.base64, result.mime));
      } catch (err) {
        if (!cancelled) setError(toErrorMessage(err));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
    // dpi 变化单独走 loadPage，避免重复拉第 1 页。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path]);

  async function loadPage(target: number, targetDpi: number): Promise<void> {
    const next = Math.max(1, Math.min(pageCount || target, target));
    setLoading(true);
    setError("");
    try {
      const result = await libraryPreviewPdfPage(path, next, targetDpi);
      setPage(result.page);
      setPageCount(result.pageCount);
      setPageInput(String(result.page));
      setDataUri(toDataUri(result.base64, result.mime));
    } catch (err) {
      setError(toErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }

  return (
    <div className="fp-pdf">
      <div className="fp-toolbar">
        <button
          type="button"
          className="button button--ghost"
          disabled={page <= 1 || loading}
          onClick={() => void loadPage(page - 1, dpi)}
        >
          上一页
        </button>
        <input
          className="fp-page-input"
          value={pageInput}
          onChange={(event) => setPageInput(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") void loadPage(Number(pageInput) || 1, dpi);
          }}
          aria-label="页码"
        />
        <span className="fp-page-count">/ {pageCount || "?"}</span>
        <button
          type="button"
          className="button button--ghost"
          disabled={pageCount > 0 && page >= pageCount ? true : loading}
          onClick={() => void loadPage(page + 1, dpi)}
        >
          下一页
        </button>
        <select
          className="fp-zoom"
          value={dpi}
          onChange={(event) => {
            const next = Number(event.target.value);
            setDpi(next);
            void loadPage(page, next);
          }}
          aria-label="缩放"
        >
          <option value={110}>100%</option>
          <option value={144}>125%</option>
          <option value={180}>150%</option>
        </select>
      </div>
      {loading && <Loading text="正在渲染 PDF 页…" />}
      {error !== "" && <ErrorText text={error} />}
      {dataUri !== "" && <img className="fp-pdf-page" src={dataUri} alt={"第 " + page + " 页"} />}
    </div>
  );
}

/** XLSX / CSV：表格 + 多 sheet 切换。 */
function SheetBody({ path }: { path: string }): React.JSX.Element {
  const [data, setData] = useState<LibrarySheets | null>(null);
  const [active, setActive] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    void libraryPreviewSheets(path).then(
      (result) => {
        if (cancelled) return;
        setData(result);
        setActive(0);
        setLoading(false);
      },
      (err) => {
        if (cancelled) return;
        setError(toErrorMessage(err));
        setLoading(false);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [path]);

  const sheet = data !== null ? data.sheets[active] : undefined;

  return (
    <div className="fp-sheet">
      {loading && <Loading text="正在读取表格…" />}
      {error !== "" && <ErrorText text={error} />}
      {data !== null && data.sheets.length > 1 && (
        <div className="fp-tabs" role="tablist" aria-label="工作表">
          {data.sheets.map((item, index) => (
            <button
              key={item.name + index}
              type="button"
              role="tab"
              aria-selected={index === active}
              className={index === active ? "fp-tab is-active" : "fp-tab"}
              onClick={() => setActive(index)}
            >
              {item.name}
            </button>
          ))}
        </div>
      )}
      {sheet !== undefined && (
        <>
          <p className="fp-sheet-meta">
            {sheet.name} · {sheet.totalRows} 行 × {sheet.totalCols} 列
            {sheet.truncated ? "（预览为前 " + sheet.rows.length + " 行）" : ""}
          </p>
          <div className="fp-table-wrap">
            <table className="fp-table">
              <tbody>
                {sheet.rows.map((row, rowIndex) => (
                  <tr key={rowIndex}>
                    <th className="fp-table__rownum">{rowIndex + 1}</th>
                    {row.map((cell, cellIndex) => (
                      <td key={cellIndex}>{cell}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </div>
  );
}

/** PPTX：逐页幻灯片卡片（标题 / 要点 / 备注）。 */
/** 全屏演播：一页一屏，方向键/空格翻页，Esc 退出（Google Slides 式）。 */
function Slideshow({
  slides,
  index,
  onIndex,
  onClose,
}: {
  slides: LibrarySlides["slides"];
  index: number;
  onIndex: (next: number) => void;
  onClose: () => void;
}): React.JSX.Element {
  useEffect(() => {
    function onKey(event: KeyboardEvent): void {
      if (event.key === "Escape") onClose();
      else if (event.key === "ArrowRight" || event.key === " " || event.key === "PageDown") {
        event.preventDefault();
        onIndex(Math.min(slides.length - 1, index + 1));
      } else if (event.key === "ArrowLeft" || event.key === "PageUp") {
        event.preventDefault();
        onIndex(Math.max(0, index - 1));
      } else if (event.key === "Home") {
        onIndex(0);
      } else if (event.key === "End") {
        onIndex(slides.length - 1);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [index, slides.length, onIndex, onClose]);

  const slide = slides[index];
  if (slide === undefined) return <></>;
  const progress = slides.length <= 1 ? 100 : (index / (slides.length - 1)) * 100;

  return createPortal(
    <div className="deck" role="dialog" aria-modal="true" aria-label="演示演播">
      <button type="button" className="deck__close" onClick={onClose} aria-label="退出演播">
        ✕
      </button>
      <div className="deck__stage">
        <div className="deck__slide" key={slide.index}>
          <div className="deck__slide-inner">
            {slide.title !== "" && <h2 className="deck__title">{slide.title}</h2>}
            {slide.lines.length > 0 && (
              <ul className="deck__bullets">
                {slide.lines.map((line, i) => (
                  <li key={i}>{line}</li>
                ))}
              </ul>
            )}
            {slide.lines.length === 0 && slide.title === "" && (
              <p className="deck__blank">（本页无可提取文字）</p>
            )}
          </div>
          <span className="deck__no">
            {slide.index}
          </span>
        </div>
      </div>
      <div className="deck__bar">
        <button
          type="button"
          className="deck__nav"
          disabled={index === 0}
          onClick={() => onIndex(Math.max(0, index - 1))}
          aria-label="上一页"
        >
          ‹
        </button>
        <span className="deck__counter">
          {index + 1} / {slides.length}
        </span>
        <button
          type="button"
          className="deck__nav"
          disabled={index >= slides.length - 1}
          onClick={() => onIndex(Math.min(slides.length - 1, index + 1))}
          aria-label="下一页"
        >
          ›
        </button>
      </div>
      <div className="deck__progress">
        <span className="deck__progress-fill" style={{ width: progress + "%" }} />
      </div>
    </div>,
    document.body,
  );
}

function SlidesBody({ path }: { path: string }): React.JSX.Element {
  const [data, setData] = useState<LibrarySlides | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [playing, setPlaying] = useState<number | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    void libraryPreviewSlides(path).then(
      (result) => {
        if (cancelled) return;
        setData(result);
        setLoading(false);
      },
      (err) => {
        if (cancelled) return;
        setError(toErrorMessage(err));
        setLoading(false);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [path]);

  return (
    <div className="fp-slides">
      {loading && <Loading text="正在读取演示文稿…" />}
      {error !== "" && <ErrorText text={error} />}
      {data !== null && (
        <div className="fp-slides__bar">
          <p className="fp-sheet-meta">
            {data.slideCount} 页 · 标题 / 要点 / 备注文本视图
          </p>
          <button
            type="button"
            className="button button--primary fp-slides__play"
            onClick={() => setPlaying(0)}
            disabled={data.slides.length === 0}
          >
            ▶ 演播
          </button>
        </div>
      )}
      <div className="fp-slide-grid">
        {data?.slides.map((slide) => (
          <section
            key={slide.index}
            className="fp-slide"
            onClick={() => setPlaying(slide.index - 1)}
            title="点击从这一页开始演播"
          >
            <header className="fp-slide__head">
              <span className="fp-slide__no">{slide.index}</span>
              <h3 className="fp-slide__title">{slide.title || "（无标题）"}</h3>
            </header>
            {slide.lines.length > 0 ? (
              <ul className="fp-slide__lines">
                {slide.lines.map((line, index) => (
                  <li key={index}>{line}</li>
                ))}
              </ul>
            ) : (
              <p className="fp-slide__empty">（本页无可提取文字）</p>
            )}
            {slide.notes !== "" && (
              <p className="fp-slide__notes">
                <strong>备注</strong>
                {slide.notes}
              </p>
            )}
          </section>
        ))}
      </div>
      {playing !== null && data !== null && (
        <Slideshow
          slides={data.slides}
          index={Math.min(playing, data.slides.length - 1)}
          onIndex={setPlaying}
          onClose={() => setPlaying(null)}
        />
      )}
    </div>
  );
}

/** 文本 / Markdown / 代码。 */
function TextBody({ path, markdown }: { path: string; markdown: boolean }): React.JSX.Element {
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setText(null);
    setError("");
    void libraryPreviewText(path).then(
      (value) => {
        if (!cancelled) setText(value);
      },
      (err) => {
        if (!cancelled) setError(toErrorMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [path]);

  if (error !== "") return <ErrorText text={error} />;
  if (text === null) return <Loading text="正在读取文件…" />;
  return (
    <div className="fp-text">
      {markdown ? <MarkdownContent content={text} /> : <pre className="fp-pre">{text}</pre>}
    </div>
  );
}

/** 图片：字节 → data URI。 */
function ImageBody({ path }: { path: string }): React.JSX.Element {
  const [src, setSrc] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setSrc("");
    setError("");
    void libraryPreviewBytes(path).then(
      (file) => {
        if (!cancelled) setSrc(toDataUri(file.base64, file.mime));
      },
      (err) => {
        if (!cancelled) setError(toErrorMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [path]);

  if (error !== "") return <ErrorText text={error} />;
  if (src === "") return <Loading text="正在加载图片…" />;
  return (
    <div className="fp-image">
      <img src={src} alt={path} />
    </div>
  );
}

export default function FilePreview({ entry, onClose }: Props): React.JSX.Element {
  const toast = useToast();

  useEffect(() => {
    function onKey(event: KeyboardEvent): void {
      if (event.key === "Escape") onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const body = useMemo(() => {
    switch (entry.kind) {
      case "doc":
        return <DocxBody path={entry.path} />;
      case "pdf":
        return <PdfBody path={entry.path} />;
      case "sheet":
        return <SheetBody path={entry.path} />;
      case "slide":
        return <SlidesBody path={entry.path} />;
      case "image":
        return <ImageBody path={entry.path} />;
      case "markdown":
        return <TextBody path={entry.path} markdown />;
      case "code":
      case "data":
        return <TextBody path={entry.path} markdown={false} />;
      default:
        return (
          <div className="fp-fallback">
            <p>这个类型暂不支持应用内预览（{entry.name}）。</p>
            <button
              type="button"
              className="button"
              onClick={() => {
                void openPath(entry.path).catch((err) =>
                  toast.error(toErrorMessage(err), { title: "打开失败", duration: 3000 }),
                );
              }}
            >
              用系统程序打开
            </button>
          </div>
        );
    }
  }, [entry, toast]);

  // Portal 到 body：页面里的动画/transform 会让 fixed 相对祖先定位，
  // 这是弹窗标题曾被顶出视口的根因。
  return createPortal(
    <div className="fp-backdrop" role="presentation" onClick={onClose}>
      <div
        className="fp-modal"
        role="dialog"
        aria-modal="true"
        aria-label={"预览 " + entry.name}
        onClick={(event) => event.stopPropagation()}
      >
        <header className="fp-head">
          <span className={"fp-badge fp-badge--" + entry.kind}>{kindBadge(entry.kind)}</span>
          <div className="fp-head__text">
            <h2 className="fp-title" title={entry.relPath}>
              {entry.name}
            </h2>
            <p className="fp-sub">
              {entry.relPath} · {formatBytes(entry.sizeBytes)}
            </p>
          </div>
          <button
            type="button"
            className="button button--ghost"
            onClick={() => {
              void openPath(entry.path).catch((err) =>
                toast.error(toErrorMessage(err), { title: "打开失败", duration: 3000 }),
              );
            }}
            title="在系统默认程序中打开（可选）"
          >
            外部打开
          </button>
          <button type="button" className="button button--ghost" onClick={onClose} aria-label="关闭预览">
            关闭
          </button>
        </header>
        <div className="fp-body">{body}</div>
      </div>
    </div>,
    document.body,
  );
}
