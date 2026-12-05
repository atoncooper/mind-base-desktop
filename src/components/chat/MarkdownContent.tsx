/**
 * 共享 Markdown 渲染器：聊天消息流 / 会话总结弹窗 / 笔记预览共用。
 *
 * - 插件与组件映射是模块级常量，避免每次渲染重建数组；
 * - 链接一律经 Tauri opener 打开——webview 里的默认 <a> 跳转会把
 *   整个应用窗口导航离开应用外壳；
 * - streaming 时光标由 CSS 画在最后一个块级元素上（见 .is-streaming），
 *   不往 markdown 源里注入字符。
 */

import { memo } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkBreaks from "remark-breaks";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import "katex/dist/katex.min.css";
import { openPath, openUrl } from "@tauri-apps/plugin-opener";
import { convertFileSrc } from "@tauri-apps/api/core";
import { remarkLinkify } from "../../lib/linkify";
import MarkdownCodeBlock from "./MarkdownCodeBlock";
import { languageLabel } from "../../lib/prism";

/**
 * react-markdown 默认会把"非安全协议"的 href 清空（Windows 盘符 `D:/` 会被
 * 当作未知协议丢掉）。这里放行两类链接：http(s)/file 与 Windows 盘符/根路径；
 * 其余协议（javascript: 等）一律清空——点击处理器会 preventDefault，
 * 但仍从源头掐掉危险协议。
 */
function allowUrl(url: string): string {
  if (/^(https?|file):/i.test(url)) return url;
  if (/^[a-zA-Z]:[\\/]/.test(url) || url.startsWith("/")) return url;
  if (!/^[a-z][a-z0-9+.-]*:/i.test(url)) return url; // 无协议 = 相对路径
  return "";
}

const MD_PLUGINS = [remarkGfm, remarkBreaks, remarkLinkify, remarkMath];
// throwOnError=false：公式写错时保留原文高亮，而不是整段渲染失败。
const MD_REHYPE_PLUGINS: Parameters<typeof ReactMarkdown>[0]["rehypePlugins"] = [
  [rehypeKatex, { throwOnError: false, strict: false, output: "html" }],
];

/**
 * 归一化 LaTeX 定界符：模型常用 \(...\) / \[...\]（LaTeX 习惯），
 * remark-math 只认 $...$ / $$...$$。转换时跳过 fenced code block，
 * 避免把示例代码里的转义改坏。
 */
function normalizeMathDelimiters(source: string): string {
  const lines = source.split("\n");
  const output: string[] = [];
  let inFence = false;
  for (const line of lines) {
    if (/^\s*(```|~~~)/.test(line)) {
      inFence = !inFence;
      output.push(line);
      continue;
    }
    if (inFence) {
      output.push(line);
      continue;
    }
    // 块级公式：\[...\] 需要单独成行（remark-math 只把独立成行的 $$ 当 display math）。
    output.push(
      line
        .split("\\[").join("\n$$\n")
        .split("\\]").join("\n$$\n")
        .split("\\(").join("$")
        .split("\\)").join("$"),
    );
  }
  return output.join("\n");
}

/** 静态渲染用：原样输出代码块（不挂载 mermaid / three / iframe），
 *  但保留与富代码块一致的深色外壳。 */
function PlainCodeBlock({ children }: { children?: React.ReactNode }): React.JSX.Element {
  const child = Array.isArray(children) ? children[0] : children;
  const className =
    typeof child === "object" && child !== null && "props" in child
      ? ((child.props as { className?: string }).className ?? "")
      : "";
  const match = /language-([\w+-]+)/.exec(className);
  const language = match?.[1] ?? "";
  const text = (() => {
    const flatten = (node: React.ReactNode): string => {
      if (typeof node === "string" || typeof node === "number") return String(node);
      if (Array.isArray(node)) return node.map(flatten).join("");
      if (typeof node === "object" && node !== null && "props" in node) {
        return flatten((node.props as { children?: React.ReactNode }).children);
      }
      return "";
    };
    return flatten(children);
  })();
  return (
    <div className="md-block md-block--dark">
      <div className="md-block__head">
        <span className="md-block__dots" aria-hidden="true"><span /><span /><span /></span>
        <span className="md-block__label">{languageLabel(language)}</span>
        <span className="md-block__actions" />
      </div>
      <pre className="md-code"><code>{text}</code></pre>
    </div>
  );
}

const MD_COMPONENTS: Components = {
  pre: MarkdownCodeBlock,
  // GFM 宽表：包一层横向滚动容器，宽表格滚动查看而不是撑破消息列/笔记栏。
  table({ children }) {
    return <div className="md-table-wrap"><table>{children}</table></div>;
  },
  img({ src, alt }) {
    // react-markdown 会把 URL 做百分号编码（中文/冒号都会变成 %XX），
    // asset 协议需要原始路径，所以先解码再转换。
    let raw = src ?? "";
    try {
      raw = decodeURIComponent(raw);
    } catch {
      // 非法百分号序列时保留原样
    }
    const path = raw.replace(/^file:\/\//i, "");
    const local = /^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("/");
    const url = local ? convertFileSrc(path) : raw;
    return <img src={url} alt={alt ?? ""} loading="lazy" />;
  },
  a({ children, href }) {
    return (
      <a
        href={href}
        onClick={(event) => {
          if (href === undefined || href === "") return;
          event.preventDefault();
          if (/^https?:/i.test(href)) {
            void openUrl(href);
          } else {
            // 本地文件链接（agent 代码交付等）：用系统默认程序打开。
            void openPath(href);
          }
        }}
      >
        {children}
      </a>
    );
  },
};

interface MarkdownContentProps {
  content: string;
  /** 流式生成中：末尾绘制闪烁光标。 */
  streaming?: boolean;
  /** 静态渲染（笔记富文本）：交互组件降级为源码，避免出现“正在渲染…”占位。 */
  plain?: boolean;
}

function MarkdownContentImpl({
  content,
  streaming = false,
  plain = false,
}: MarkdownContentProps): React.JSX.Element {
  const components = plain ? { ...MD_COMPONENTS, pre: PlainCodeBlock } : MD_COMPONENTS;
  const markdown = normalizeMathDelimiters(content);
  return (
    <div className={streaming ? "md-content markdown-body is-streaming" : "md-content markdown-body"}>
      <ReactMarkdown
        remarkPlugins={MD_PLUGINS}
      rehypePlugins={MD_REHYPE_PLUGINS}
        urlTransform={allowUrl}
        components={components}
      >
        {markdown}
      </ReactMarkdown>
    </div>
  );
}

/** memo 化：流式时只有正在生成的那条在变，历史消息零开销。 */
export const MarkdownContent = memo(MarkdownContentImpl);
