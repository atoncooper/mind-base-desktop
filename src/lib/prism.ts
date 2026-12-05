/** Prism 高亮：按语言加载组件，未知语言退回转义文本。 */
import Prism from "prismjs";
import "prismjs/components/prism-rust";
import "prismjs/components/prism-typescript";
import "prismjs/components/prism-javascript";
import "prismjs/components/prism-jsx";
import "prismjs/components/prism-tsx";
import "prismjs/components/prism-json";
import "prismjs/components/prism-css";
import "prismjs/components/prism-markdown";
import "prismjs/components/prism-python";
import "prismjs/components/prism-bash";
import "prismjs/components/prism-sql";
import "prismjs/components/prism-yaml";
import "prismjs/components/prism-toml";
import "prismjs/components/prism-markup";

const ALIAS: Record<string, string> = {
  ts: "typescript",
  tsx: "tsx",
  js: "javascript",
  jsx: "jsx",
  rs: "rust",
  py: "python",
  sh: "bash",
  shell: "bash",
  zsh: "bash",
  yml: "yaml",
  md: "markdown",
  html: "markup",
  xml: "markup",
  svg: "markup",
  text: "",
  "": "",
};

export function escapeHtml(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

export function normalizeLanguage(raw: string): string {
  const key = raw.trim().toLowerCase();
  return key in ALIAS ? ALIAS[key] : key;
}

/** 返回高亮后的 HTML；未知语言返回转义后的纯文本。 */
export function highlightCode(text: string, language: string): string {
  const lang = normalizeLanguage(language);
  const grammar = lang === "" ? undefined : Prism.languages[lang];
  if (grammar === undefined) return escapeHtml(text);
  try {
    return Prism.highlight(text, grammar, lang);
  } catch {
    return escapeHtml(text);
  }
}

/** 代码块左上角展示的语言名（统一成常见写法）。 */
export function languageLabel(raw: string): string {
  const lang = normalizeLanguage(raw);
  const pretty: Record<string, string> = {
    typescript: "TypeScript",
    javascript: "JavaScript",
    rust: "Rust",
    python: "Python",
    bash: "Shell",
    markdown: "Markdown",
    markup: "HTML",
    json: "JSON",
    css: "CSS",
    sql: "SQL",
    yaml: "YAML",
    toml: "TOML",
  };
  return pretty[lang] ?? (lang === "" ? "代码" : lang);
}
