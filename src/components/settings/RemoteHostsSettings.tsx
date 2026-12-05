/**
 * 独立「远程服务器」设置页（Xshell 风格）——只做状态编排与布局。
 *
 * 主机配置/表单/指纹在 remote/useHosts，交互会话在 remote/useSession；
 * xterm 实例与 ssh-output/ssh-closed 监听只在 remote/TerminalPanel 内部。
 * 交互终端里用户手动输入的命令不经过 Agent 黑名单。
 */

import { useEffect, useRef, useState } from "react";
import { listSshHosts, listSshSessions } from "../../lib/ssh";
import type { SshHostConfig } from "../../lib/ssh";
import ConnectionDialog from "./remote/ConnectionDialog";
import HostSidebar, { HostToolbar } from "./remote/HostSidebar";
import TerminalPanel from "./remote/TerminalPanel";
import type { TerminalPanelHandle } from "./remote/shared";
import { useHosts } from "./remote/useHosts";
import { useSession } from "./remote/useSession";
import type { SessionController } from "./remote/useSession";
import "./remote-settings.css";

function RemoteHostsSettings({ hidden }: { hidden: boolean }) {
  // 连接配置改为弹窗：新建 / 编辑 / 双击会话时打开。
  const [dialogOpen, setDialogOpen] = useState(false);
  // xterm 命令式句柄（reset/fit、提示行、会话 id 同步）。
  const terminalRef = useRef<TerminalPanelHandle | null>(null);
  // 会话控制器需要被主机控制器回调（断开/重试连接）引用，先声明 ref 再注入。
  const sessionRef = useRef<SessionController | null>(null);

  const hosts = useHosts({
    getSession: () => sessionRef.current?.session ?? null,
    connect: (host) => sessionRef.current?.connect(host) ?? Promise.resolve(),
    disconnect: () => sessionRef.current?.disconnect() ?? Promise.resolve(),
  });
  const session = useSession({
    terminalRef,
    onConnected: () => {
      void hosts.refreshHosts();
    },
    onConnectError: hosts.reportConnectError,
    clearConnectError: hosts.clearConnectError,
    clearFeedback: hosts.clearFeedback,
  });
  useEffect(() => {
    sessionRef.current = session;
  });


  // 启动引导：主机表 + 活动会话一次性加载（等价于原组件的合并 effect）。
  useEffect(() => {
    let cancelled = false;
    void Promise.allSettled([listSshHosts(), listSshSessions()]).then(
      ([hostsResult, sessionsResult]) => {
        if (cancelled) return;
        const live =
          sessionsResult.status === "fulfilled" && sessionsResult.value.length > 0
            ? sessionsResult.value[0]
            : null;
        hosts.applyBootstrap(hostsResult, live?.hostName ?? null);
        // 与原合并 effect 一致：主机表读取失败时不恢复会话。
        if (hostsResult.status === "fulfilled") session.adopt(live);
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);

  const canConnect =
    !hosts.isNew &&
    hosts.selectedHost !== null &&
    session.session === null &&
    session.connState !== "connecting" &&
    !hosts.busy;
  const statusLabel =
    session.session !== null
      ? "已连接 " + session.session.hostName
      : session.connState === "connecting"
        ? "连接中…"
        : "未连接";
  const statusClass =
    session.session !== null
      ? "status status--ok"
      : session.connState === "connecting"
        ? "status status--live"
        : "status";

  function openCreateDialog(): void {
    hosts.startNew();
    setDialogOpen(true);
  }

  function openEditDialog(target?: SshHostConfig): void {
    const host = target ?? hosts.selectedHost;
    if (host === null) return;
    if (target !== undefined) hosts.selectHost(target);
    setDialogOpen(true);
  }

  function closeDialog(): void {
    // 取消/关闭：丢弃未保存草稿。
    hosts.discardDraft();
    setDialogOpen(false);
  }

  return (
    <div className="settings-pane remote-page" hidden={hidden}>
      <HostToolbar
        hosts={hosts}
        session={session.session}
        connState={session.connState}
        statusLabel={statusLabel}
        statusClass={statusClass}
        canConnect={canConnect}
        onConnect={() => {
          const host = hosts.selectedHost;
          if (host !== null) void session.connect(host);
        }}
        onDisconnect={() => void session.disconnect()}
        onCreate={openCreateDialog}
        onEdit={() => openEditDialog()}
      />

      <div className="remote-workspace">
        <HostSidebar
          hosts={hosts}
          session={session.session}
          onSelect={hosts.selectHost}
          onEdit={(host) => openEditDialog(host)}
        />

        <section className="card remote-panel">
          <TerminalPanel
            ref={terminalRef}
            active
            pageHidden={hidden}
            session={session.session}
            connState={session.connState}
            statusLabel={statusLabel}
            statusClass={statusClass}
            termNotice={session.termNotice}
            onNotice={session.setTermNotice}
            onInput={session.writeInput}
            onResize={session.resizeTerminal}
            onClosed={session.handleRemoteClosed}
            onDisconnect={() => void session.disconnect()}
          />
        </section>
      </div>

      {dialogOpen && (
        <ConnectionDialog
          hosts={hosts}
          onClose={closeDialog}
          onSaved={() => setDialogOpen(false)}
          onDeleted={() => setDialogOpen(false)}
        />
      )}
    </div>
  );
}

export default RemoteHostsSettings;
