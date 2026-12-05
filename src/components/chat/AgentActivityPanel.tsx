/**
 * Agent 活动浮层：仅当有 agent 在跑时由顶栏入口打开。
 * 显示：当前对话的子代理、正在运行的后台 Agent（可停止）。
 * 历史运行记录（耗时 / token / 次数）落在每条助手消息的脚注里，不常驻。
 */
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";

import {
  agentLabel,
  listAgentTasks,
  stopAgentTask,
  type AgentTaskView,
} from "../../lib/harness";
import { liveAgents, revokeAgent, type LiveAgentView } from "../../lib/chat";
import PlanGraph from "./PlanGraph";
import { toErrorMessage } from "../../lib/updater";

/** 按父子关系把 agent 排成树（DFS），返回带层级的扁平列表。 */
function treeOrder(agents: LiveAgentView[]): Array<{ agent: LiveAgentView; depth: number }> {
  const byParent = new Map<string, LiveAgentView[]>();
  for (const agent of agents) {
    const key = agent.parentId ?? "";
    const bucket = byParent.get(key) ?? [];
    bucket.push(agent);
    byParent.set(key, bucket);
  }
  const out: Array<{ agent: LiveAgentView; depth: number }> = [];
  const visit = (parent: string, depth: number): void => {
    for (const agent of byParent.get(parent) ?? []) {
      out.push({ agent, depth });
      visit(agent.id, depth + 1);
    }
  };
  visit("", 0);
  // 防御：孤儿节点也展示出来
  for (const agent of agents) {
    if (!out.some((row) => row.agent.id === agent.id)) out.push({ agent, depth: 0 });
  }
  return out;
}

interface Props {
  open: boolean;
  onClose: () => void;
  sessionId: string | null;
}

const ACTIVE_STATUSES = new Set(["running", "pending"]);

function statusLabel(status: string): string {
  switch (status) {
    case "running":
      return "运行中";
    case "pending":
      return "排队中";
    default:
      return status;
  }
}

function truncate(text: string, max: number): string {
  return text.length > max ? text.slice(0, max) + "…" : text;
}

export default function AgentActivityPanel({
  open,
  onClose,
  sessionId,
}: Props): React.JSX.Element | null {
  const [tasks, setTasks] = useState<AgentTaskView[] | null>(null);
  const [agents, setAgents] = useState<LiveAgentView[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [stopping, setStopping] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    const load = (): void => {
      void listAgentTasks().then(
        (rows) => {
          if (cancelled) return;
          setTasks(rows);
          setError("");
        },
        (err) => {
          if (cancelled) return;
          setError(toErrorMessage(err));
        },
      );
    };
    load();
    const timer = window.setInterval(load, 3000);
    // 运行中 agent 变化快（步骤/计划），单独高频刷新。
    const loadAgents = (): void => {
      if (sessionId === null) return;
      void liveAgents(sessionId).then(
        (rows) => {
          if (!cancelled) setAgents(rows);
        },
        () => undefined,
      );
    };
    loadAgents();
    const agentTimer = window.setInterval(loadAgents, 1500);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      window.clearInterval(agentTimer);
    };
  }, [open, sessionId]);

  if (!open) return null;

  const activeTasks = (tasks ?? []).filter((task) => ACTIVE_STATUSES.has(task.status));
  // 同名角色并行派生是正常的（各自独立执行），但列表里重名容易被看成
  // 「重复创建」；用 ×N 标注实例数。
  const labelCounts = new Map<string, number>();
  for (const agent of agents) {
    labelCounts.set(agent.label, (labelCounts.get(agent.label) ?? 0) + 1);
  }

  async function revoke(agentId: string): Promise<void> {
    if (sessionId === null) return;
    try {
      await revokeAgent(sessionId, agentId);
      setAgents(await liveAgents(sessionId));
    } catch (err) {
      setError(toErrorMessage(err));
    }
  }

  async function stopTask(taskId: string): Promise<void> {
    if (stopping !== null) return;
    setStopping(taskId);
    setError("");
    try {
      await stopAgentTask(taskId);
      setTasks(await listAgentTasks());
    } catch (err) {
      setError(toErrorMessage(err));
    } finally {
      setStopping(null);
    }
  }

  return createPortal(
    <div className="agent-modal" role="presentation" onClick={onClose}>
    <div
      className="agent-panel"
      role="dialog"
      aria-label="运行中的 agent 与计划"
      onClick={(event) => event.stopPropagation()}
    >
      <div className="agent-panel__head">
        <strong>团队</strong>
        <span className="agent-panel__sub">点击左侧成员查看它的 DAG 计划与当前步骤</span>
        <button type="button" className="agent-panel__close" aria-label="关闭" onClick={onClose}>
          ✕
        </button>
      </div>

      <div className="agent-panel__agents">
        <aside className="agent-panel__list">
          <h4>
            本次运行的 Agent（{agents.length}）
            {agents.filter((agent) => agent.role !== "main" && !agent.cancelled).length > 0 && (
              <button
                type="button"
                className="agent-panel__revoke-all"
                onClick={() => {
                  for (const agent of agents) {
                    if (agent.role !== "main" && !agent.cancelled) void revoke(agent.id);
                  }
                }}
              >
                全部撤销
              </button>
            )}
          </h4>
          {agents.length === 0 ? (
            <p className="agent-panel__empty">当前没有运行中的 agent</p>
          ) : (
            treeOrder(agents).map(({ agent, depth }) => (
              <div
                key={agent.id}
                className={selected === agent.id ? "agent-item is-active" : "agent-item"}
                style={{ paddingLeft: 10 + depth * 16 }}
              >
                <span
                  className={depth > 0 ? "agent-item__branch" : "agent-item__branch is-root"}
                  aria-hidden="true"
                >
                  {depth > 0 ? "└" : ""}
                </span>
                <button
                  type="button"
                  className="agent-item__main"
                  onClick={() => setSelected(agent.id)}
                >
                  <span className={"agent-item__dot is-" + agent.status} aria-hidden="true" />
                  <span className="agent-item__text">
                    <span className="agent-item__name">
                      {agent.label}
                      {(labelCounts.get(agent.label) ?? 1) > 1 && (
                        <span className="agent-item__count" title="同名角色并行实例数">
                          ×{labelCounts.get(agent.label)}
                        </span>
                      )}
                    </span>
                    <span className="agent-item__status">
                      {agent.statusText || "准备中…"}
                    </span>
                    {agent.task !== undefined && agent.task !== "" && (
                      <span className="agent-item__action">{truncate(agent.task, 40)}</span>
                    )}
                  </span>
                </button>
                {agent.role !== "main" && !agent.cancelled && (
                  <button
                    type="button"
                    className="agent-item__revoke"
                    title="撤销这个子代理"
                    aria-label={"撤销 " + agent.label}
                    onClick={() => void revoke(agent.id)}
                  >
                    ✕
                  </button>
                )}
              </div>
            ))
          )}
        </aside>
        <section className="agent-panel__detail">
          {(() => {
            const current = agents.find((agent) => agent.id === selected) ?? agents[0];
            if (current === undefined) {
              return <p className="agent-panel__empty">选择一个 agent 查看它的计划</p>;
            }
            return (
              <>
                <header className="agent-detail__head">
                  <strong>{current.label}</strong>
                  <span className={"agent-task__status is-" + current.status}>
                    {statusLabel(current.status)}
                  </span>
                </header>
                <p className="agent-detail__step">
                  第 {current.step} 步 · {truncate(current.action, 80)}
                </p>
                <p className="agent-detail__meta">
                  {current.role === "core" ? "核心 Agent" : "子代理"} · 深度 {current.depth} · 启动{" "}
                  {new Date(current.startedAt * 1000).toLocaleTimeString("zh-CN", {
                    hour: "2-digit",
                    minute: "2-digit",
                  })}
                </p>
                {current.plan != null ? (
                  <PlanDetail plan={current.plan} />
                ) : (
                  <p className="agent-panel__empty">
                    这个 agent 还没有建立计划（复杂任务会自动建 DAG）
                  </p>
                )}
              </>
            );
          })()}
        </section>
      </div>

      <div className="agent-panel__section">
        <h4>后台 Agent</h4>
        {tasks === null ? (
          <p className="agent-panel__empty">加载中…</p>
        ) : activeTasks.length === 0 ? (
          <p className="agent-panel__empty">暂无运行中的后台 Agent</p>
        ) : (
          <ul className="agent-panel__tasks">
            {activeTasks.map((task) => {
              const sameSession = sessionId !== null && task.sessionId === sessionId;
              return (
                <li key={task.taskId} className="agent-task">
                  <div className="agent-task__top">
                    <span className="agent-task__agent">{agentLabel(task.agent)}</span>
                    <span className={"agent-task__status is-" + task.status}>
                      {statusLabel(task.status)}
                    </span>
                    {sameSession && <span className="agent-task__session">本会话</span>}
                  </div>
                  <p className="agent-task__desc">{truncate(task.description, 80)}</p>
                  <div className="agent-task__meta">
                    第 {task.stepsDone} 步 · {task.elapsedSecs}s
                    {task.usage?.totalTokens
                      ? ` · ${task.usage.totalTokens} tok`
                      : ""}
                  </div>
                  <button
                    type="button"
                    className="button agent-task__stop"
                    disabled={stopping !== null}
                    onClick={() => void stopTask(task.taskId)}
                  >
                    {stopping === task.taskId ? "停止中…" : "停止"}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      {error !== "" && <p className="agent-panel__error">{error}</p>}

    </div>
    </div>,
    document.body,
  );
}

/** DAG 计划详情：默认内嵌展示，点击可全屏放大并缩放查看。 */
function PlanDetail({ plan }: { plan: NonNullable<LiveAgentView["plan"]> }): React.JSX.Element {
  const [open, setOpen] = useState(false);
  const [zoom, setZoom] = useState(1);
  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  return (
    <>
      <div className="agent-plan">
        <button type="button" className="agent-plan__expand" onClick={() => setOpen(true)}>
          点击放大查看 DAG
        </button>
        <PlanGraph plan={plan} large />
      </div>
      {open &&
        createPortal(
          <div className="plan-zoom" role="presentation" onClick={() => setOpen(false)}>
            <div
              className="plan-zoom__panel"
              role="dialog"
              aria-label="计划 DAG"
              onClick={(event) => event.stopPropagation()}
            >
              <header className="plan-zoom__head">
                <strong>
                  任务计划 v{plan.version} · {plan.done}/{plan.total} 完成
                </strong>
                <span className="plan-zoom__actions">
                  <button type="button" onClick={() => setZoom((value) => Math.max(0.6, value - 0.2))}>
                    −
                  </button>
                  <span className="plan-zoom__value">{Math.round(zoom * 100)}%</span>
                  <button type="button" onClick={() => setZoom((value) => Math.min(3, value + 0.2))}>
                    +
                  </button>
                  <button type="button" onClick={() => setZoom(1)}>
                    重置
                  </button>
                  <button type="button" className="plan-zoom__close" onClick={() => setOpen(false)}>
                    ✕
                  </button>
                </span>
              </header>
              <div className="plan-zoom__canvas">
                <div style={{ transform: `scale(${zoom})`, transformOrigin: "top left" }}>
                  <PlanGraph plan={plan} large />
                </div>
              </div>
            </div>
          </div>,
          document.body,
        )}
    </>
  );
}
