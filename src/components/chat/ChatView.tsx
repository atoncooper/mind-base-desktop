/**
 * 对话工作区（默认主页）：左侧会话历史 + 右侧流式聊天。
 *
 * 状态机：draft（activeId=null，首条消息时才真正建会话）→ 发送后乐观插入
 * user 气泡与 pending assistant 气泡，Channel 事件逐 delta 追加、更新来源，
 * done 固化 msgId / error 标失败。切换会话通过 runToken 丢弃在途事件——
 * 后端照常落库，切回时 history 即权威数据。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ClipboardEvent as ReactClipboardEvent,
  DragEvent as ReactDragEvent,
} from "react";
import {
  chatAsk,
  createSession,
  deleteSession,
  listFileEdits,
  workspaceGitChanges,
  type ChatFileEdit,
  getHistory,
  getLiveChatState,
  listSessions,
  renameSession,
  setSessionWorkspace,
  stopChat,
  newTopic,
} from "../../lib/chat";
import type {
  ChatEvent,
  ChatMessageRow,
  ChatSessionRow,
  LiveChatState,
} from "../../lib/chat";
import {
  CHAT_IMAGE_MAX_COUNT,
  CHAT_IMAGE_MAX_TOTAL_BYTES,
  createImageAttachment,
  formatImageSize,
  imageDisplayName,
  pickImageFiles,
  readImageAsDataUrl,
  totalImageBytes,
  validateImageFile,
  type ChatImageAttachment,
} from "../../lib/chat-images";
import { open as pickFolder } from "@tauri-apps/plugin-dialog";
import {
  listWorkspaces,
  openWorkspace,
  removeWorkspace,
  type WorkspaceRow,
} from "../../lib/workspaces";
import type { PendingJump } from "../../lib/router";
import { RESEARCH_HASH, navigate } from "../../lib/router";
import {
  STAGE_LABELS,
  getResearchProject,
  listResearchProjects,
  type ResearchProject,
} from "../../lib/research";
import {
  getActiveResearchProjectId,
  notifyResearchDataChanged,
  setActiveResearchProject,
  subscribeResearchContext,
  takePendingResearchPrompt,
  takeResearchNewChatFlag,
} from "../../lib/research-context";
import ModelPicker from "./ModelPicker";
import { listSkills, type SkillMeta } from "../../lib/skills";
import { listAgentTasks } from "../../lib/harness";
import { toErrorMessage } from "../../lib/updater";
import type { StepView } from "../../lib/chat";
import { toolLabel } from "../../lib/tool-labels";
import { useToast } from "../../lib/toast";
import SessionSidebar from "./SessionSidebar";
import MessageList, { parseClarify, sanitizeAssistantContent } from "./MessageList";
import ChatHistoryRail from "./ChatHistoryRail";
import BackgroundTasks from "./BackgroundTasks";
import WorkspaceTreeDrawer from "./WorkspaceTreeDrawer";
import FilePreviewDrawer from "./FilePreviewDrawer";
import EditedFilesCard from "./EditedFilesCard";
import FileDiffDrawer from "./FileDiffDrawer";
import ChatUsageBar from "./ChatUsageBar";
import AgentActivityPanel from "./AgentActivityPanel";
import SummaryModal from "./SummaryModal";
import SkillMenu from "./SkillMenu";
import ImageAttachmentStrip from "./ImageAttachmentStrip";
import type { UiMessage } from "./MessageList";

import "./chat-google.css";

/** localStorage key remembering the sidebar fold across restarts. */
const RAIL_COLLAPSED_KEY = "mb.chat.rail-collapsed";
/** 记住最后打开的会话：切视图再回来仍落在同一个会话（便于恢复进行中的回合）。 */
const ACTIVE_SESSION_KEY = "mb.chat.active-session";
/** 记住选择的「提供方 + 模型」。 */
const MODEL_SELECTION_KEY = "mb.chat.model-selection";

/** 思考强度（1..4）持久化键。 */
const INTENSITY_KEY = "mb.chat.intensity";

/** 读取上次的强度（连续值 1.0–4.0）；损坏/越界回落到 2.0。 */
function loadIntensity(): number {
  const raw = window.localStorage.getItem(INTENSITY_KEY);
  const parsed = raw === null ? NaN : Number(raw);
  if (!Number.isFinite(parsed)) return 2;
  return Math.round(Math.min(4, Math.max(1, parsed)) * 100) / 100;
}


/** Harness tool names → 中文步骤标签. */
// 工具名 → 中文标签（与工具卡片共用一份映射）。

/** 纯文本进度（用于顶栏/子代理状态行）。 */
function stepText(action: string, query: string): string {
  const label = toolLabel(action);
  return query === "" ? label : `${label}：${query}`;
}

/** One Step event → 结构化步骤（详情可展开看输入/输出/耗时）。 */
function toStepView(
  action: string,
  query: string,
  details: { input?: string; output?: string; durationMs?: number; step?: number; agent?: string } = {},
): StepView {
  return {
    step: details.step ?? 0,
    action,
    query,
    input: details.input ?? "",
    output: details.output ?? "",
    durationMs: details.durationMs ?? 0,
    agent: details.agent,
  };
}

interface ChatViewProps {
  /** 命令面板的跨视图跳转请求；本视图消费后经 onPendingConsumed 归零。 */
  pending: PendingJump | null;
  onPendingConsumed: () => void;
}

/** 排队待发送的一条消息：文本 + 附件 dataUrl 快照（技能不随队列携带）。 */
interface QueuedMessage {
  id: string;
  text: string;
  images: string[];
}

/** Arrow-up glyph for the round send button (Gemini 式). */
function SendIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" aria-hidden="true">
      <path d="M12 19V6" strokeLinecap="round" />
      <path d="m6.5 11.5 5.5-5.5 5.5 5.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** 圆环加号：输入框旁的上传 / 附件入口。 */
function PlusIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
      <path d="M12 5v14M5 12h14" strokeLinecap="round" />
    </svg>
  );
}


/** Stop-square glyph for the interrupt button (shown while generating). */
function StopIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <rect x="7" y="7" width="10" height="10" rx="2" />
    </svg>
  );
}


/** 后端历史行 → 前端消息（历史与实时恢复共用同一映射）。 */
function historyToUiMessages(rows: ChatMessageRow[]): UiMessage[] {
  return rows.map((row) => ({
    id: row.msgId,
    role: row.role,
    content: row.role === "assistant" ? sanitizeAssistantContent(row.content) : row.content,
    reasoning: row.reasoning ?? "",
    status:
      row.status === "failed"
        ? "failed"
        : row.status === "pending"
          ? "pending"
          : "completed",
    sources: Array.isArray(row.sources) ? row.sources : [],
    error: row.error,
    steps: [],
    usage: row.usage ?? null,
  }));
}

/** 后端 live 快照 → 本地待完成消息（切回会话时恢复流式现场）。 */
function applyLiveSnapshot(
  state: LiveChatState,
  setters: {
    setMessages: React.Dispatch<React.SetStateAction<UiMessage[]>>;
  },
): void {
  setters.setMessages((prev) => {
    const next = [...prev];
    const steps: StepView[] = [
      ...state.steps.map((step) => toStepView(step.action, step.query, step)),
      ...state.subSteps.map((step) =>
        toStepView(step.action, step.query, { step: step.step, agent: step.agent }),
      ),
    ];
    const last = next[next.length - 1];
    if (last !== undefined && last.role === "assistant") {
      next[next.length - 1] = {
        ...last,
        status: "pending",
        content: sanitizeAssistantContent(state.answer),
        steps,
      };
    } else {
      next.push({
        id: `live-${state.sessionId}`,
        role: "assistant",
        content: sanitizeAssistantContent(state.answer),
        reasoning: "",
        status: "pending",
        sources: [],
        error: "",
        steps,
      });
    }
    return next;
  });
}

/** 项目目录取最后一段作为展示名。 */
function workspaceName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length === 0 ? path : parts[parts.length - 1];
}

/** 小文件夹图标（顶栏项目 chip 用）。 */
function FolderGlyph(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
      <path d="M3 7.5A2.5 2.5 0 0 1 5.5 5h3.2l2 2.2h7.8A2.5 2.5 0 0 1 21 9.7v7.8A2.5 2.5 0 0 1 18.5 20h-13A2.5 2.5 0 0 1 3 17.5z" />
    </svg>
  );
}

/** 团队图标：两个人形（顶栏入口）。 */
function TeamGlyph(): React.JSX.Element {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="6" cy="5" r="2.2" />
      <path d="M2.2 13c0-2.1 1.7-3.4 3.8-3.4S9.8 10.9 9.8 13" />
      <circle cx="11.6" cy="5.6" r="1.7" />
      <path d="M10 9.9c1.9-.2 3.6 1 3.6 3.1" />
    </svg>
  );
}

function ChatView({ pending, onPendingConsumed }: ChatViewProps): React.JSX.Element {
  const toast = useToast();
  const [sessions, setSessions] = useState<ChatSessionRow[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const mainRef = useRef<HTMLDivElement>(null);
  const [messages, setMessages] = useState<UiMessage[]>([]);
  // 对话进行中实时展示「现在是谁在干活」：step/subStep 事件驱动，收尾清空。
  const [liveAgent, setLiveAgent] = useState<{ name: string; action: string; step: number } | null>(
    null,
  );
  const [input, setInput] = useState("");
  /** 控制台当前绑定的科研项目（提示条 + 本轮 system 上下文）。 */
  const [researchProject, setResearchProject] = useState<ResearchProject | null>(null);
  // 新建菜单里的科研项目清单（懒加载，失败静默）。
  const [researchOptions, setResearchOptions] = useState<Array<{ id: string; title: string }>>([]);
  const [busy, setBusy] = useState(false);
  // True between pressing 停止 and the turn actually finishing.
  const [stopping, setStopping] = useState(false);
  // Crosses into applyEvent so the done frame can mark the manual interrupt.
  const interruptRequestedRef = useRef(false);
  const [loadError, setLoadError] = useState("");
  // 新建对话弹窗 + 尚未落库的草稿绑定目录（首条消息创建会话时带上）。
  const [draftWorkspace, setDraftWorkspace] = useState<string | null>(null);
  // 新建草稿时绑定的科研项目（创建会话时写入 chat_sessions）。
  const [draftResearch, setDraftResearch] = useState<string | null>(null);
  // 本会话修改过的文件（工作区 / 科研项目对话展示）。
  const [fileEdits, setFileEdits] = useState<ChatFileEdit[]>([]);
  // 右侧代码查看器当前打开的文件。
  const [diffFile, setDiffFile] = useState<string | null>(null);
  // 打开过的项目文件夹（Codex 式工作区列表）。
  const [workspaces, setWorkspaces] = useState<WorkspaceRow[]>([]);
  // 顶栏工作区菜单（常驻入口：窄窗侧栏被收起时也能换工作区）。
  const [wsMenuOpen, setWsMenuOpen] = useState(false);
  const [collapsed, setCollapsed] = useState<boolean>(
    () => window.localStorage.getItem(RAIL_COLLAPSED_KEY) === "1",
  );
  // 打开中的会话总结弹窗（null = 关闭）。
  const [summaryTarget, setSummaryTarget] = useState<{ id: string; title: string } | null>(null);
  // Agent 活动面板（当前对话子代理 + 收藏夹 + 后台任务）。
  const [agentPanelOpen, setAgentPanelOpen] = useState(false);
  // 工作区目录树抽屉（右侧滑出）。
  const [treeOpen, setTreeOpen] = useState(false);
  // 文件预览（左侧抽屉）；与右侧目录树可同时打开。
  const [previewPath, setPreviewPath] = useState<string | null>(null);
  // 对话内正在运行的子代理（agent 名 → 最近动作）；主助手不显示身份。
  const [agentRuns, setAgentRuns] = useState<Record<string, { action: string; step: number }>>({});
  // 本挂载实例正在流式的会话（用于判断是否需要从后端恢复现场）。
  const streamingSessionRef = useRef<string | null>(null);
  // 运行中的后台任务数量：只有 >0 时才显示 Agent 活动入口。
  const [bgActive, setBgActive] = useState(0);
  // 对话提供方选择：null = 跟随 API 设置的默认；已配置密钥的对话类提供方才可选。
  const [chatProvider, setChatProvider] = useState<string | null>(null);
  // 本轮使用的具体模型（null = 跟随该提供方在「模型配置」里的模型）。
  const [chatModel, setChatModel] = useState<string | null>(null);
  // 思考强度（1=轻 … 4=极致）：影响本轮步数预算与提示词。
  const [intensity, setIntensity] = useState<number>(() => loadIntensity());

  // 技能：全量清单（菜单数据源）、"/" 菜单状态（query=过滤词 + 高亮下标）、
  // 已附加技能（发送时强制注入本轮，发送后清空）。
  const [allSkills, setAllSkills] = useState<SkillMeta[]>([]);
  useEffect(() => {
    let cancelled = false;
    void listResearchProjects().then(
      (projects) => {
        if (!cancelled) {
          setResearchOptions(projects.map((project) => ({ id: project.id, title: project.title })));
        }
      },
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, []);
  const [skillMenu, setSkillMenu] = useState<{ query: string; index: number } | null>(null);
  const [attachedSkill, setAttachedSkill] = useState<SkillMeta | null>(null);
  // 本轮待发送的图片附件（选择 / 粘贴 / 拖拽统一走 addImageFiles）：发送成功
  // 后清空、失败保留让用户可直接重发；生成中禁用增删（按钮 / 删除键置灰）。
  const [pendingImages, setPendingImages] = useState<ChatImageAttachment[]>([]);
  const [imageError, setImageError] = useState("");
  const [imageDragActive, setImageDragActive] = useState(false);
  const imageInputRef = useRef<HTMLInputElement>(null);
  // 生成中继续发送的消息进入队列：当前回合结束后按顺序自动发送。
  const [queue, setQueue] = useState<QueuedMessage[]>([]);
  const queueRef = useRef<QueuedMessage[]>([]);
  const queueNoticeTimer = useRef<number | null>(null);
  const [queueNotice, setQueueNotice] = useState("");
  // 是否有一轮对话正在执行（state busy 只用于 UI；队列续发需要同步标记）。
  const runningRef = useRef(false);
  // 离开对话视图（卸载）后不再续发队列，避免在用户看不到的地方发消息。
  const mountedRef = useRef(true);
  // dragenter/dragleave 在嵌套子元素间会成对抖动，用计数抵消后再收高亮。
  const imageDragDepth = useRef(0);

  // 恢复上次选择的「提供方 + 模型」（localStorage；跨会话保留）。
  useEffect(() => {
    try {
      const raw = window.localStorage.getItem(MODEL_SELECTION_KEY);
      if (raw === null) return;
      const parsed = JSON.parse(raw) as { provider?: string | null; model?: string | null };
      if (typeof parsed.provider === "string" && parsed.provider !== "") setChatProvider(parsed.provider);
      if (typeof parsed.model === "string" && parsed.model !== "") setChatModel(parsed.model);
    } catch {
      // 损坏的本地记录直接忽略。
    }
  }, []);



  // 选择变化即持久化，刷新 / 重启后仍是同一个模型。
  useEffect(() => {
    try {
      window.localStorage.setItem(INTENSITY_KEY, String(intensity));
    } catch {
      // 隐私模式写不进去也不影响本轮。
    }
  }, [intensity]);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        MODEL_SELECTION_KEY,
        JSON.stringify({ provider: chatProvider, model: chatModel }),
      );
    } catch {
      // 隐私模式写不进去也不影响本轮选择。
    }
  }, [chatProvider, chatModel]);



  // Bumped on session switch / new draft; in-flight events with a stale
  // token are dropped (the backend finishes persisting regardless).
  const runToken = useRef(0);
  const localCounter = useRef(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  // 队列续发发生在上一轮 runTurn 的 finally 里，闭包中的 activeId 可能还是
  // 旧值（首条消息刚建会话时尤其明显）：用 ref 读最新会话 id。
  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;

  // 科研控制台只负责项目状态；主聊天跟随“当前项目”，控制台切换后重挂即同步。
  useEffect(() => {
    let cancelled = false;
    const sync = (): void => {
      const id = getActiveResearchProjectId();
      if (id === null) {
        setResearchProject(null);
        return;
      }
      void getResearchProject(id).then(
        (detail) => {
          if (!cancelled) setResearchProject(detail.project);
        },
        () => {
          if (!cancelled) {
            setResearchProject(null);
            setActiveResearchProject(null);
          }
        },
      );
    };
    sync();
    const unsubscribe = subscribeResearchContext(sync);
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  // 控制台“在主对话中讨论”带过来的一次性草稿：填入输入框，不自动发送。
  useEffect(() => {
    const prompt = takePendingResearchPrompt();
    if (prompt !== null && prompt.trim() !== "") {
      setInput(prompt);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, []);
  // MessageRow 是 memo 行，会缓存交互卡作答那次渲染的闭包：作答必须读最新
  // 的 send / busy，否则回合收尾的旧闭包（busy=true）会让点击静默失效。
  const sendRef = useRef<(text?: string) => Promise<void>>(async () => undefined);
  const busyRef = useRef(false);

  // 队列提示定时器 / 卸载后的队列续发清理。
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      queueRef.current = [];
      if (queueNoticeTimer.current !== null) window.clearTimeout(queueNoticeTimer.current);
    };
  }, []);

  // 空闲兜底续发：会话切换后旧回合 token 失效（finally 不再 drain），
  // 但用户随后又排队的新消息仍应在下一帧继续发送。
  useEffect(() => {
    if (!busy && queueRef.current.length > 0) drainQueue();
  }, [busy, queue.length]);

  // Auto-grow the composer with its content; past 200px it stays fixed and scrolls.
  useEffect(() => {
    const el = inputRef.current;
    if (el === null) return;
    el.style.height = "auto";
    const next = Math.min(el.scrollHeight, 200);
    el.style.height = `${next}px`;
    el.style.overflowY = el.scrollHeight > 200 ? "auto" : "hidden";
  }, [input]);

  // 薄入口页（简历/PPT）经 sessionStorage 带来的草稿：mount 时取走一次，
  // 预填进输入框（不自动发送——用户可能想先补充说明）。
  useEffect(() => {
    const draft = window.sessionStorage.getItem("mb-draft-input");
    if (draft === null || draft === "") return;
    window.sessionStorage.removeItem("mb-draft-input");
    setInput(draft);
    inputRef.current?.focus();
  }, []);

  // Persist the fold decision.
  useEffect(() => {
    window.localStorage.setItem(RAIL_COLLAPSED_KEY, collapsed ? "1" : "0");
  }, [collapsed]);

  // Ctrl/Cmd+B folds and unfolds the history rail, editor-style.
  useEffect(() => {
    function onKeyDown(event: KeyboardEvent): void {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "b") {
        event.preventDefault();
        setCollapsed((value) => !value);
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  useEffect(() => {
    let cancelled = false;
    void listWorkspaces().then(setWorkspaces, () => undefined);
    void listSessions().then(
      (rows) => {
        if (cancelled) return;
        setSessions(rows);
        // 从科研控制台进入：强制新开草稿，不接续上次的无关会话。
        if (takeResearchNewChatFlag()) return;
        // 点「对话」进入时自动落到最近的会话（列表首位）；但命令面板已
        // 指定目标会话时让位——pending effect 负责选中，避免竞态覆盖。
        if (pending?.kind === "open-session") return;
        // 优先回到上次停留的会话（切视图/重启后便于恢复进行中的回合），否则落最近会话。
        const stored = window.localStorage.getItem(ACTIVE_SESSION_KEY);
        const storedRow = stored === null ? undefined : rows.find((row) => row.chatSessionId === stored);
        if (storedRow !== undefined) selectSession(storedRow.chatSessionId);
        else if (rows.length > 0) selectSession(rows[0].chatSessionId);
      },
      (err) => {
        if (!cancelled) setLoadError(toErrorMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- mount 一次性引导，刻意只用初始闭包
  }, []);

  // 命令面板的跨视图跳转：打开指定会话 / 新建对话，消费后归零。
  // 注意：hashchange 异步于 setPending，本视图可能先收到发往其他视图的
  // pending——不属于本视图的 kind 必须原样放行，绝不能消费。
  useEffect(() => {
    if (pending === null) return;
    if (
      pending.kind !== "open-session" &&
      pending.kind !== "new-session" &&
      pending.kind !== "draft"
    ) {
      return;
    }
    if (pending.kind === "open-session" && pending.id !== "") {
      selectSession(pending.id);
    } else if (pending.kind === "new-session") {
      startDraft();
    } else if (pending.kind === "draft") {
      // 薄入口页（简历/PPT）把生成请求带进对话：切回草稿态并预填输入框。
      startDraft();
      setInput(pending.text);
      inputRef.current?.focus();
    }
    onPendingConsumed();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- pending 变化即消费一次
  }, [pending]);

  // "/" 菜单的过滤结果：只列启用项，名称或描述包含过滤词。
  const filteredSkills =
    skillMenu === null
      ? []
      : allSkills.filter((skill) => {
          if (!skill.enabled) return false;
          const query = skillMenu.query.trim().toLowerCase();
          return (
            query === "" ||
            skill.name.toLowerCase().includes(query) ||
            skill.description.toLowerCase().includes(query)
          );
        });
  const menuIndex =
    skillMenu === null ? 0 : Math.min(skillMenu.index, Math.max(filteredSkills.length - 1, 0));

  /** 选中技能 → 附加到下一轮发送（chip 可移除），清空 "/" 草稿。 */
  function pickSkill(skill: SkillMeta): void {
    setAttachedSkill(skill);
    setInput("");
    setSkillMenu(null);
    inputRef.current?.focus();
  }

  /**
   * 统一的图片入口（选择 / 粘贴 / 拖拽）：先按与后端相同的规则做前端预校验
   * （数量 ≤4、类型、单张 ≤5MB、合计 ≤15MB），再逐个读成 data URL。不合规
   * 的文件不加入，并在输入框上方给出中文原因。
   */
  async function addImageFiles(files: File[]): Promise<void> {
    if (busy || files.length === 0) return;
    let next = pendingImages;
    let error = "";
    for (const file of files) {
      if (next.length >= CHAT_IMAGE_MAX_COUNT) {
        error = `最多只能附带 ${CHAT_IMAGE_MAX_COUNT} 张图片（已选 ${next.length} 张）`;
        break;
      }
      const invalid = validateImageFile(file);
      if (invalid !== null) {
        error = `「${imageDisplayName(file)}」${invalid}`;
        continue;
      }
      if (totalImageBytes(next) + file.size > CHAT_IMAGE_MAX_TOTAL_BYTES) {
        error = `图片总大小不能超过 15MB（已选 ${formatImageSize(totalImageBytes(next))}）`;
        continue;
      }
      try {
        const dataUrl = await readImageAsDataUrl(file);
        next = [...next, createImageAttachment(file, dataUrl)];
        setPendingImages(next);
      } catch {
        error = `「${imageDisplayName(file)}」读取失败，请重试`;
      }
    }
    setImageError(error);
  }

  function hasFileDrag(event: ReactDragEvent<HTMLDivElement>): boolean {
    return Array.from(event.dataTransfer.types).includes("Files");
  }

  /** 拖拽悬停在输入区：高亮 + 阻止 webview 打开文件。 */
  function handleImageDragEnter(event: ReactDragEvent<HTMLDivElement>): void {
    if (!hasFileDrag(event)) return;
    event.preventDefault();
    imageDragDepth.current += 1;
    setImageDragActive(true);
  }

  function handleImageDragOver(event: ReactDragEvent<HTMLDivElement>): void {
    if (!hasFileDrag(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  }

  function handleImageDragLeave(event: ReactDragEvent<HTMLDivElement>): void {
    if (!hasFileDrag(event)) return;
    imageDragDepth.current = Math.max(0, imageDragDepth.current - 1);
    if (imageDragDepth.current === 0) setImageDragActive(false);
  }

  function handleImageDrop(event: ReactDragEvent<HTMLDivElement>): void {
    event.preventDefault();
    imageDragDepth.current = 0;
    setImageDragActive(false);
    if (busy) return;
    const dropped = Array.from(event.dataTransfer.files);
    const images = pickImageFiles(dropped);
    if (images.length === 0) {
      if (dropped.length > 0) setImageError("只能拖入图片文件（PNG / JPEG / WEBP / GIF）");
      return;
    }
    void addImageFiles(images);
  }

  /** 粘贴截图 / 从剪贴板复制的图片文件。 */
  function handleComposerPaste(event: ReactClipboardEvent<HTMLTextAreaElement>): void {
    if (busy) return;
    const clipboard = event.clipboardData;
    if (clipboard === null) return;
    const fromFiles = Array.from(clipboard.files);
    const fromItems = Array.from(clipboard.items)
      .filter((item) => item.kind === "file")
      .map((item) => item.getAsFile())
      .filter((file): file is File => file !== null);
    const images = pickImageFiles(fromFiles.length > 0 ? fromFiles : fromItems);
    if (images.length === 0) return;
    // 截图粘贴时剪贴板常同时带文字和图片，图片优先。
    event.preventDefault();
    void addImageFiles(images);
  }

  const patchLastAssistant = useCallback(
    (patch: Partial<UiMessage>) => {
      setMessages((prev) => {
        if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
        const next = [...prev];
        next[next.length - 1] = { ...next[next.length - 1], ...patch };
        return next;
      });
    },
    [],
  );

  /**
   * 交互卡作答：先标记该消息的卡片为已作答（只读），再把作答内容作为下一条
   * 用户消息发出——与手输走同一条 send 路径（会话创建/技能注入一致）。
   */
  const answerInteraction = useCallback((messageId: string, text: string): void => {
    if (busyRef.current) return;
    setMessages((prev) =>
      prev.map((message) =>
        message.id === messageId && message.interaction !== undefined
          ? { ...message, interaction: { ...message.interaction, answered: true } }
          : message,
      ),
    );
    void sendRef.current(text);
  }, []);

  // Codex 式澄清候选：最后一条消息是「已完成」的助手回复且命中澄清协议
  // 时，在输入框上方展示可点选的方向，点选即作为新消息发送。生成中 /
  // 用户已追问（最后一条是 user）时自动消失；✕ 可手动收起（同一问题
  // 不再弹出，换新问题会重新出现）。
  const lastMessage = messages[messages.length - 1];
  const clarify =
    !busy &&
    lastMessage !== undefined &&
    lastMessage.role === "assistant" &&
    lastMessage.status === "completed"
      ? parseClarify(lastMessage.content)
      : null;
  const clarifyKey = clarify === null ? "" : `${clarify.question}|${clarify.options.join("|")}`;
  const [dismissedClarifyKey, setDismissedClarifyKey] = useState("");
  const clarifyVisible = clarify !== null && dismissedClarifyKey !== clarifyKey;
  // Codex 式两段交互：点候选 = 选中（行高亮 + 填入输入框），发送仍走输入框
  // 的回车/按钮——用户在选中后还能改写内容。换新问题时选中态作废。
  const [picked, setPicked] = useState<{ key: string; index: number } | null>(null);
  const pickedIndex = clarifyVisible && picked !== null && picked.key === clarifyKey ? picked.index : -1;
  function pickClarifyOption(index: number, option: string): void {
    setPicked({ key: clarifyKey, index });
    setInput(option);
    inputRef.current?.focus();
  }

  // 窗口重新聚焦时刷新一次，避免卡片数字过期。
  useEffect(() => {
    function onFocus(): void {
      refreshFileEdits(activeIdRef.current);
    }
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 会话切换（含刷新后恢复）时加载已编辑文件；done 事件里也会再刷新一次。
  useEffect(() => {
    refreshFileEdits(activeId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId]);

  /** 刷新当前会话的「已编辑文件」清单：工作区优先用 git 改动，否则用工具层记录。 */
  function refreshFileEdits(sessionId: string | null, workspaceOverride?: string): void {
    if (sessionId === null) {
      setFileEdits([]);
      return;
    }
    const workspace =
      workspaceOverride ?? sessions.find((item) => item.chatSessionId === sessionId)?.workspaceDir ?? "";
    if (workspace !== "") {
      void workspaceGitChanges(workspace, sessionId).then(
        (rows) =>
          setFileEdits(
            rows.map((row) => ({ path: row.path, added: row.added, removed: row.removed, updatedAt: 0 })),
          ),
        () => setFileEdits([]),
      );
      return;
    }
    void listFileEdits(sessionId).then(setFileEdits, () => setFileEdits([]));
  }

  function selectSession(sessionId: string): void {
    if (sessionId === activeId) return;
    // 会话的科研绑定跟随切换：有绑定就切到该项目，没有则解除。
    refreshFileEdits(sessionId);
    const target = sessions.find((item) => item.chatSessionId === sessionId);
    if (target !== undefined) {
      if (target.researchProjectId !== "") setActiveResearchProject(target.researchProjectId);
      else setActiveResearchProject(null);
    }
    // 排队消息属于旧会话，切走即清空，避免自动发到新会话。
    clearQueue("切换会话");
    activeIdRef.current = sessionId;
    window.localStorage.setItem(ACTIVE_SESSION_KEY, sessionId);
    const token = ++runToken.current;
    setActiveId(sessionId);
    setMessages([]);
    void getHistory(sessionId).then(
      (rows) => {
        // 过期响应丢弃：快速连续切换会话时，慢的旧历史不得覆盖新会话。
        if (runToken.current !== token) return;
        setMessages(historyToUiMessages(rows));
        // 历史里若有 pending 助手消息，说明回合仍在后端运行：立刻恢复现场。
        if (rows.some((row) => row.status === "pending")) {
          void getLiveChatState(sessionId).then(
            (state) => {
              if (runToken.current !== token) return;
              if (state === null) {
                // 上次回合没有跑完就被中断（关应用 / 崩溃 / 后端已停止）：
                // 清掉 pending 状态，避免永久显示「生成中」。
                void stopChat(sessionId).catch(() => undefined);
                setMessages((prev) =>
                  prev.map((message) =>
                    message.role === "assistant" && message.status === "pending"
                      ? { ...message, status: "failed" as const, error: "上次生成已中断，可点重试重新生成" }
                      : message,
                  ),
                );
                return;
              }
              setBusy(true);
              setLiveAgent(state.liveAgent ?? null);
              applyLiveSnapshot(state, { setMessages });
            },
            () => undefined,
          );
        }
      },
      (err) => {
        if (runToken.current === token) setLoadError(toErrorMessage(err));
      },
    );
  }

  // 切走 / 切会话后恢复进行中的回合：轮询后端 live 快照，完成后回填历史。
  useEffect(() => {
    if (activeId === null) return;
    let cancelled = false;
    let hydrated = false;
    const tick = (): void => {
      if (cancelled) return;
      // 当前会话正由本组件的流式通道更新，无需轮询。
      if (streamingSessionRef.current === activeId) return;
      void getLiveChatState(activeId).then(
        (state) => {
          if (cancelled) return;
          if (state !== null) {
            hydrated = true;
            setBusy(true);
            setStopping(false);
            setLiveAgent(state.liveAgent ?? null);
            applyLiveSnapshot(state, { setMessages });
          } else if (hydrated) {
            hydrated = false;
            setBusy(false);
            setLiveAgent(null);
            
            void getHistory(activeId).then(
              (rows) => {
                if (!cancelled) setMessages(historyToUiMessages(rows));
              },
              () => undefined,
            );
          }
        },
        () => undefined,
      );
    };
    tick();
    const timer = window.setInterval(tick, 1200);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [activeId]);

  /** Draft state: an unnamed conversation created on the first message. */
  /** 新建对话并绑定科研项目（项目上下文是全局状态，切到该项目再开草稿）。 */
  function startResearchChat(projectId: string): void {
    setActiveResearchProject(projectId);
    startDraft();
    setDraftResearch(projectId);
  }

  function startDraft(workspace: string | null = null): void {
    // 新建草稿会切离当前会话，排队消息一并清空。
    clearQueue("新建对话");
    setFileEdits([]);
    setDraftWorkspace(workspace);
    setDraftResearch(null);
    activeIdRef.current = null;
    runToken.current += 1;
    window.localStorage.removeItem(ACTIVE_SESSION_KEY);
    setActiveId(null);
    setMessages([]);
  }

  async function removeSession(sessionId: string): Promise<void> {
    try {
      await deleteSession(sessionId);
      setSessions((prev) => prev.filter((session) => session.chatSessionId !== sessionId));
      if (activeId === sessionId) startDraft();
    } catch (err) {
      setLoadError(toErrorMessage(err));
    }
  }

  async function doRename(sessionId: string, title: string): Promise<void> {
    try {
      await renameSession(sessionId, title);
      setSessions((prev) =>
        prev.map((session) =>
          session.chatSessionId === sessionId ? { ...session, title } : session,
        ),
      );
    } catch (err) {
      setLoadError(toErrorMessage(err));
    }
  }

  // 后台任务轮询：仅用于「是否有 agent 在跑」的入口显隐（5s 一次，轻量）。
  useEffect(() => {
    let cancelled = false;
    const refresh = (): void => {
      void listAgentTasks().then(
        (rows) => {
          if (cancelled) return;
          setBgActive(
            rows.filter((task) => task.status === "running" || task.status === "pending").length,
          );
        },
        () => undefined,
      );
    };
    refresh();
    const timer = window.setInterval(refresh, 5000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, []);

  function applyEvent(event: ChatEvent): void {
    switch (event.type) {
      case "step":
        // 学术工具改动了项目数据 → 控制台/文献页下一次可见时刷新。
        if (event.action.startsWith("academic_")) notifyResearchDataChanged();
        // 主 agent 对用户透明：只显示进度，不暴露身份。
        setLiveAgent({ name: "", action: stepText(event.action, event.query), step: event.step });
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          next[next.length - 1] = {
            ...last,
            steps: [...last.steps, toStepView(event.action, event.query, event)],
          };
          return next;
        });
        break;
      case "plan":
        // 计划不再内联展示：agent 计划由顶栏「计划」面板读取（chat_live_agents）。
        break;
      case "subStep":
        setAgentRuns((prev) => ({
          ...prev,
          [event.agent]: { action: stepText(event.action, event.query), step: event.step },
        }));
        setLiveAgent({
          name: `${event.agent}（子代理）`,
          action: stepText(event.action, event.query),
          step: event.step,
        });
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          next[next.length - 1] = {
            ...last,
            steps: [
              ...last.steps,
              toStepView(event.action, event.query, { step: event.step, agent: event.agent }),
            ],
          };
          return next;
        });
        break;
      case "agentRun":
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          next[next.length - 1] = {
            ...last,
            agentRuns: [
              ...(last.agentRuns ?? []),
              {
                agent: event.agent,
                ok: event.ok,
                durationMs: event.durationMs,
                steps: event.steps,
                usage: event.usage ?? null,
              },
            ],
          };
          return next;
        });
        setAgentRuns((prev) => {
          const next = { ...prev };
          delete next[event.agent];
          return next;
        });
        break;
      case "reasoning":
        // 思考过程增量：追加到最后一条 assistant（仅思考模型会发）。
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          next[next.length - 1] = {
            ...last,
            reasoning: (last.reasoning ?? "") + event.content,
          };
          return next;
        });
        break;
      case "chunk":
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          next[next.length - 1] = { ...last, content: last.content + event.content };
          return next;
        });
        break;
      case "sources":
        patchLastAssistant({ sources: event.sources });
        break;
      case "usage":
        // token 用量帧：挂到本轮 pending 助手消息，done 时随消息保留。
        patchLastAssistant({ usage: event.usage });
        break;
      case "interact":
        // ask_user：本轮随即结束，交互卡挂到当前 pending 助手消息上，作答
        // 即作为下一条用户消息发送（applyEvent 不接管发送）。
        if (!event.interact) break;
        patchLastAssistant({
          interaction: { payload: event.interact, answered: false },
        });
        break;
      case "artifact": {
        // 本轮新生成的产物：按 path 去重后追加到当前助手消息。
        const incoming = Array.isArray(event.artifacts) ? event.artifacts : [];
        if (incoming.length === 0) break;
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          const existing = last.artifacts ?? [];
          const seen = new Set(existing.map((item) => item.path));
          const merged = [...existing];
          for (const item of incoming) {
            if (seen.has(item.path)) continue;
            seen.add(item.path);
            merged.push(item);
          }
          next[next.length - 1] = { ...last, artifacts: merged };
          return next;
        });
        break;
      }
      case "title":
        setSessions((prev) =>
          prev.map((session) =>
            session.chatSessionId === activeId ? { ...session, title: event.title } : session,
          ),
        );
        break;
      case "done":
        refreshFileEdits(activeIdRef.current);
        // A manual interrupt with zero streamed text would otherwise leave an
        // empty bubble — fill in the same marker the backend persists.
        setMessages((prev) => {
          if (prev.length === 0 || prev[prev.length - 1].role !== "assistant") return prev;
          const next = [...prev];
          const last = next[next.length - 1];
          next[next.length - 1] = {
            ...last,
            id: event.msgId,
            status: "completed",
            content: sanitizeAssistantContent(
              interruptRequestedRef.current && last.content.trim() === ""
                ? "（已手动中断本次生成）"
                : last.interaction !== undefined && last.content.trim() === ""
                  ? // 与后端落库的兜底文案一致：历史重载与实时表现相同。
                    "（已向你提问，请在上方卡片作答）"
                  : last.content,
            ),
          };
          return next;
        });
        interruptRequestedRef.current = false;
        setLiveAgent(null);
        setAgentRuns({});
        break;
      case "error":
        patchLastAssistant({ status: "failed", error: event.message });
        setLiveAgent(null);
        setAgentRuns({});
        
        break;
    }
  }

  // --- 消息队列 -----------------------------------------------------------

  function syncQueue(next: QueuedMessage[]): void {
    queueRef.current = next;
    setQueue(next);
  }

  /** 生成中发送：问题 + 当前附件快照入队，清空输入，等本轮结束自动发送。 */
  function enqueueMessage(text: string, images: string[]): void {
    localCounter.current += 1;
    syncQueue([
      ...queueRef.current,
      { id: `queued-${Date.now()}-${localCounter.current}`, text, images },
    ]);
    setQueueNotice("");
  }

  function removeQueued(id: string): void {
    syncQueue(queueRef.current.filter((item) => item.id !== id));
  }

  /** 清空队列（切换会话/新建草稿时调用，避免发到错误会话）。 */
  function clearQueue(reason?: string): void {
    const count = queueRef.current.length;
    syncQueue([]);
    if (count === 0 || reason === undefined) return;
    setQueueNotice("已清空 " + count + " 条排队消息（" + reason + "）");
    if (queueNoticeTimer.current !== null) window.clearTimeout(queueNoticeTimer.current);
    queueNoticeTimer.current = window.setTimeout(() => setQueueNotice(""), 4000);
  }

  /** 当前回合结束后继续发送队首消息（失败/中断也继续下一条）。 */
  function drainQueue(): void {
    if (runningRef.current || !mountedRef.current) return;
    const next = queueRef.current[0];
    if (next === undefined) return;
    syncQueue(queueRef.current.slice(1));
    void dispatch(next.text, next.images, {
      skillFolder: null,
      consumeSkill: false,
      fromQueue: true,
    });
  }

  /**
   * 发送一条消息（创建会话 → 乐观 user 气泡 → runTurn）。手动发送与队列
   * 续发共用；返回本轮是否成功完成（失败/中断为 false，不影响后续队列）。
   */
  async function dispatch(
    question: string,
    imageDataUrls: string[],
    options: { skillFolder: string | null; consumeSkill: boolean; fromQueue: boolean },
  ): Promise<boolean> {
    localCounter.current += 1;
    setLiveAgent({ name: "", action: "思考中…", step: 0 });

    // Resolve or create the target conversation first.
    let sid = activeIdRef.current;
    try {
      if (sid === null) {
        const created = await createSession(undefined, draftWorkspace, draftResearch);
      refreshFileEdits(created.chatSessionId, created.workspaceDir);
        sid = created.chatSessionId;
        activeIdRef.current = sid;
        setSessions((prev) => [created, ...prev]);
        setActiveId(sid);
      }
    } catch (err) {
      setLoadError(toErrorMessage(err));
      if (options.fromQueue) drainQueue();
      return false;
    }

    // Optimistic user bubble; the pending assistant placeholder lives in
    // runTurn so retry can reuse the exact same streaming path.
    const stamp = `${Date.now()}-${localCounter.current}`;
    setMessages((prev) => [
      ...prev,
      { id: `local-user-${stamp}`, role: "user", content: question, reasoning: "", status: "completed", sources: [], error: "", steps: [] },
    ]);
    return runTurn(sid, question, imageDataUrls, false, options.skillFolder, options.consumeSkill);
  }

  async function send(text?: string): Promise<void> {
    // 显式传入 text 的路径（澄清选项 / 交互卡作答）不携带输入框里暂存的图片：
    // 那些图片属于用户正在编辑的这一轮。
    const outgoingImages = text === undefined ? pendingImages : [];
    // 只附图片也可以发送：补一句默认问题（后端 chat_ask 要求问题非空）。
    const question =
      (text ?? input).trim() || (outgoingImages.length > 0 ? "请分析这张图片。" : "");
    if (question === "") return;

    // 生成中：问题与附件快照入队，清空输入/附件，当前回合结束后顺序发送。
    if (busyRef.current) {
      enqueueMessage(
        question,
        outgoingImages.map((image) => image.dataUrl),
      );
      setInput("");
      if (text === undefined) {
        setPendingImages([]);
        setImageError("");
      }
      return;
    }

    setInput("");
    const succeeded = await dispatch(
      question,
      outgoingImages.map((image) => image.dataUrl),
      {
        skillFolder: attachedSkill?.folder ?? null,
        consumeSkill: true,
        fromQueue: false,
      },
    );
    // 发送成功才清空附件；失败保留，用户可直接重试（图片不落库）。
    if (succeeded) {
      setPendingImages([]);
      setImageError("");
    }
  }

  // 每轮渲染把最新闭包交给交互卡（见 sendRef 注释）。
  sendRef.current = send;
  busyRef.current = busy;

  /**
   * 流式执行一轮对话：插入 pending 占位、消费事件、失败标记。
   * `imageDataUrls` 是本轮用户主动附带的图片（data URL，仅本轮上下文有效，
   * 刷新 / 切会话不重放）；返回本轮是否成功完成，供调用方决定是否清空附件。
   */
  async function runTurn(
    targetId: string,
    question: string,
    imageDataUrls: string[] = [],
    regenerate = false,
    skillFolder: string | null = attachedSkill?.folder ?? null,
    consumeSkill = true,
  ): Promise<boolean> {
    // busy 是渲染态；队列续发发生在同一回合 finally 内（此时 busy 仍为 true），
    // 用同步 ref 防止重入。
    if (runningRef.current) return false;
    runningRef.current = true;
    localCounter.current += 1;
    const stamp = `${Date.now()}-${localCounter.current}`;
    setMessages((prev) => [
      ...prev,
      { id: `local-assistant-${stamp}`, role: "assistant", content: "", reasoning: "", status: "pending", sources: [], error: "", steps: [] },
    ]);
    setBusy(true);
    interruptRequestedRef.current = false;
    setStopping(false);

    const token = ++runToken.current;
    streamingSessionRef.current = targetId;
    let succeeded = false;
    try {
      const researchProjectId = getActiveResearchProjectId();
      await chatAsk(
        targetId,
        question,
        (event) => {
          lastEventAtRef.current = Date.now();
          if (runToken.current === token) applyEvent(event);
        },
        chatProvider,
        skillFolder,
        imageDataUrls,
        researchProjectId,
        regenerate,
        chatModel,
        intensity,
      );
      // 技能是单次注入：随本轮发出后即清除（retry 不带技能；队列消息不带技能，
      // 因此也不消费用户为下一轮手动附加的技能）。
      if (consumeSkill) setAttachedSkill(null);
      succeeded = true;
    } catch (err) {
      if (runToken.current === token) {
        patchLastAssistant({ status: "failed", error: toErrorMessage(err) });
      }
    } finally {
      streamingSessionRef.current = null;
      runningRef.current = false;
      if (runToken.current === token) {
        setBusy(false);
        // 当前回合结束（成功 / 失败 / 手动中断）后继续发送队列中的下一条；
        // 切走会话时 token 已失效，队列也已在切换时清空。
        drainQueue();
      }
      // Re-sort the sidebar so the active conversation floats to the top.
      void listSessions().then((rows) => setSessions(rows), () => undefined);
    }
    // 会话已切走（token 失效）时不算成功：不能清掉用户在新会话里暂存的附件。
    // 队列续发会开启新一轮并刷新 token，但会话未变时仍算本轮成功。
    return succeeded && (runToken.current === token || activeIdRef.current === targetId);
  }

  /**
   * 停止当前生成：先让后端收尾（置取消、把 pending 消息标失败、清实时快照），
   * 同时本地立即回到可输入状态——不依赖后端那次可能很慢的模型调用自己结束。
   */
  async function requestStop(sessionId: string): Promise<void> {
    interruptRequestedRef.current = true;
    setStopping(true);
    try {
      await stopChat(sessionId);
    } catch {
      // 后端不可达也要让 UI 退出「生成中」。
    }
    forceStopLocal();
  }

  /** 本地收尾：清 busy / 实时态，把仍 pending 的助手气泡标为已停止。 */
  function forceStopLocal(): void {
    // 让旧回合的后续事件失效（不会再把内容写回已停止的气泡）。
    runToken.current += 1;
    runningRef.current = false;
    streamingSessionRef.current = null;
    setMessages((prev) => {
      if (prev.length === 0) return prev;
      const last = prev[prev.length - 1];
      if (last.role !== "assistant" || last.status !== "pending") return prev;
      const next = [...prev];
      next[next.length - 1] = {
        ...last,
        status: "failed",
        error: "已手动停止本次生成",
        content: last.content.trim() === "" ? "" : last.content,
      };
      return next;
    });
    setBusy(false);
    setStopping(false);
    setLiveAgent(null);
    setAgentRuns({});
    interruptRequestedRef.current = false;
    // 后端可能稍后才真正落库，延迟再对一次历史。
    const sessionId = activeIdRef.current;
    if (sessionId !== null) {
      window.setTimeout(() => {
        void getHistory(sessionId).then(
          (rows) => {
            if (activeIdRef.current === sessionId) setMessages(historyToUiMessages(rows));
          },
          () => undefined,
        );
      }, 1500);
    }
    drainQueue();
  }

  // 慢响应提示：长时间没有流式事件时只提示，不自动停止。
  // （自动 stop 会被后端记为「用户中断」，用户并没有点停止，属于误判。）
  const lastEventAtRef = useRef(0);
  useEffect(() => {
    if (!busy) return;
    lastEventAtRef.current = Date.now();
    const timer = window.setInterval(() => {
      if (!busyRef.current) return;
      if (Date.now() - lastEventAtRef.current < 180_000) return;
      setLiveAgent((prev) =>
        prev === null
          ? prev
          : { ...prev, action: "仍在生成…（响应较慢，可继续等待或手动停止）" },
      );
    }, 5000);
    return () => window.clearInterval(timer);
  }, [busy]);

  /** 重新生成最后一条助手回答：本地移除旧回复，后端替换落库记录。 */
  function regenerate(messageId: string): void {
    if (busy || activeId === null) return;
    const index = messages.findIndex((message) => message.id === messageId);
    if (index < 1) return;
    const previous = messages[index - 1];
    if (previous.role !== "user") return;
    // 只允许最后一条助手消息（后端按「最新助手消息」替换）。
    if (messages.slice(index + 1).some((message) => message.role === "assistant")) return;
    const question = previous.content.trim();
    if (question === "") return;
    setMessages((prev) => prev.slice(0, index));
    void runTurn(activeId, question, [], true);
  }

  /** 重试失败的回复：沿用其上方的用户消息，移除失败气泡后重新生成。 */
  function retry(messageId: string): void {
    if (busy || activeId === null) return;
    const index = messages.findIndex((message) => message.id === messageId);
    if (index < 1) return;
    const previous = messages[index - 1];
    if (previous.role !== "user") return;
    const question = previous.content.trim();
    if (question === "") return;
    setMessages((prev) => prev.slice(0, index));
    void runTurn(activeId, question, [], true);
  }

  /**
   * 编辑一条用户消息并重新发送（Gemini 式）：丢弃该消息及其后所有本地消息，
   * 以新文本开一轮。会话历史由后端另行追加，本轮不回删旧记录（与重试一致）。
   */
  function editResend(messageId: string, text: string): void {
    if (busy || activeId === null) return;
    const index = messages.findIndex((message) => message.id === messageId);
    if (index < 0) return;
    const question = text.trim();
    if (question === "") return;
    setMessages((prev) => prev.slice(0, index));
    void runTurn(activeId, question);
  }

  /** 当前会话（或草稿）绑定的项目目录；null = 普通对话。 */
  const activeSession = sessions.find((row) => row.chatSessionId === activeId);
  const activeWorkspace =
    activeId === null ? draftWorkspace : (activeSession?.workspaceDir ?? "") || null;

  // 工作区菜单：点外面或按 Esc 收起（菜单在顶栏，不能遮挡输入区）。
  useEffect(() => {
    if (!wsMenuOpen) return;
    function onPointerDown(event: PointerEvent): void {
      const target = event.target as HTMLElement | null;
      if (target !== null && target.closest(".ws-picker") !== null) return;
      setWsMenuOpen(false);
    }
    function onKeyDown(event: KeyboardEvent): void {
      if (event.key === "Escape") setWsMenuOpen(false);
    }
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [wsMenuOpen]);

  /** 侧边栏点工作区：开一个绑定到该文件夹的新对话。 */
  async function selectWorkspace(path: string | null): Promise<void> {
    startDraft(path);
    if (path !== null) {
      try {
        await openWorkspace(path);
        setWorkspaces(await listWorkspaces());
      } catch {
        // 目录可能已被删除：仍允许以该路径开草稿，后续工具会报明确错误。
      }
    }
  }

  /** 侧边栏「+ 文件夹」：选一个目录并作为新对话的工作区。 */
  async function openWorkspaceFolder(): Promise<void> {
    const picked = await pickFolder({
      directory: true,
      multiple: false,
      title: "打开项目文件夹（作为工作区）",
    });
    if (typeof picked !== "string" || picked.trim() === "") return;
    try {
      const row = await openWorkspace(picked);
      setWorkspaces(await listWorkspaces());
      startDraft(row.path);
    } catch (err) {
      setLoadError(toErrorMessage(err));
    }
  }

  /** 从列表移除工作区（不删除磁盘文件）。 */
  async function forgetWorkspace(id: string): Promise<void> {
    try {
      await removeWorkspace(id);
      setWorkspaces((prev) => prev.filter((workspace) => workspace.id !== id));
    } catch (err) {
      setLoadError(toErrorMessage(err));
    }
  }

  /** 把当前对话（草稿或已有会话）切到某个工作区；null = 普通对话。 */
  async function applyWorkspace(path: string | null): Promise<void> {
    setWsMenuOpen(false);
    if (activeId === null) {
      setDraftWorkspace(path);
      if (path !== null) {
        try {
          await openWorkspace(path);
          setWorkspaces(await listWorkspaces());
        } catch {
          // 目录已被删除时仍允许保留草稿，工具层会给出明确错误。
        }
      }
      return;
    }
    try {
      const row = await setSessionWorkspace(activeId, path);
      setSessions((prev) =>
        prev.map((session) => (session.chatSessionId === row.chatSessionId ? row : session)),
      );
      if (path !== null) setWorkspaces(await listWorkspaces());
    } catch (err) {
      setLoadError(toErrorMessage(err));
    }
  }

  /** 顶栏「打开文件夹」：选目录，记入工作区并应用到当前对话。 */
  async function pickAndApplyWorkspace(): Promise<void> {
    const picked = await pickFolder({
      directory: true,
      multiple: false,
      title: "选择项目文件夹（agent 将在这里写代码）",
    });
    if (typeof picked !== "string" || picked.trim() === "") return;
    try {
      const row = await openWorkspace(picked);
      setWorkspaces(await listWorkspaces());
      await applyWorkspace(row.path);
    } catch (err) {
      setLoadError(toErrorMessage(err));
    }
  }



  return (
    <div className={collapsed ? "chat-layout chat-layout--folded" : "chat-layout"}>
      <SessionSidebar
        sessions={sessions}
        workspaces={workspaces}
        researchProjects={researchOptions}
        onCreateWithResearch={startResearchChat}
        currentWorkspace={activeWorkspace}
        onSelectWorkspace={(path) => void selectWorkspace(path)}
        onOpenWorkspaceFolder={() => void openWorkspaceFolder()}
        onForgetWorkspace={(id) => void forgetWorkspace(id)}
        onToggleWorkspaceMenu={() => setWsMenuOpen((value) => !value)}
        activeId={activeId}
        collapsed={collapsed}
        onToggleCollapsed={() => setCollapsed((value) => !value)}
        onSelect={selectSession}
        onCreate={() => startDraft()}
        onRename={(id, title) => void doRename(id, title)}
        onDelete={(id) => void removeSession(id)}
        onSummarize={(id) =>
          setSummaryTarget({
            id,
            title: sessions.find((s) => s.chatSessionId === id)?.title ?? "",
          })
        }
      />
      <div className="chat-main" ref={mainRef}>
        {/* 科研项目提示条只在「对话」模式出现；简历 / PPT 模式与科研无关。 */}
        {researchProject !== null && (
          <div className="chat-research-bar" role="status">
            <span>科研项目</span>
            <b>{researchProject.title}</b>
            <span>· {STAGE_LABELS[researchProject.currentStage] ?? researchProject.currentStage}</span>
            <span className="spacer" />
            <button type="button" className="button" onClick={() => navigate(RESEARCH_HASH)}>
              打开控制台
            </button>
            <button
              type="button"
              className="button"
              onClick={() => {
                setActiveResearchProject(null);
                setResearchProject(null);
              }}
            >
              解除关联
            </button>
          </div>
        )}
        <div className="chat-topbar">
          <div className="ws-picker">
            <button
              type="button"
              className={activeWorkspace === null ? "workspace-chip workspace-chip--empty" : "workspace-chip"}
              title={activeWorkspace ?? "当前是普通对话，点击选择工作区"}
              aria-haspopup="menu"
              aria-expanded={wsMenuOpen}
              onClick={() => setWsMenuOpen((value) => !value)}
            >
              <span className="workspace-chip__icon" aria-hidden="true">
                <FolderGlyph />
              </span>
              <span className="workspace-chip__name">
                {activeWorkspace === null ? "选择工作区" : workspaceName(activeWorkspace)}
              </span>
            </button>
            {wsMenuOpen && (
              <div className="ws-menu" role="menu">
                <button
                  type="button"
                  role="menuitem"
                  className={activeWorkspace === null ? "ws-menu__item is-active" : "ws-menu__item"}
                  onClick={() => void applyWorkspace(null)}
                >
                  普通对话
                  <span className="ws-menu__hint">不绑定文件夹</span>
                </button>
                {workspaces.map((workspace) => (
                  <button
                    key={workspace.id}
                    type="button"
                    role="menuitem"
                    className={
                      activeWorkspace === workspace.path ? "ws-menu__item is-active" : "ws-menu__item"
                    }
                    title={workspace.path}
                    onClick={() => void applyWorkspace(workspace.path)}
                  >
                    {workspace.name}
                    <span className="ws-menu__hint">{workspace.path}</span>
                  </button>
                ))}
                <button
                  type="button"
                  role="menuitem"
                  className="ws-menu__item ws-menu__open"
                  onClick={() => void pickAndApplyWorkspace()}
                >
                  + 打开文件夹…
                </button>
              </div>
            )}
          </div>
          {activeWorkspace !== null && (
            <button
              type="button"
              className={treeOpen ? "ws-tree-trigger is-open" : "ws-tree-trigger"}
              title="查看工作区目录结构"
              aria-label="工作区目录"
              aria-expanded={treeOpen}
              onClick={() => setTreeOpen((value) => !value)}
            >
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" aria-hidden="true">
                <path d="M2 4.5h4l1.2 1.4H14V13H2z" />
                <path d="M5 8h6M5 10.5h4" strokeLinecap="round" />
              </svg>
              <span>目录</span>
            </button>
          )}
          <div className="agent-activity">
            <button
              type="button"
              className={agentPanelOpen ? "agent-activity__trigger is-open" : "agent-activity__trigger"}
              title="查看团队的 DAG 计划与当前步骤"
              aria-expanded={agentPanelOpen}
              aria-label="团队与计划"
              onClick={() => setAgentPanelOpen((value) => !value)}
            >
              <span className="agent-activity__icon" aria-hidden="true">
                <TeamGlyph />
              </span>
              <span className="agent-activity__label">团队</span>
              {(Object.keys(agentRuns).length + bgActive) > 0 && (
                <span className="agent-activity__count">
                  {Object.keys(agentRuns).length + bgActive}
                </span>
              )}
            </button>
            <AgentActivityPanel
              open={agentPanelOpen}
              onClose={() => setAgentPanelOpen(false)}
              sessionId={activeId}
            />
          </div>
          <BackgroundTasks sessionId={activeId} />
          {activeId !== null && (
            <button
              type="button"
              className="ws-tree-trigger"
              title="开启新话题段：之后的消息不再自动带入之前的历史（旧内容仍可查询）"
              onClick={() => {
                if (activeId === null) return;
                void newTopic(activeId).then(
                  (epoch) => {
                    toast.success(`已开启新话题段（第 ${epoch + 1} 段）：之前对话不再自动带入上下文，仍可在历史里查看`);
                  },
                  (err) => {
                    toast.error("开启新话题失败：" + toErrorMessage(err));
                  },
                );
              }}
            >
              <span>新话题</span>
            </button>
          )}
          <span className="chat-topbar__spacer" />

        </div>
        {previewPath !== null && (
          <FilePreviewDrawer
            path={previewPath}
            sessionId={activeId}
            onClose={() => setPreviewPath(null)}
          />
        )}
        {treeOpen && (
          <WorkspaceTreeDrawer
            sessionId={activeId ?? ""}
            workspacePath={activeWorkspace}
            workspaceName={activeWorkspace === null ? "工作区" : workspaceName(activeWorkspace)}
            onClose={() => setTreeOpen(false)}
            onPreview={(path) => setPreviewPath(path)}
          />
        )}
        <ChatHistoryRail
          hostRef={mainRef}
          items={messages
            .filter((message) => message.role === "user")
            .map((message) => ({ id: message.id, text: message.content }))}
        />
        <MessageList
          footer={
            !busy &&
            activeSession !== undefined &&
            activeSession !== null &&
            (activeSession.workspaceDir !== "" || activeSession.researchProjectId !== "") &&
            fileEdits.length > 0 ? (
              <EditedFilesCard edits={fileEdits} onSelect={setDiffFile} />
            ) : null
          }
          messages={messages}
          busy={busy}
          liveAgent={liveAgent}
          onSuggestion={(text) => setInput(text)}
          onRetry={retry}
          onRegenerate={regenerate}
          onEditResend={editResend}
          onAnswerInteraction={answerInteraction}
        />
        <div
          className={imageDragActive ? "composer-wrap composer-wrap--dragover" : "composer-wrap"}
          onDragEnter={handleImageDragEnter}
          onDragOver={handleImageDragOver}
          onDragLeave={handleImageDragLeave}
          onDrop={handleImageDrop}
        >
        {imageDragActive && (
          <p className="composer-drop-hint">松开即可添加图片（PNG / JPEG / WEBP / GIF，最多 4 张）</p>
        )}
        {loadError !== "" && <p className="error-text composer__error">{loadError}</p>}
        {clarifyVisible && clarify !== null && (
          <div className="clarify-bar" role="group" aria-label="澄清选项">
            <div className="clarify-bar__head">
              <span className="clarify-bar__badge" aria-hidden="true">
                ?
              </span>
              <span className="clarify-bar__question">
                {clarify.question !== "" ? clarify.question : "请选择一个方向继续，或直接输入说明"}
              </span>
              <button
                type="button"
                className="clarify-bar__dismiss"
                aria-label="收起选项"
                title="收起"
                onClick={() => setDismissedClarifyKey(clarifyKey)}
              >
                ✕
              </button>
            </div>
            <div className="clarify-bar__options">
              {clarify.options.map((option, index) => {
                const selected = index === pickedIndex;
                return (
                  <button
                    key={index}
                    type="button"
                    className={
                      selected
                        ? "clarify-bar__option clarify-bar__option--selected"
                        : "clarify-bar__option"
                    }
                    title="选中并填入输入框，可修改后回车发送"
                    onClick={() => pickClarifyOption(index, option)}
                  >
                    <span className="clarify-bar__num" aria-hidden="true">
                      {selected ? "✓" : index + 1}
                    </span>
                    <span className="clarify-bar__text">{option}</span>
                  </button>
                );
              })}
            </div>
          </div>
        )}
        <ImageAttachmentStrip
          images={pendingImages}
          disabled={busy}
          onRemove={(id) => {
            setPendingImages((prev) => prev.filter((image) => image.id !== id));
            setImageError("");
          }}
        />
        {imageError !== "" && <p className="error-text composer__error">{imageError}</p>}
        {attachedSkill !== null && (
          <div className="skill-chip-row">
            <span className="skill-chip" title="该技能全文将随下一条消息强制注入">
              <span className="skill-chip__label">
                技能 · {attachedSkill.name}
                <span className="skill-chip__note">本轮强制注入</span>
              </span>
              <button
                type="button"
                className="skill-chip__remove"
                aria-label="移除技能"
                onClick={() => setAttachedSkill(null)}
              >
                ✕
              </button>
            </span>
          </div>
        )}
        {queueNotice !== "" && <p className="chat-queue__notice">{queueNotice}</p>}
        {queue.length > 0 && (
          <div className="chat-queue" role="status" aria-label="待发送消息队列">
            <div className="chat-queue__head">
              <span className="chat-queue__title">排队中 {queue.length} 条</span>
              <button type="button" className="chat-queue__clear" onClick={() => clearQueue()}>
                清空全部
              </button>
            </div>
            <div className="chat-queue__items">
              {queue.map((item, index) => (
                <span className="chat-queue__chip" key={item.id} title={item.text}>
                  <span className="chat-queue__index">{index + 1}</span>
                  <span className="chat-queue__text">{item.text}</span>
                  {item.images.length > 0 && (
                    <span className="chat-queue__images">图×{item.images.length}</span>
                  )}
                  <button
                    type="button"
                    className="chat-queue__remove"
                    aria-label="删除这条排队消息"
                    title="删除"
                    onClick={() => removeQueued(item.id)}
                  >
                    ✕
                  </button>
                </span>
              ))}
            </div>
          </div>
        )}
        <div className="composer">
          {skillMenu !== null && (
            <SkillMenu
              skills={filteredSkills}
              selectedIndex={menuIndex}
              onPick={pickSkill}
              onHover={(index) => setSkillMenu((prev) => prev && { ...prev, index })}
            />
          )}
          <textarea
            ref={inputRef}
            className="composer__input"
            rows={1}
            placeholder={
              busy
                ? "生成中，可继续输入下一问…"
                : activeId === null
                  ? "开始新对话…（输入 / 附加技能）"
                  : "输入问题，Enter 发送（/ 附加技能）"
            }
            value={input}
            onChange={(event) => {
              const value = event.target.value;
              setInput(value);
              if (value.startsWith("/")) {
                setSkillMenu((prev) => ({ query: value.slice(1), index: prev?.index ?? 0 }));
                // 懒刷新：菜单打开时拉最新技能清单（新放入的文件立即可见）。
                void listSkills().then(setAllSkills, () => undefined);
              } else {
                setSkillMenu(null);
              }
            }}
            onPaste={handleComposerPaste}
            onKeyDown={(event) => {
              if (skillMenu !== null) {
                if (event.key === "ArrowDown" && filteredSkills.length > 0) {
                  event.preventDefault();
                  setSkillMenu((prev) => prev && { ...prev, index: (menuIndex + 1) % filteredSkills.length });
                  return;
                }
                if (event.key === "ArrowUp" && filteredSkills.length > 0) {
                  event.preventDefault();
                  setSkillMenu((prev) => prev && { ...prev, index: (menuIndex - 1 + filteredSkills.length) % filteredSkills.length });
                  return;
                }
                if (event.key === "Escape") {
                  event.preventDefault();
                  setSkillMenu(null);
                  return;
                }
                if (event.key === "Enter" || event.key === "Tab") {
                  event.preventDefault();
                  const picked = filteredSkills[menuIndex];
                  if (picked !== undefined) pickSkill(picked);
                  else setSkillMenu(null);
                  return;
                }
              }
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                event.preventDefault();
                void send();
              }
            }}
          />
          <input
            ref={imageInputRef}
            className="composer__image-input"
            type="file"
            accept="image/png,image/jpeg,image/webp,image/gif"
            multiple
            onChange={(event) => {
              const files = Array.from(event.target.files ?? []);
              // 清空 value：允许重复选择同一张图，下一次 change 仍会触发。
              event.target.value = "";
              void addImageFiles(files);
            }}
          />
          <div className="composer__bottom">
          <button
            type="button"
            className="composer__attach"
            disabled={busy}
            aria-label="添加图片"
            title={busy ? "生成中，暂不能添加图片" : "添加图片（支持选择 / 粘贴 / 拖拽）"}
            onClick={() => imageInputRef.current?.click()}
          >
            <PlusIcon />
          </button>
          <ModelPicker
            busy={busy}
            provider={chatProvider}
            model={chatModel}
            intensity={intensity}
            onSelect={(nextProvider, nextModel) => {
              setChatProvider(nextProvider);
              setChatModel(nextModel);
            }}
            onIntensity={setIntensity}
          />
          <span className="composer__spacer" aria-hidden="true" />
          {busy ? (
            <>
            <button
              type="button"
              className="composer__queue-send"
              disabled={input.trim() === "" && pendingImages.length === 0}
              title="当前回复结束后自动发送（Enter 同样入队）"
              onClick={() => void send()}
            >
              排队发送
            </button>
            <button
              type="button"
              className="composer__send composer__send--stop"
              disabled={stopping || activeId === null}
              aria-label={stopping ? "正在中断" : "停止生成"}
              title={stopping ? "正在中断…" : "停止生成"}
              onClick={() => {
                if (activeId === null) return;
                void requestStop(activeId);
              }}
            >
              <StopIcon />
            </button>
            </>
          ) : (
            <button
              type="button"
              className={
                input.trim() === "" && pendingImages.length === 0
                  ? "composer__send composer__send--muted"
                  : "composer__send"
              }
              disabled={busy || (input.trim() === "" && pendingImages.length === 0)}
              aria-label={busy ? "生成中" : "发送"}
              title="Enter 发送 · Shift+Enter 换行"
              onClick={() => void send()}
            >
              <SendIcon />
            </button>
          )}
          </div>
        </div>
        <ChatUsageBar messages={messages} busy={busy} />
        </div>
      </div>
      {diffFile !== null && activeSession !== undefined && activeSession !== null && activeSession.workspaceDir !== "" && (
        <FileDiffDrawer
          workspace={activeSession.workspaceDir}
          sessionId={activeSession.chatSessionId}
          file={diffFile}
          onClose={() => setDiffFile(null)}
          onStats={(path, added, removed) =>
            setFileEdits((prev) =>
              prev.map((item) => (item.path === path ? { ...item, added, removed } : item)),
            )
          }
        />
      )}
      {summaryTarget !== null && (
        <SummaryModal
          sessionId={summaryTarget.id}
          sessionTitle={summaryTarget.title}
          onClose={() => setSummaryTarget(null)}
        />
      )}
    </div>
  );
}

export default ChatView;
