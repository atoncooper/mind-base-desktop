/**
 * 消息列表（编辑式排版）：
 * - user：右对齐 ink 实色气泡，短促、有分量；
 * - assistant：无气泡的通栏文本块，按阅读行宽排版，来源 chips 沉底；
 * - harness 步骤：终端日志风（mono + 左侧发丝线），生成期间可见。
 *
 * 空会话是全屏 hero：mono kicker + 大号细体标题 + 建议问题。
 * 自动滚动只在"用户本就贴近底部"时跟随，避免打断回看。
 */

import { memo, useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import type {
  AgentRunStat,
  ChatArtifact,
  ChatInteraction,
  ChatSource,
  TokenUsage,
} from "../../lib/chat";
import { LinkifiedText } from "../../lib/linkify";
import type { StepView } from "../../lib/chat";
import { toolLabel } from "../../lib/tool-labels";
import { CheckGlyph, CopyGlyph, PencilGlyph, RefreshGlyph } from "../icons";
import ArtifactList from "./ArtifactList";
import InteractionCard from "./InteractionCard";
import { MarkdownContent } from "./MarkdownContent";

/** Write text to the clipboard with an execCommand fallback. */
async function copyToClipboard(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    try {
      const el = document.createElement("textarea");
      el.value = text;
      el.style.position = "fixed";
      el.style.opacity = "0";
      document.body.appendChild(el);
      el.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(el);
      return ok;
    } catch {
      return false;
    }
  }
}

/** 澄清协议解析结果。 */
interface ClarifyPayload {
  question: string;
  options: string[];
}

/**
 * 识别澄清协议（agents.rs 澄清协议约定）：消息含【需要澄清】标记，后跟
 * 「问题：…」与「选项：」下的编号/破折号列表。从**最后一个**标记处解析——
 * 模型偶尔会在标记前先说一句话（如「好的，」）。不匹配时返回 null，消息
 * 按普通 Markdown 渲染。
 *
 * 导出给 ChatView：可点选的候选项渲染在输入框上方（Codex 式），消息体内
 * 只做静态展示。
 */
export function parseClarify(content: string): ClarifyPayload | null {
  const marker = content.lastIndexOf("【需要澄清】");
  if (marker === -1) return null;
  const trimmed = content
    .slice(marker + "【需要澄清】".length)
    .replace(/^\*+/, "")
    .trim();
  let question = "";
  let inOptions = false;
  const options: string[] = [];
  for (const raw of trimmed.split(/\r?\n/).slice(0, 20)) {
    const line = raw.trim().replace(/^\*+|\*+$/g, "");
    if (line === "") continue;
    if (!inOptions && /^问题[:：]?/.test(line)) {
      question = line.replace(/^问题[:：]?\s*/, "");
      continue;
    }
    if (/^选项[:：]?$/.test(line)) {
      inOptions = true;
      continue;
    }
    const match = /^(?:\d+\s*[、.)．)]|[-•*])\s*(.+)$/.exec(line);
    if (inOptions && match !== null) {
      options.push(match[1].trim());
      if (options.length >= 4) break;
    }
  }
  if (question === "" && options.length === 0) return null;
  return { question, options };
}

/**
 * 澄清卡片（消息体内）：只展示问题与方向，**不可点选**——可点选的候选
 * 统一渲染在输入框上方（ClarifyBar，见 ChatView），避免点击区域被消息
 * 布局吞掉、也避免历史消息里的过期选项误导。
 */
function ClarifyCard({ payload }: { payload: ClarifyPayload }): React.JSX.Element {
  return (
    <div className="clarify-card">
      <span className="status status--info">需要澄清</span>
      {payload.question !== "" && <p className="clarify-card__question">{payload.question}</p>}
      {payload.options.length > 0 && (
        <div className="clarify-card__options">
          {payload.options.map((option, index) => (
            <span key={index} className="clarify-card__option clarify-card__option--static">
              {option}
            </span>
          ))}
        </div>
      )}
      <p className="clarify-card__hint">在下方输入框上方点选一个方向（可修改后发送），或直接输入你的说明。</p>
    </div>
  );
}

/** ask_user 交互卡片在本轮消息里的状态（answered 后只读）。 */
export interface MessageInteraction {
  payload: ChatInteraction;
  answered: boolean;
}

/** 工具调用协议泄漏时的统一替换文案（不要把原始标记当答案渲染）。 */
const TOOL_LEAK_FALLBACK = "（模型返回了工具调用格式而非正文，请重新生成或重试）";

/**
 * 最小清理助手正文：仅当整段明显是工具调用协议/参数时替换为提示文案，
 * 正常正文原样返回（不改 Markdown 内容）。
 */
export function sanitizeAssistantContent(content: string): string {
  const trimmed = content.trim();
  if (trimmed === "") return content;
  const markerStart =
    trimmed.startsWith("<｜") || trimmed.startsWith("<|tool") || trimmed.startsWith("<|");
  const wrappedMarker =
    (trimmed.startsWith("<｜") && trimmed.endsWith("｜>")) ||
    (trimmed.startsWith("<|tool") && trimmed.endsWith("|>"));
  const hasToolKey = /"(tool_calls|function|arguments)"\s*:/.test(trimmed);
  const jsonLike =
    (trimmed.startsWith("{") || trimmed.startsWith("[")) && hasToolKey;
  const bareToolArgs =
    hasToolKey &&
    /[{}[\]]/.test(trimmed) &&
    !/[\u4e00-\u9fff]/.test(trimmed) &&
    !/[.!?。！？]/.test(trimmed);
  if (markerStart || wrappedMarker || jsonLike || bareToolArgs) {
    return TOOL_LEAK_FALLBACK;
  }
  return content;
}

/** 空回复兜底：已完成/失败但没有任何正文时，说明本轮做了什么。 */
export function emptyAssistantFallback(steps: number): string {
  const stepPart = steps > 0 ? `已执行 ${steps} 个步骤。` : "";
  return (
    "（本轮没有返回文字说明；" +
    stepPart +
    "请查看上方执行步骤/产物，或点「重新生成」让我补充说明。）"
  );
}

/** View-model message owned by ChatView. */
export interface UiMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  /** 思考过程（仅思考模型有；空串/缺省 = 不渲染）。 */
  reasoning?: string;
  status: "pending" | "completed" | "failed";
  sources: ChatSource[];
  error: string;
  /** Harness 执行步骤（含输入/输出/耗时，可展开）。 */
  steps: StepView[];
  /** ask_user 交互卡片（本轮结束后出现，作答 = 下一条用户消息）。 */
  interaction?: MessageInteraction;
  /** 本轮新生成的产物（exports/ 下的文件）。 */
  artifacts?: ChatArtifact[];
  /** 本轮 token 用量（Rust 侧 usage 事件 / 历史记录）；null = 未计量。 */
  usage?: TokenUsage | null;
  /** 本轮调用过的子代理（耗时 / 步数 / token；后端 AgentRun 事件）。 */
  agentRuns?: AgentRunStat[];
}

/**
 * 可折叠的「思考过程」块（仅思考模型有 reasoning 时渲染）：
 * - 生成中且正文尚未开始时默认展开，摘要显示「思考中…」；
 * - 正文开始 / 回合结束后自动收起，用户可随时手动展开回看；
 * - reasoning 为空（非思考模型）时由调用方直接不渲染。
 */
const ReasoningBlock = memo(function ReasoningBlock({
  reasoning,
  pending,
  hasContent,
}: {
  reasoning: string;
  pending: boolean;
  hasContent: boolean;
}): React.JSX.Element {
  const thinking = pending && !hasContent;
  const [open, setOpen] = useState(thinking);
  const wasThinking = useRef(thinking);
  // 思考内容逐字增长时只滚动「思考块内部」，不动整个对话。
  const bodyRef = useRef<HTMLDivElement>(null);
  const stickReasoningRef = useRef(true);
  useEffect(() => {
    const node = bodyRef.current;
    if (node === null) return;
    const onScroll = (): void => {
      stickReasoningRef.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
    };
    node.addEventListener("scroll", onScroll, { passive: true });
    return () => node.removeEventListener("scroll", onScroll);
  }, [open]);
  useEffect(() => {
    const node = bodyRef.current;
    if (node === null || !open) return;
    if (stickReasoningRef.current) node.scrollTop = node.scrollHeight;
  }, [reasoning, open]);
  useEffect(() => {
    if (wasThinking.current && !thinking) setOpen(false);
    else if (!wasThinking.current && thinking) setOpen(true);
    wasThinking.current = thinking;
  }, [thinking]);

  return (
    <details
      className={thinking ? "msg-reasoning msg-reasoning--thinking" : "msg-reasoning"}
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>
        思考过程 · ~{formatTokenCount(Math.round(reasoning.length * 0.75))} tokens
        {thinking ? " · 思考中…" : ""}
      </summary>
      <div className="msg-reasoning__body" ref={bodyRef}>
        {reasoning}
      </div>
    </details>
  );
});

/**
 * 执行步骤卡片（参考 frontendv2 的 tool-step-card）：
 * - 折叠时一行摘要（工具去重 + 步数），生成期间展开、完成后自动收起；
 * - 每行可点击展开，查看**输入**（工具参数）、**输出**（工具结果）与**耗时**；
 * - 状态：已完成 ✓ / 当前步骤「执行中…」。
 */
type StepTone = "search" | "agent" | "file" | "shell" | "plan" | "web" | "prompt" | "calc" | "misc";

function stepTone(label: string): StepTone {
  if (label.includes("检索") || label.includes("搜索")) return "search";
  if (label.includes("派生") || label.includes("派发") || label.includes("代理") || label.includes("团队")) return "agent";
  if (label.includes("文件") || label.includes("读取") || label.includes("写入") || label.includes("目录") || label.includes("项目")) return "file";
  if (label.includes("命令") || label.includes("执行") || label.includes("终端") || label.includes("git")) return "shell";
  if (label.includes("计划")) return "plan";
  if (label.includes("联网") || label.includes("网页") || label.includes("抓取")) return "web";
  if (label.includes("提示词") || label.includes("技能")) return "prompt";
  if (label.includes("计算") || label.includes("绘图") || label.includes("图像")) return "calc";
  return "misc";
}

function StepIcon({ tone }: { tone: StepTone }): React.JSX.Element {
  const common = {
    width: 12,
    height: 12,
    viewBox: "0 0 16 16",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.4,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
  };
  switch (tone) {
    case "search":
      return <svg {...common}><circle cx="7" cy="7" r="4.2" /><path d="M10.2 10.2 14 14" /></svg>;
    case "agent":
      return <svg {...common}><circle cx="6" cy="5.5" r="2" /><path d="M2.5 13c0-1.9 1.6-3.1 3.5-3.1S9.5 11.1 9.5 13" /><circle cx="11.4" cy="6" r="1.5" /><path d="M10 10.4c1.7-.1 3.2.9 3.2 2.6" /></svg>;
    case "file":
      return <svg {...common}><path d="M4 2h5l3 3v9H4z" /><path d="M9 2v3h3" /></svg>;
    case "shell":
      return <svg {...common}><rect x="2" y="3" width="12" height="10" rx="1.6" /><path d="M4.6 6.4 6.4 8l-1.8 1.6M8.6 10h3" /></svg>;
    case "plan":
      return <svg {...common}><path d="M3 4h10M3 8h10M3 12h6" /></svg>;
    case "web":
      return <svg {...common}><circle cx="8" cy="8" r="5.2" /><path d="M2.8 8h10.4M8 2.8c1.6 1.5 1.6 8.9 0 10.4M8 2.8c-1.6 1.5-1.6 8.9 0 10.4" /></svg>;
    case "prompt":
      return <svg {...common}><path d="M4 2h5l3 3v9H4z" /><path d="M6 8h4M6 10.5h3" /></svg>;
    case "calc":
      return <svg {...common}><path d="M3 13V9M7 13V5M11 13V7.5" /></svg>;
    default:
      return <svg {...common}><path d="M9.5 2.5a2 2 0 0 0 2.8 2.8l1.2 1.2-7 7-3 1 1-3 7-7z" /></svg>;
  }
}

/** 耗时展示：<1s 用毫秒，否则保留一位小数秒。 */
function formatDuration(ms: number | undefined): string {
  if (ms === undefined || ms <= 0) return "";
  if (ms < 1000) return ms + " ms";
  return (ms / 1000).toFixed(ms < 10_000 ? 1 : 0) + " s";
}

const StepLog = memo(function StepLog({
  steps,
  pending,
}: {
  steps: StepView[];
  pending: boolean;
}): React.JSX.Element {
  const [open, setOpen] = useState(pending);
  const [expanded, setExpanded] = useState<Set<number>>(() => new Set());
  const wasPending = useRef(pending);
  useEffect(() => {
    if (wasPending.current && !pending) setOpen(false);
    wasPending.current = pending;
  }, [pending]);

  const labels = Array.from(
    new Set(steps.map((step) => (step.agent !== undefined && step.agent !== "" ? "子代理·" + step.agent : toolLabel(step.action)))),
  );

  function toggle(index: number): void {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  }

  return (
    <details
      className="msg-steps"
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>
        <span className="msg-steps__summary">{labels.join(" · ") || "执行过程"}</span>
        <span className="msg-steps__count">{steps.length} 步</span>
      </summary>
      <ul className="msg-steps__list">
        {steps.map((step, index) => {
          const running = pending && index === steps.length - 1;
          const label = toolLabel(step.action);
          const isOpen = expanded.has(index);
          const input = step.input ?? "";
          const output = step.output ?? "";
          const hasDetail = input !== "" || output !== "";
          // 真实工具调用（有输入/输出）即使 <1ms 也展示耗时；阶段事件不展示。
          const duration = hasDetail && (step.durationMs ?? 0) <= 0
            ? "<1 ms"
            : formatDuration(step.durationMs);
          return (
            <li
              key={index + "-" + step.action}
              className={
                "msg-step" +
                (isOpen ? " is-open" : "") +
                (step.agent !== undefined && step.agent !== "" ? " msg-step--sub" : "") +
                (running ? " msg-step--running" : "")
              }
            >
              <button
                type="button"
                className="msg-step__head"
                onClick={() => toggle(index)}
                disabled={!hasDetail}
                aria-expanded={hasDetail ? isOpen : undefined}
                title={hasDetail ? "展开查看输入 / 输出 / 耗时" : label}
              >
                <span className="msg-step__icon" aria-hidden="true">
                  <StepIcon tone={stepTone(label)} />
                </span>
                <span className="msg-step__no">{String(step.step || index + 1).padStart(2, "0")}</span>
                <span className="msg-step__label">
                  {step.agent !== undefined && step.agent !== "" ? "子代理·" + step.agent + " · " : ""}
                  {label}
                </span>
                {step.query !== "" && (
                  <span className="msg-step__query" title={step.query}>
                    {step.query}
                  </span>
                )}
                {duration !== "" && <span className="msg-step__duration">{duration}</span>}
                <span className="msg-step__status">{running ? "执行中…" : "✓"}</span>
                {hasDetail && (
                  <span className={isOpen ? "msg-step__chevron is-open" : "msg-step__chevron"} aria-hidden="true">
                    ▾
                  </span>
                )}
              </button>
              {isOpen && hasDetail && (
                <div className="msg-step__detail">
                  {input !== "" && (
                    <div className="msg-step__block">
                      <span className="msg-step__block-label">输入</span>
                      <pre>{input}</pre>
                    </div>
                  )}
                  {output !== "" && (
                    <div className="msg-step__block">
                      <span className="msg-step__block-label">输出</span>
                      <pre>{output}</pre>
                    </div>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </details>
  );
});

/** 用量数字的紧凑展示：1234 → 1.2k，12345 → 12k，<1000 原样。 */
function formatTokenCount(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return "0";
  if (value < 1000) return String(Math.round(value));
  const scaled = value / 1000;
  return `${scaled >= 10 ? Math.round(scaled) : scaled.toFixed(1)}k`;
}

/** assistant 消息底部的 token 脚注（无 usage 不渲染）。 */
function UsageFootnote({
  usage,
}: {
  usage: TokenUsage | null | undefined;
}): React.JSX.Element | null {
  if (usage === null || usage === undefined) return null;
  const input = usage.inputTokens ?? 0;
  const output = usage.outputTokens ?? 0;
  const cached = usage.cachedTokens ?? 0;
  const total = usage.totalTokens ?? input + output;
  if (input + output + total <= 0) return null;
  const cacheRate = input > 0 ? Math.round((cached / input) * 100) : 0;
  return (
    <p
      className="msg-usage"
      title={`本轮 token 用量（含工具轮次与子代理聚合）${cached > 0 ? ` · 缓存命中 ${cached}（${cacheRate}%）` : ""}`}
    >
      tokens：输入 {formatTokenCount(input)} · 输出 {formatTokenCount(output)}
      {cached > 0 ? ` · 缓存命中 ${formatTokenCount(cached)}（${cacheRate}%）` : ""} · 合计
      {" "}
      {formatTokenCount(total)}
    </p>
  );
}

/** 子代理运行记录脚注：次数 / 总耗时 / 步数 / token（无记录不渲染）。 */
function AgentRunFootnote({
  runs,
}: {
  runs: AgentRunStat[] | undefined;
}): React.JSX.Element | null {
  if (runs === undefined || runs.length === 0) return null;
  const grouped = new Map<
    string,
    { count: number; ms: number; steps: number; tokens: number; failed: number }
  >();
  for (const run of runs) {
    const item = grouped.get(run.agent) ?? { count: 0, ms: 0, steps: 0, tokens: 0, failed: 0 };
    item.count += 1;
    item.ms += run.durationMs;
    item.steps += run.steps;
    item.tokens +=
      run.usage?.totalTokens ?? (run.usage?.inputTokens ?? 0) + (run.usage?.outputTokens ?? 0);
    if (!run.ok) item.failed += 1;
    grouped.set(run.agent, item);
  }
  const parts = Array.from(grouped.entries()).map(([agent, item]) => {
    const tokens = item.tokens > 0 ? ` · ${formatTokenCount(item.tokens)} tok` : "";
    const failed = item.failed > 0 ? ` · ${item.failed} 次失败` : "";
    return `${agent} ${item.count} 次 · ${(item.ms / 1000).toFixed(1)}s · ${item.steps} 步${tokens}${failed}`;
  });
  return (
    <p className="msg-agents" title="子代理运行记录（次数 · 总耗时 · 步数 · token）">
      子代理：{parts.join("；")}
    </p>
  );
}

function SourceChips({ sources }: { sources: ChatSource[] }): React.JSX.Element | null {
  if (sources.length === 0) return null;
  return (
    <div className="msg-sources">
      {sources.map((source, index) => (
        <button
          key={`${source.bvid}-${index}`}
          type="button"
          className="ws-chip"
          title={source.pageTitle !== "" ? `${source.title} · ${source.pageTitle}` : source.title}
          onClick={() => void openUrl(source.url)}
        >
          【{source.title}】
        </button>
      ))}
    </div>
  );
}

/** 用户消息行：hover 出「编辑 / 复制」；编辑态是行内 textarea + 重发。 */
const UserRow = memo(function UserRow({
  message,
  onEditResend,
}: {
  message: UiMessage;
  onEditResend: (messageId: string, text: string) => void;
}): React.JSX.Element {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [copied, setCopied] = useState(false);

  function commit(): void {
    const text = draft.trim();
    if (text === "") return;
    setEditing(false);
    onEditResend(message.id, text);
  }

  if (editing) {
    return (
      <div className="msg-row msg-row--user" data-chat-anchor={message.id}>
        <div className="user-edit">
          <textarea
            className="cfg-input user-edit__input"
            value={draft}
            rows={3}
            autoFocus
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                event.preventDefault();
                commit();
              }
              if (event.key === "Escape") setEditing(false);
            }}
          />
          <div className="user-edit__actions">
            <button type="button" className="button" onClick={() => setEditing(false)}>
              取消
            </button>
            <button
              type="button"
              className="button button--primary"
              disabled={draft.trim() === ""}
              onClick={commit}
            >
              发送
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="msg-row msg-row--user" data-chat-anchor={message.id}>
      <div className="bubble bubble--user">
        <LinkifiedText text={message.content} />
      </div>
      <div className="msg-user__actions">
        <button
          type="button"
          className="icon-button"
          aria-label="编辑并重新发送"
          title="编辑并重新发送"
          onClick={() => {
            setDraft(message.content);
            setEditing(true);
          }}
        >
          <PencilGlyph />
        </button>
        <button
          type="button"
          className="icon-button"
          aria-label={copied ? "已复制" : "复制"}
          title={copied ? "已复制" : "复制"}
          onClick={() => {
            void copyToClipboard(message.content).then((ok) => {
              if (!ok) return;
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1500);
            });
          }}
        >
          {copied ? <CheckGlyph /> : <CopyGlyph />}
        </button>
      </div>
    </div>
  );
});

/** 助手消息的操作按钮（复制 / 重新生成 / 重试）。 */
function AssistantActions({
  message,
  canRegenerate,
  onRegenerate,
  onRetry,
  align = "end",
}: {
  message: UiMessage;
  canRegenerate: boolean;
  onRegenerate: (messageId: string) => void;
  onRetry: (messageId: string) => void;
  /** 默认右对齐；卡片之后的那组用左对齐。 */
  align?: "start" | "end";
}): React.JSX.Element {
  const [copied, setCopied] = useState(false);
  return (
    <div
      className={
        align === "start"
          ? "msg-assistant__actions msg-assistant__actions--start"
          : "msg-assistant__actions"
      }
    >
      {message.status === "completed" && message.content.trim() !== "" && (
        <button
          type="button"
          className="icon-button"
          aria-label={copied ? "已复制" : "复制"}
          title={copied ? "已复制" : "复制"}
          onClick={() => {
            void copyToClipboard(message.content).then((ok) => {
              if (!ok) return;
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1500);
            });
          }}
        >
          {copied ? <CheckGlyph /> : <CopyGlyph />}
        </button>
      )}
      {message.status === "completed" && canRegenerate && (
        <button
          type="button"
          className="icon-button"
          aria-label="重新生成"
          title="重新生成这条回答（会替换旧回答）"
          onClick={() => onRegenerate(message.id)}
        >
          <RefreshGlyph />
        </button>
      )}
      {message.status === "failed" && (
        <button
          type="button"
          className="icon-button"
          aria-label="重试"
          title="重试"
          onClick={() => onRetry(message.id)}
        >
          <RefreshGlyph />
        </button>
      )}
    </div>
  );
}

/** 单行消息：memo 化——流式时只有最后一条的对象引用在变，其余行零开销。 */
const MessageRow = memo(
  function MessageRow({
    message,
    showCursor,
    liveAgent,
    interactionLocked,
    canRegenerate,
    onRetry,
    onRegenerate,
    onEditResend,
    onAnswerInteraction,
    hideActions = false,
  }: {
    message: UiMessage;
    showCursor: boolean;
    liveAgent: LiveAgentStatus | null;
    /** 已有新一轮在跑：交互卡片暂不可作答（memo 比较器需感知，避免旧闭包）。 */
    interactionLocked: boolean;
    /** 是否允许重新生成这条回答（仅最后一条已完成的助手消息）。 */
    canRegenerate: boolean;
    onRetry: (messageId: string) => void;
    onRegenerate: (messageId: string) => void;
    onEditResend: (messageId: string, text: string) => void;
    onAnswerInteraction: (messageId: string, text: string) => void;
    /** 由列表末尾统一渲染操作按钮时，隐藏行内按钮。 */
    hideActions?: boolean;
  }): React.JSX.Element {
    return message.role === "user" ? (
      <UserRow message={message} onEditResend={onEditResend} />
    ) : (
      <div className="msg-row msg-row--assistant">
        <div
          className={
            message.status === "failed" ? "assistant-block assistant-block--error" : "assistant-block"
          }
        >
          {message.status === "pending" && liveAgent !== null && (
            <div className="agent-live" role="status">
              <span className="agent-live__dot" aria-hidden="true" />
              {liveAgent.name !== "" && (
                <span className="agent-live__name">{liveAgent.name}</span>
              )}
              <span className="agent-live__action">
                {liveAgent.step > 0 ? `第 ${liveAgent.step} 步 · ` : ""}
                {liveAgent.action}
              </span>
            </div>
          )}
          {message.steps.length > 0 && (
            <StepLog steps={message.steps} pending={message.status === "pending"} />
          )}
          {message.interaction !== undefined && (
            <InteractionCard
              payload={message.interaction.payload}
              answered={message.interaction.answered}
              locked={interactionLocked || message.status === "pending"}
              onAnswer={(text) => onAnswerInteraction(message.id, text)}
            />
          )}
          {message.reasoning !== undefined && message.reasoning.trim() !== "" && (
            <ReasoningBlock
              reasoning={message.reasoning}
              pending={message.status === "pending"}
              hasContent={message.content !== ""}
            />
          )}
          {message.content.trim() === "" && message.status === "pending" ? (
            <span className="typing-dots" aria-label="正在思考">
              <i />
              <i />
              <i />
            </span>
          ) : message.content.trim() === "" ? (
            // 完成/失败但没有任何正文：兜底说明，避免空白气泡。
            <p className="msg-fallback">{emptyAssistantFallback(message.steps.length)}</p>
          ) : (
            ((): React.JSX.Element => {
              // 工具调用协议/参数泄漏：替换为提示文案，不把原始标记当答案渲染。
              const content = sanitizeAssistantContent(message.content);
              if (content !== message.content) {
                return <p className="msg-fallback">{content}</p>;
              }
              // 澄清协议命中 → 静态展示卡片（可点选候选在输入框上方）。
              const clarify = parseClarify(message.content);
              if (clarify !== null) {
                return <ClarifyCard payload={clarify} />;
              }
              return <MarkdownContent content={message.content} streaming={showCursor} />;
            })()
          )}
          {message.status === "failed" && message.error !== "" && (
            <p className="error-text">{message.error}</p>
          )}
          {message.artifacts !== undefined && message.artifacts.length > 0 && (
            <ArtifactList artifacts={message.artifacts} />
          )}
          <SourceChips sources={message.sources} />
          <UsageFootnote usage={message.usage} />
          <AgentRunFootnote runs={message.agentRuns} />
          {!hideActions &&
            (message.status === "failed" ||
              (message.status === "completed" &&
                (canRegenerate || message.content.trim() !== ""))) && (
              <AssistantActions
                message={message}
                canRegenerate={canRegenerate}
                onRegenerate={onRegenerate}
                onRetry={onRetry}
              />
            )}
        </div>
      </div>
    );
  },
  (a, b) =>
    a.message === b.message &&
    a.showCursor === b.showCursor &&
    a.liveAgent === b.liveAgent &&
    a.interactionLocked === b.interactionLocked &&
    a.canRegenerate === b.canRegenerate &&
    a.hideActions === b.hideActions,
);

export interface PlanStepView {
  desc: string;
  status: string;
  note: string;
}

export interface LiveAgentStatus {
  /** 展示名（含子代理标注）。 */
  name: string;
  /** 正在执行的动作描述。 */
  action: string;
  step: number;
}

/** 统一空态：一个对话入口，产物统一进文件库。 */
const EMPTY_COPY = {
  kicker: "MINDBASE · 本地知识库",
  title: "一个对话框，什么都能做",
  text: "直接说要什么——查资料、写 Word/PPT/Excel、做代码、整理笔记；核心 Agent 会派生合适的子代理去做，成品统一进「文件库」。",
  suggestions: [
    "帮我把最近的项目经历整理成一份简历（Word）",
    "做一个 8 页的产品介绍 PPT",
    "知识库里关于检索的内容，总结成一份 Markdown",
  ],
};

interface MessageListProps {
  messages: UiMessage[];
  /** True while a turn is streaming — drives the typing cursor + autoscroll. */
  busy: boolean;
  /** 对话进行中的实时 agent 状态（谁在干活/正在做什么）；null = 空闲。 */
  liveAgent: LiveAgentStatus | null;
  /** 额外的滚动容器类。 */
  className?: string;
  onSuggestion: (text: string) => void;
  /** 重试一条失败的回复（沿用其上方用户消息重新生成）。 */
  onRetry: (messageId: string) => void;
  /** 重新生成最后一条已完成的回答。 */
  onRegenerate: (messageId: string) => void;
  /** 编辑一条用户消息并重新发送（丢弃其后所有消息）。 */
  onEditResend: (messageId: string, text: string) => void;
  /** 交互卡片作答：文本作为下一条用户消息发送。 */
  onAnswerInteraction: (messageId: string, text: string) => void;
  /** 消息流末尾的附加内容（例如本轮「已编辑文件」卡片）。 */
  footer?: React.ReactNode;
}

function MessageList({
  messages,
  busy,
  liveAgent,
  className = "",
  onSuggestion,
  onRetry,
  onRegenerate,
  onEditResend,
  onAnswerInteraction,
  footer,
}: MessageListProps): React.JSX.Element {
  const scrollRef = useRef<HTMLDivElement>(null);
  const prevCountRef = useRef(0);
  // 用户意图：只有停留在底部时才跟随流式输出；手动向上翻后不再自动滚动。
  const stickToBottomRef = useRef(true);
  const lastSignatureRef = useRef("");

  useEffect(() => {
    const node = scrollRef.current;
    if (node === null) return;
    const count = messages.length;
    const prevCount = prevCountRef.current;
    prevCountRef.current = count;
    // 历史一次性载入（含切换会话）/ 用户发出新消息：无条件落到底端——
    // 最新消息即阅读起点；其余情况仅在本就贴近底部时跟随流式追加，
    // 向上回看绝不被拽回。注意 React 批处理会把乐观 user 气泡与
    // assistant 占位合成一次提交，所以要检测「新插入的首条是否为 user」。
    const historyLoaded = prevCount === 0 && count > 1;
    const userSent = count > prevCount && messages[prevCount]?.role === "user";
    if (historyLoaded || userSent) {
      stickToBottomRef.current = true;
      node.scrollTop = node.scrollHeight;
      return;
    }
    // 思考内容增长只滚动思考组件本身，不拽动对话；只有正文/步骤变化才跟随。
    const last = messages[count - 1];
    const signature = last === undefined ? "" : last.id + ":" + last.content.length + ":" + last.steps.length + ":" + last.status;
    const onlyReasoning = signature === lastSignatureRef.current;
    lastSignatureRef.current = signature;
    if (!onlyReasoning && stickToBottomRef.current) node.scrollTop = node.scrollHeight;
  }, [messages]);

  // 滚动意图：离底部超过 40px 视为「在回看」，回到底部附近则恢复跟随。
  //
  // 注意：空会话首屏渲染的是另一个容器，mount 时 scrollRef 还是 null；如果只在
  // mount 挂一次监听，消息到来后新容器就永远没有监听器，stick 会一直是 true，
  // 表现为「生成中无法往上滑」。这里以「是否已有消息」为依赖，切到消息容器后重挂。
  const hasMessages = messages.length > 0;
  useEffect(() => {
    const node = scrollRef.current;
    if (node === null) return;
    const onScroll = (): void => {
      const distance = node.scrollHeight - node.scrollTop - node.clientHeight;
      stickToBottomRef.current = distance < 40;
    };
    node.addEventListener("scroll", onScroll, { passive: true });
    return () => node.removeEventListener("scroll", onScroll);
  }, [hasMessages]);

  if (messages.length === 0) {
    if (busy) {
      return (
        <div className={`msg-scroll msg-list mode-in ${className}`.trim()}>
          <div className="msg-row msg-row--assistant">
            <div className="assistant-block">
              <div className="agent-live" role="status">
                <span className="agent-live__dot" aria-hidden="true" />
                {liveAgent !== null && (
                  <>
                    {liveAgent.name !== "" && (
                      <span className="agent-live__name">{liveAgent.name}</span>
                    )}
                    <span className="agent-live__action">
                      {liveAgent.step > 0 ? `第 ${liveAgent.step} 步 · ` : ""}
                      {liveAgent.action}
                    </span>
                  </>
                )}
                {liveAgent === null && (
                  <span className="agent-live__action">正在恢复执行现场…</span>
                )}
              </div>
              <span className="typing-dots" aria-label="正在运行">
                <i />
                <i />
                <i />
              </span>
            </div>
          </div>
        </div>
      );
    }
    return (
      <div className={`msg-scroll chat-empty mode-in ${className}`.trim()}>
        <p className="chat-empty__kicker">{EMPTY_COPY.kicker}</p>
        <h2 className="chat-empty__title">{EMPTY_COPY.title}</h2>
        <p className="chat-empty__text">{EMPTY_COPY.text}</p>
        <div className="chat-empty__suggestions">
          {EMPTY_COPY.suggestions.map((text) => (
            <button key={text} type="button" className="suggest-chip" onClick={() => onSuggestion(text)}>
              {text}
            </button>
          ))}
        </div>
      </div>
    );
  }

  const lastMessage = messages[messages.length - 1];
  const lastAssistant = [...messages].reverse().find((message) => message.role === "assistant");
  const canRegenerate = !busy && lastAssistant !== undefined && lastAssistant.status === "completed";
  const showCursor =
    busy && lastMessage !== undefined && lastMessage.role === "assistant" && lastMessage.status === "pending";

  return (
    <div className={`msg-scroll mode-in ${className}`.trim()} ref={scrollRef}>
      <div className="msg-list">
        {messages.map((message) => (
          <MessageRow
            key={message.id}
            message={message}
            showCursor={showCursor && message === lastMessage}
            liveAgent={message === lastMessage ? liveAgent : null}
            interactionLocked={busy}
            canRegenerate={canRegenerate && message === lastAssistant}
            onRetry={onRetry}
            onRegenerate={onRegenerate}
            onEditResend={onEditResend}
            onAnswerInteraction={onAnswerInteraction}
            hideActions={footer !== undefined && message === lastAssistant}
          />
        ))}
        {footer}
        {footer !== undefined && lastAssistant !== undefined && (
          <AssistantActions
            message={lastAssistant}
            canRegenerate={canRegenerate}
            onRegenerate={onRegenerate}
            onRetry={onRetry}
            align="start"
          />
        )}
      </div>
    </div>
  );
}

export default MessageList;
