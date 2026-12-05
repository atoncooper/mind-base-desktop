/**
 * 后台任务：与「团队」同款入口——顶栏药丸按钮（图标 + 名称 + 计数），
 * 点击打开居中模态。
 *
 * **按会话隔离**：只列出当前对话发起的后台任务（run_background 进程 /
 * run_command 命令），别的会话的任务不会串进来。每个会话同时保留运行中
 * 列表与历史记录（进程结束后仍可回看输出），历史由后端落 SQLite。
 */
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";

import {
  backgroundTaskOutput,
  listBackgroundTasks,
  stopAllBackgroundTasks,
  stopBackgroundTask,
  type BackgroundTaskView,
} from "../../lib/runtime";
import { toErrorMessage } from "../../lib/updater";

function elapsed(secs: number): string {
  if (secs < 60) return secs + "s";
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  if (m < 60) return m + "m" + (s > 0 ? s + "s" : "");
  const h = Math.floor(m / 60);
  return h + "h" + (m % 60 > 0 ? (m % 60) + "m" : "");
}

function statusLabel(status: string): string {
  switch (status) {
    case "running":
      return "运行中";
    case "exited":
      return "已结束";
    case "failed":
      return "失败";
    case "stopped":
      return "已释放";
    case "timeout":
      return "超时终止";
    case "interrupted":
      return "已中断";
    default:
      return status;
  }
}

function statusClass(status: string): string {
  switch (status) {
    case "running":
      return "bg-tasks__status is-running";
    case "exited":
      return "bg-tasks__status is-ok";
    case "failed":
    case "interrupted":
      return "bg-tasks__status is-bad";
    default:
      return "bg-tasks__status is-warn";
  }
}

function TaskGlyph(): React.JSX.Element {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6" />
      <path d="M4.6 6.4l1.8 1.7-1.8 1.7" />
      <path d="M8.6 9.9h3" />
    </svg>
  );
}

interface Props {
  /** 当前对话会话；null（草稿态）时面板为空。 */
  sessionId: string | null;
}

export default function BackgroundTasks({ sessionId }: Props): React.JSX.Element {
  const [tasks, setTasks] = useState<BackgroundTaskView[]>([]);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [tab, setTab] = useState<"process" | "command">("process");
  const [openId, setOpenId] = useState<string | null>(null);
  const [detail, setDetail] = useState<{
    input: string;
    output: string;
    status: string;
  } | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  useEffect(() => {
    if (sessionId === null) {
      setTasks([]);
      return;
    }
    let cancelled = false;
    const load = (): void => {
      void listBackgroundTasks(sessionId).then(
        (rows) => {
          if (!cancelled) {
            setTasks(rows);
            setError("");
          }
        },
        (err) => {
          if (!cancelled) setError(toErrorMessage(err));
        },
      );
    };
    load();
    const timer = window.setInterval(load, open ? 2000 : 5000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [open, sessionId]);

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  // 展开的任务每 2s 刷新一次输出（长任务能持续看到新输出；历史只读一次即可）。
  useEffect(() => {
    if (!open || openId === null || sessionId === null) return;
    const task = tasks.find((row) => row.taskId === openId);
    if (task === undefined || task.status !== "running") return;
    const timer = window.setInterval(() => void loadDetail(task), 2000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, openId, sessionId, tasks]);

  /** 展开一条任务：读日志尾部（运行中 / 已结束都可回看）。 */
  async function loadDetail(task: BackgroundTaskView): Promise<void> {
    if (sessionId === null) return;
    setDetailLoading(true);
    try {
      const output = await backgroundTaskOutput(task.taskId, sessionId);
      const truncated = (text: string, limit: number): string =>
        text.length > limit ? "…（仅显示最后 " + limit + " 字）\n" + text.slice(-limit) : text;
      const stdout = truncated(output.stdout, 4000);
      const stderr = truncated(output.stderr, 2000);
      const text = [stdout, stderr !== "" ? "stderr:\n" + stderr : ""]
        .filter((part) => part !== "")
        .join("\n");
      setDetail({
        input: task.label,
        output: text === "" ? "（暂无输出）" : text,
        status: statusLabel(task.status),
      });
    } catch (err) {
      setDetail({
        input: task.label,
        output: "读取输出失败：" + toErrorMessage(err),
        status: statusLabel(task.status),
      });
    } finally {
      setDetailLoading(false);
    }
  }

  function toggleUnit(task: BackgroundTaskView): void {
    if (openId === task.taskId) {
      setOpenId(null);
      setDetail(null);
      return;
    }
    setOpenId(task.taskId);
    setDetail(null);
    void loadDetail(task);
  }

  async function release(id: string): Promise<void> {
    setBusy(id);
    try {
      await stopBackgroundTask(id);
      setTasks((prev) => prev.filter((task) => task.taskId !== id));
    } catch (err) {
      setError(toErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  async function releaseAll(): Promise<void> {
    if (sessionId === null) return;
    setBusy("__all__");
    try {
      await stopAllBackgroundTasks(sessionId);
      setTasks((prev) => prev.filter((task) => task.status !== "running"));
    } catch (err) {
      setError(toErrorMessage(err));
    } finally {
      setBusy(null);
    }
  }

  // 后台任务 = run_background 启动的独立进程；执行命令 = run_command。两者分开；
  // 两种都保留本会话的历史记录。
  const processTasks = tasks.filter((task) => task.kind === "background");
  const commandTasks = tasks.filter((task) => task.kind === "command");
  const visibleTasks = tab === "process" ? processTasks : commandTasks;
  const running = visibleTasks.filter((task) => task.status === "running");
  const history = visibleTasks.filter((task) => task.status !== "running");
  const runningCount = tasks.filter((task) => task.status === "running").length;

  function renderRow(task: BackgroundTaskView): React.JSX.Element {
    const isRunning = task.status === "running";
    const meta = [
      task.owner !== "" ? task.owner : "",
      task.pid !== null ? "PID " + task.pid : "",
      isRunning
        ? "已运行 " + elapsed(task.elapsedSecs)
        : "用时 " + elapsed(task.elapsedSecs) +
          (task.finishedAt !== null
            ? " · 结束于 " + elapsed(Math.max(0, Math.floor(Date.now() / 1000) - task.finishedAt)) + "前"
            : "") +
          (task.exitCode !== null ? " · 退出码 " + task.exitCode : ""),
    ]
      .filter((part) => part !== "")
      .join(" · ");
    return (
      <li key={task.taskId} className="bg-tasks__row">
        <span className={task.kind === "command" ? "bg-tasks__kind" : "bg-tasks__kind is-agent"}>
          {task.kind === "command" ? "命令" : "后台"}
        </span>
        <button
          type="button"
          className="bg-tasks__main"
          aria-expanded={openId === task.taskId}
          onClick={() => toggleUnit(task)}
        >
          <span className="bg-tasks__body">
            <span className="bg-tasks__label" title={task.label}>
              {task.label}
            </span>
            <span className="bg-tasks__meta">{meta}</span>
          </span>
          <span className={openId === task.taskId ? "bg-tasks__chevron is-open" : "bg-tasks__chevron"}>
            ▾
          </span>
        </button>
        {isRunning ? (
          <button
            type="button"
            className="bg-tasks__action"
            disabled={busy !== null}
            onClick={() => void release(task.taskId)}
          >
            {busy === task.taskId ? "释放中…" : "释放"}
          </button>
        ) : (
          <span className={statusClass(task.status)}>{statusLabel(task.status)}</span>
        )}
        {openId === task.taskId && (
          <div className="bg-task-detail">
            {detailLoading && detail === null ? (
              <p className="bg-task-detail__loading">正在读取输入/输出…</p>
            ) : (
              <>
                <div className="bg-task-detail__block">
                  <span className="bg-task-detail__label">输入</span>
                  <pre>{detail?.input ?? task.label}</pre>
                </div>
                <div className="bg-task-detail__block">
                  <span className="bg-task-detail__label">
                    输出
                    {detail !== null && detail.status !== "" ? " · " + detail.status : ""}
                    {!isRunning ? " · 历史记录（日志尾部）" : ""}
                  </span>
                  <pre>{detail?.output ?? "（暂无输出）"}</pre>
                </div>
              </>
            )}
          </div>
        )}
      </li>
    );
  }

  function emptyHint(): string {
    if (sessionId === null) {
      return "当前没有对话。后台任务按会话归档：新建会话后，Agent 发起的任务与历史只出现在该会话里。";
    }
    return tab === "process"
      ? "当前会话没有后台任务。后台任务 = run_background 启动的独立进程（脚本 / 项目服务），可长期运行；结束后会保留在历史记录里。"
      : "当前会话没有执行中的命令。执行命令 = run_command 的同步命令（有超时）；结束后同样保留历史记录。";
  }

  return (
    <>
      <button
        type="button"
        className={open ? "agent-activity__trigger is-open" : "agent-activity__trigger"}
        title="查看当前会话的后台任务（运行中 + 历史）"
        aria-expanded={open}
        aria-label="后台任务"
        onClick={() => setOpen((value) => !value)}
      >
        <span className="agent-activity__icon" aria-hidden="true">
          <TaskGlyph />
        </span>
        <span>后台任务</span>
        {runningCount > 0 && <span className="agent-activity__count">{runningCount}</span>}
      </button>

      {open &&
        createPortal(
          <div className="agent-modal" role="presentation" onClick={() => setOpen(false)}>
            <div
              className="agent-panel agent-panel--compact"
              role="dialog"
              aria-label="后台任务"
              onClick={(event) => event.stopPropagation()}
            >
              <header className="agent-panel__head">
                <strong>后台任务</strong>
                <span className="agent-panel__sub">
                  按会话隔离 · 仅显示当前会话的任务与历史
                  {sessionId !== null ? "（" + sessionId.slice(0, 8) + "）" : ""}
                </span>
                <button
                  type="button"
                  className="agent-panel__close"
                  aria-label="关闭"
                  onClick={() => setOpen(false)}
                >
                  ✕
                </button>
              </header>

              {error !== "" && <p className="bg-tasks__error">{error}</p>}

              <div className="bg-tasks__body">
                <div className="bg-tasks__tabs" role="tablist" aria-label="后台任务类型">
                  <button
                    type="button"
                    role="tab"
                    aria-selected={tab === "process"}
                    className={tab === "process" ? "bg-tasks__tab is-active" : "bg-tasks__tab"}
                    onClick={() => setTab("process")}
                  >
                    后台任务（进程）
                    <span className="bg-tasks__tab-count">{processTasks.length}</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={tab === "command"}
                    className={tab === "command" ? "bg-tasks__tab is-active" : "bg-tasks__tab"}
                    onClick={() => setTab("command")}
                  >
                    执行命令
                    <span className="bg-tasks__tab-count">{commandTasks.length}</span>
                  </button>
                </div>
                {visibleTasks.length === 0 ? (
                  <p className="bg-tasks__empty">{emptyHint()}</p>
                ) : (
                  <>
                    <div className="bg-tasks__toolbar">
                      <span>
                        本会话 {runningCount} 个运行中
                        {tasks.length - runningCount > 0
                          ? " · " + (tasks.length - runningCount) + " 条历史"
                          : ""}
                      </span>
                      <button
                        type="button"
                        className="bg-tasks__action is-danger"
                        disabled={busy !== null || runningCount === 0}
                        onClick={() => void releaseAll()}
                      >
                        全部释放
                      </button>
                    </div>
                    {running.length > 0 && (
                      <>
                        <div className="bg-tasks__section">运行中</div>
                        <ul className="bg-tasks__list">{running.map(renderRow)}</ul>
                      </>
                    )}
                    {history.length > 0 && (
                      <>
                        <div className="bg-tasks__section">历史记录（本会话）</div>
                        <ul className="bg-tasks__list">{history.map(renderRow)}</ul>
                      </>
                    )}
                  </>
                )}
              </div>
            </div>
          </div>,
          document.body,
        )}
    </>
  );
}
