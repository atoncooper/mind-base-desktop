/**
 * Markdown 代码块：深色卡片 + 圆点窗口头 + 语言标签 + 折叠/复制，
 * 长代码默认截断并加渐隐；mermaid / three / ui 分派到各自渲染器。
 */
import { lazy, Suspense, useMemo, useState, type ReactElement, type ReactNode } from "react";

import { escapeHtml, highlightCode, languageLabel, normalizeLanguage } from "../../lib/prism";
import BlockShell from "./BlockShell";
import MermaidDiagram from "./MermaidDiagram";
import SmartUi from "./SmartUi";

const ThreeScene = lazy(() => import("./ThreeScene"));

/** 超过该行数默认折叠。 */
const COLLAPSE_LINES = 200;

interface CodeElementProps {
  className?: string;
  children?: ReactNode;
}

function isElement(node: ReactNode): node is ReactElement<CodeElementProps> {
  return !!node && typeof node === "object" && "props" in node;
}

function nodeToText(node: ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(nodeToText).join("");
  if (isElement(node)) return nodeToText(node.props.children);
  return "";
}

function extract(children: ReactNode): { code: string; language: string } {
  const child = Array.isArray(children) ? children.find(isElement) : children;
  if (isElement(child)) {
    const match = /language-([\w+-]+)/.exec(child.props.className ?? "");
    return { code: nodeToText(child.props.children), language: match?.[1] ?? "" };
  }
  return { code: nodeToText(children), language: "" };
}

export default function MarkdownCodeBlock({ children }: { children?: ReactNode }): React.JSX.Element {
  const { code, language } = useMemo(() => extract(children), [children]);
  const [copied, setCopied] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const lang = normalizeLanguage(language);
  const lineCount = code.split("\n").length;
  const collapsible = lineCount > COLLAPSE_LINES;
  const collapsed = collapsible && !expanded;
  const html = useMemo(
    () => highlightCode(code, language),
    [code, language],
  );

  if (lang === "mermaid") return <MermaidDiagram code={code} />;
  if (lang === "three" || lang === "threejs") {
    return (
      <Suspense
        fallback={
          <BlockShell tone="dark" label="Three.js">
            <div className="md-block__placeholder">正在加载 3D 场景…</div>
          </BlockShell>
        }
      >
        <ThreeScene code={code} />
      </Suspense>
    );
  }
  if (lang === "ui" || (lang === "html" && code.trim().startsWith("<"))) return <SmartUi code={code} />;

  function copy(): void {
    void navigator.clipboard.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  }

  return (
    <BlockShell
      tone="dark"
      label={
        <>
          {languageLabel(language)}
          {lineCount > 1 && <span className="md-block__label-dim">{lineCount} 行</span>}
        </>
      }
      actions={
        <>
          {collapsible && (
            <button
              type="button"
              className="md-block__action"
              aria-expanded={expanded}
              onClick={() => setExpanded((value) => !value)}
            >
              {expanded ? "折叠" : "展开"}
              <span className={expanded ? "md-block__chevron is-up" : "md-block__chevron"} aria-hidden="true">⌄</span>
            </button>
          )}
          <button type="button" className="md-block__action" onClick={copy}>
            {copied ? "✓ 已复制" : "复制"}
          </button>
        </>
      }
    >
      <div className={collapsed ? "md-code__wrap is-collapsed" : "md-code__wrap"}>
        <pre className="md-code">
          <code
            className={"language-" + lang}
            dangerouslySetInnerHTML={{ __html: html === "" ? escapeHtml(code) : html }}
          />
        </pre>
        {collapsed && <span className="md-code__fade" aria-hidden="true" />}
      </div>
    </BlockShell>
  );
}
