/**
 * Mermaid 图表：浅色卡片 + 圆点窗口头（大图 / 源码 / 复制 / 重试），
 * 懒加载 mermaid，流式输出防抖，失败降级为源码。
 */
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";

import BlockShell from "./BlockShell";

type MermaidApi = typeof import("mermaid")["default"];

let mermaidPromise: Promise<MermaidApi> | null = null;

const THEME_VARIABLES = {
  background: "#ffffff",
  primaryColor: "#e8f0fe",
  primaryTextColor: "#1f1f1f",
  primaryBorderColor: "#1a73e8",
  secondaryColor: "#fef7e0",
  secondaryTextColor: "#7a4a00",
  secondaryBorderColor: "#f9ab00",
  tertiaryColor: "#e6f4ea",
  tertiaryTextColor: "#137333",
  tertiaryBorderColor: "#34a853",
  lineColor: "#80868b",
  textColor: "#1f1f1f",
  mainBkg: "#e8f0fe",
  nodeBorder: "#1a73e8",
  nodeTextColor: "#1f1f1f",
  clusterBkg: "#f8fbff",
  clusterBorder: "#9ec5ff",
  titleColor: "#1f1f1f",
  edgeLabelBackground: "#ffffff",
  fontFamily: "Geist Sans, PingFang SC, Microsoft YaHei, sans-serif",
};

function loadMermaid(): Promise<MermaidApi> {
  if (mermaidPromise === null) {
    mermaidPromise = import("mermaid").then((mod) => {
      const api = mod.default;
      api.initialize({
        startOnLoad: false,
        theme: "base",
        themeVariables: THEME_VARIABLES,
        securityLevel: "loose",
        fontFamily: THEME_VARIABLES.fontFamily,
      });
      return api;
    });
  }
  return mermaidPromise;
}

/** mermaid 解析失败时会在 body 里注入一个错误图形（id=d<renderId>），必须删掉。 */
function cleanupMermaidArtifacts(renderId: string): void {
  for (const key of [renderId, "d" + renderId]) {
    document.getElementById(key)?.remove();
  }
  // 兜底：清掉 mermaid 遗留的临时 svg 容器。
  document
    .querySelectorAll('svg[id^="mermaid-"], body > div[id^="d"]')
    .forEach((node) => {
      const el = node as HTMLElement;
      if (el.id.includes("mermaid-") || el.parentElement === document.body) {
        if (el.id === "d" + renderId || el.id === renderId) el.remove();
      }
    });
}

interface Props {
  code: string;
}

export default function MermaidDiagram({ code }: Props): React.JSX.Element {
  const id = "mermaid-" + useId().replace(/[^a-zA-Z0-9]/g, "");
  const [svg, setSvg] = useState("");
  const [error, setError] = useState("");
  const [full, setFull] = useState(false);
  const [showSource, setShowSource] = useState(false);
  const [copied, setCopied] = useState(false);
  const [retry, setRetry] = useState(0);
  const seq = useRef(0);

  useEffect(() => {
    const current = ++seq.current;
    setError("");
    const timer = window.setTimeout(() => {
      void loadMermaid().then(
        async (api) => {
          if (current !== seq.current) return;
          const renderId = id + "-" + current;
          try {
            // 先 parse：语法错误直接报错，避免 mermaid 往 body 里塞错误 SVG。
            await api.parse(code);
            if (current !== seq.current) return;
            const result = await api.render(renderId, code);
            if (current !== seq.current) {
              cleanupMermaidArtifacts(renderId);
              return;
            }
            setSvg(result.svg);
          } catch (err) {
            cleanupMermaidArtifacts(renderId);
            if (current !== seq.current) return;
            setSvg("");
            setError(err instanceof Error ? err.message : String(err));
          } finally {
            cleanupMermaidArtifacts(renderId);
          }
        },
        (err) => {
          if (current === seq.current) setError(String(err));
        },
      );
    }, 200);
    return () => {
      window.clearTimeout(timer);
      cleanupMermaidArtifacts(id + "-" + current);
    };
  }, [code, id, retry]);

  useEffect(() => {
    if (!full) return;
    document.body.style.overflow = "hidden";
    function onKey(event: KeyboardEvent): void {
      if (event.key === "Escape") setFull(false);
    }
    window.addEventListener("keydown", onKey);
    return () => {
      document.body.style.overflow = "";
      window.removeEventListener("keydown", onKey);
    };
  }, [full]);

  function copy(): void {
    void navigator.clipboard.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  }

  const pending = svg === "" && error === "";

  return (
    <>
      <BlockShell
        label={
          <>
            Mermaid
            {pending && <span className="md-block__label-dim">· 渲染中…</span>}
            {error !== "" && <span className="md-block__label-dim">· 渲染失败</span>}
          </>
        }
        actions={
          <>
            {error !== "" && (
              <button type="button" className="md-block__action" onClick={() => setRetry((v) => v + 1)}>
                重试
              </button>
            )}
            {svg !== "" && (
              <button type="button" className="md-block__action" onClick={() => setFull(true)}>
                大图
              </button>
            )}
            <button
              type="button"
              className="md-block__action"
              aria-expanded={showSource}
              onClick={() => setShowSource((value) => !value)}
            >
              {showSource ? "收起源码" : "源码"}
            </button>
            <button type="button" className="md-block__action" onClick={copy}>
              {copied ? "✓ 已复制" : "复制"}
            </button>
          </>
        }
      >
        {error !== "" ? (
          <div className="md-block__error">
            <p>{error}</p>
            <pre>{code}</pre>
          </div>
        ) : pending ? (
          <div className="md-block__placeholder">正在渲染图表…</div>
        ) : (
          <div className="mermaid__svg" dangerouslySetInnerHTML={{ __html: svg }} />
        )}
        {showSource && <pre className="md-block__source">{code}</pre>}
      </BlockShell>

      {full &&
        createPortal(
          <div className="mermaid-full" role="presentation" onClick={() => setFull(false)}>
            <div className="mermaid-full__inner" onClick={(event) => event.stopPropagation()}>
              <button
                type="button"
                className="mermaid-full__close"
                onClick={() => setFull(false)}
                aria-label="关闭"
              >
                ✕
              </button>
              <div dangerouslySetInnerHTML={{ __html: svg }} />
            </div>
          </div>,
          document.body,
        )}
    </>
  );
}
