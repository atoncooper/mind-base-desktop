/** 运行时单元（后台任务进程 / 终端命令）的查询、输出与释放。 */
import { invoke } from "@tauri-apps/api/core";

/** 后台任务面板的一行：运行中的单元（内存注册表）+ 已结束的历史（SQLite）。 */
export interface BackgroundTaskView {
  taskId: string;
  sessionId: string;
  /** background = run_background 启动的独立进程；command = run_command 命令。 */
  kind: string;
  label: string;
  /** 申请方（agent run id）。 */
  owner: string;
  pid: number | null;
  /** running | exited | failed | stopped | timeout | interrupted */
  status: string;
  exitCode: number | null;
  startedAt: number;
  /** 结束时间（秒）；运行中为 null。 */
  finishedAt: number | null;
  /** 已运行 / 共运行秒数。 */
  elapsedSecs: number;
  /** 命令的 stdout / stderr 日志路径（读历史时用）。 */
  stdoutPath?: string | null;
  stderrPath?: string | null;
}

export interface RuntimeUnitOutput {
  stdout: string;
  stderr: string;
}

/** 当前会话的后台任务：运行中 + 历史（后端按 session 过滤，天然会话隔离）。 */
export function listBackgroundTasks(sessionId: string): Promise<BackgroundTaskView[]> {
  return invoke<BackgroundTaskView[]>("background_tasks_list", { sessionId });
}

/** 读取某条任务的输出尾部（运行中读注册表，已结束读历史账本）。 */
export function backgroundTaskOutput(id: string, sessionId: string): Promise<RuntimeUnitOutput> {
  return invoke<RuntimeUnitOutput>("runtime_unit_output", { id, sessionId });
}

/** 释放一个运行中的任务。 */
export function stopBackgroundTask(id: string): Promise<void> {
  return invoke<void>("runtime_unit_stop", { id });
}

/** 只释放当前会话运行中的任务，避免误杀其它会话。 */
export function stopAllBackgroundTasks(sessionId: string): Promise<number> {
  return invoke<number>("runtime_stop_all", { sessionId });
}
