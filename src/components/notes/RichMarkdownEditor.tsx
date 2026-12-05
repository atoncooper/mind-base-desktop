/**
 * Notion 式 Markdown 所见即所得编辑器。
 *
 * 笔记仍以 Markdown 文本存储：挂载时把 Markdown 渲染成 HTML 放进
 * contenteditable；用户直接在排版上改字，输入后把 DOM 序列化回 Markdown。
 * 不依赖第三方富文本框架，保持与预览相同的排版（react-markdown + 同一套 CSS）。
 */

import { useEffect, useRef } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MarkdownContent } from "../chat/MarkdownContent";

interface Props {
  markdown: string;
  onChange: (markdown: string) => void;
  /** 切换笔记时用它强制重渲染（避免把用户正在编辑的内容冲掉）。 */
  noteKey: string;
  /** Ctrl+E：切到 Markdown 源码模式（默认不展示模式切换控件）。 */
  onToggleSource?: () => void;
}

// ---------------------------------------------------------------------------
// DOM → Markdown
// ---------------------------------------------------------------------------

function inlineOf(node: Node): string {
  if (node.nodeType === Node.TEXT_NODE) return node.textContent ?? "";
  if (node.nodeType !== Node.ELEMENT_NODE) return "";
  const el = node as HTMLElement;
  const tag = el.tagName.toLowerCase();
  const inner = () => Array.from(el.childNodes).map(inlineOf).join("");
  switch (tag) {
    case "strong":
    case "b":
      return "**" + inner() + "**";
    case "em":
    case "i":
      return "*" + inner() + "*";
    case "del":
    case "s":
    case "strike":
      return "~~" + inner() + "~~";
    case "code":
      return "\`" + el.textContent + "\`";
    case "a": {
      const href = el.getAttribute("href") ?? "";
      return "[" + inner() + "](" + href + ")";
    }
    case "img": {
      const src = el.getAttribute("src") ?? "";
      const alt = el.getAttribute("alt") ?? "";
      return "![" + alt + "](" + src + ")";
    }
    case "br":
      return "  \n";
    default:
      return inner();
  }
}

function isBlockTag(tag: string): boolean {
  return [
    "div",
    "section",
    "article",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "blockquote",
    "pre",
    "table",
    "hr",
  ].includes(tag);
}

function listToMd(list: HTMLElement, ordered: boolean, depth: number): string {
  const items = Array.from(list.children).filter(
    (child) => child.tagName.toLowerCase() === "li",
  ) as HTMLElement[];
  let counter = 0;
  return items
    .map((item) => {
      counter += 1;
      const nested: HTMLElement[] = [];
      const inlineParts: Node[] = [];
      for (const child of Array.from(item.childNodes)) {
        if (
          child.nodeType === Node.ELEMENT_NODE &&
          ["ul", "ol"].includes((child as HTMLElement).tagName.toLowerCase())
        ) {
          nested.push(child as HTMLElement);
        } else if (
          child.nodeType === Node.ELEMENT_NODE &&
          (child as HTMLElement).tagName.toLowerCase() === "p"
        ) {
          inlineParts.push(...Array.from(child.childNodes));
        } else {
          inlineParts.push(child);
        }
      }
      const bullet = ordered ? counter + ". " : "- ";
      const text = inlineParts.map(inlineOf).join("").trim();
      const indent = "  ".repeat(depth);
      let line = indent + bullet + text + "\n";
      for (const sub of nested) {
        line += listToMd(sub, sub.tagName.toLowerCase() === "ol", depth + 1);
      }
      return line;
    })
    .join("");
}

function tableToMd(table: HTMLElement): string {
  const rows = Array.from(table.querySelectorAll("tr"));
  if (rows.length === 0) return "";
  const cellsOf = (row: HTMLElement): string[] =>
    Array.from(row.children).map((cell) => inlineOf(cell).trim().replace(/\|/g, "\\|"));
  const header = cellsOf(rows[0] as HTMLElement);
  const divider = header.map(() => "---");
  const body = rows.slice(1).map((row) => cellsOf(row as HTMLElement));
  const line = (cells: string[]) => "| " + cells.join(" | ") + " |";
  return [line(header), line(divider), ...body.map(line)].join("\n") + "\n\n";
}

function blockToMd(node: Node, depth = 0): string {
  if (node.nodeType === Node.TEXT_NODE) {
    const text = node.textContent ?? "";
    return text.trim() === "" ? "" : text;
  }
  if (node.nodeType !== Node.ELEMENT_NODE) return "";
  const el = node as HTMLElement;
  const tag = el.tagName.toLowerCase();

  switch (tag) {
    case "h1":
    case "h2":
    case "h3":
    case "h4":
    case "h5":
    case "h6": {
      const level = Number(tag.slice(1));
      return "#".repeat(level) + " " + inlineOf(el).trim() + "\n\n";
    }
    case "p": {
      const text = inlineOf(el).trim();
      return text === "" ? "" : text + "\n\n";
    }
    case "ul":
      return listToMd(el, false, depth) + "\n";
    case "ol":
      return listToMd(el, true, depth) + "\n";
    case "blockquote": {
      const inner = Array.from(el.childNodes).map((child) => blockToMd(child)).join("").trim();
      return (
        inner
          .split("\n")
          .map((line) => (line === "" ? ">" : "> " + line))
          .join("\n") + "\n\n"
      );
    }
    case "pre": {
      const code = el.querySelector("code");
      const raw = (code ?? el).textContent ?? "";
      const language = code?.className.match(/language-([\w-]+)/)?.[1] ?? "";
      return "\`\`\`" + language + "\n" + raw.replace(/\n$/, "") + "\n\`\`\`\n\n";
    }
    case "hr":
      return "---\n\n";
    case "table":
      return tableToMd(el);
    case "br":
      return "\n";
    case "div":
    case "section":
    case "article":
    case "li":
    default: {
      if (!isBlockTag(tag)) return inlineOf(el);
      return Array.from(el.childNodes)
        .map((child) => blockToMd(child, depth))
        .join("");
    }
  }
}

function domToMarkdown(root: HTMLElement): string {
  const markdown = Array.from(root.childNodes)
    .map((node) => blockToMd(node))
    .join("");
  return markdown.replace(/\n{3,}/g, "\n\n").replace(/[ \t]+$/gm, "").trim() + "\n";
}

// ---------------------------------------------------------------------------

export function RichMarkdownEditor({ markdown, onChange, noteKey, onToggleSource }: Props): React.JSX.Element {
  const hostRef = useRef<HTMLDivElement>(null);
  const lastMarkdown = useRef(markdown);

  // 只在切换笔记（或外部恢复历史版本）时重渲染；输入过程中绝不动 innerHTML，
  // 否则光标会被冲掉。
  useEffect(() => {
    const host = hostRef.current;
    if (host === null) return;
    const wrapper = document.createElement("div");
    wrapper.innerHTML = renderToStaticMarkup(<MarkdownContent content={markdown} plain />);
    const content = wrapper.querySelector(".md-content");
    host.innerHTML = content === null ? wrapper.innerHTML : content.innerHTML;
    lastMarkdown.current = markdown;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [noteKey]);

  // 外部内容变化（如恢复修订）时同步一次：仅当与本地不一致且不是自己触发的。
  useEffect(() => {
    const host = hostRef.current;
    if (host === null || markdown === lastMarkdown.current) return;
    const wrapper = document.createElement("div");
    wrapper.innerHTML = renderToStaticMarkup(<MarkdownContent content={markdown} plain />);
    const content = wrapper.querySelector(".md-content");
    host.innerHTML = content === null ? wrapper.innerHTML : content.innerHTML;
    lastMarkdown.current = markdown;
  }, [markdown]);

  function emit(): void {
    const host = hostRef.current;
    if (host === null) return;
    const next = domToMarkdown(host);
    if (next === lastMarkdown.current) return;
    lastMarkdown.current = next;
    onChange(next);
  }

  function handleKeyDown(event: React.KeyboardEvent<HTMLDivElement>): void {
    const mod = event.ctrlKey || event.metaKey;
    if (!mod) return;
    const key = event.key.toLowerCase();
    if (key === "e") {
      event.preventDefault();
      onToggleSource?.();
      return;
    }
    if (key === "b" || key === "i") {
      event.preventDefault();
      document.execCommand(key === "b" ? "bold" : "italic");
      emit();
      return;
    }
    if (key === "1" || key === "2" || key === "3") {
      event.preventDefault();
      document.execCommand("formatBlock", false, "h" + key);
      emit();
      return;
    }
    if (event.shiftKey && (key === "7" || key === "8")) {
      event.preventDefault();
      document.execCommand(key === "7" ? "insertUnorderedList" : "insertOrderedList");
      emit();
    }
  }

  return (
    <div
      ref={hostRef}
      className="md-wysiwyg markdown-body"
      contentEditable
      suppressContentEditableWarning
      spellCheck={false}
      role="textbox"
      aria-multiline="true"
      aria-label="笔记正文"
      data-placeholder="用 Markdown 记录…"
      onInput={emit}
      onBlur={emit}
      onKeyDown={handleKeyDown}
    />
  );
}
