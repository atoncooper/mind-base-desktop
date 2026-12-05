/**
 * 确认弹窗（参考 Codex 的审批卡片重写）。
 *
 * 结构：左侧标题 + 说明，必要时附一段等宽「明细」（路径 / 影响对象），
 * 底部左侧是快捷键提示（⎋ 取消 / ⏎ 确认），右侧是取消与主操作按钮。
 *
 * 行为：
 * - Esc 取消、Enter 确认；打开时聚焦「取消」（安全默认）；
 * - 点击遮罩不关闭（破坏性操作必须显式选择），点卡片外区域也不关闭；
 * - 未挂载 Provider 时一律拒绝，避免静默删除。
 */

import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

export interface ConfirmOptions {
  title?: string;
  message: string;
  /** 等宽明细块：文件路径、影响范围等（可选）。 */
  detail?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

type ConfirmImpl = (options: ConfirmOptions) => Promise<boolean>;

let impl: ConfirmImpl | null = null;

export function setConfirmImpl(next: ConfirmImpl | null): void {
  impl = next;
}

async function runConfirm(options: ConfirmOptions): Promise<boolean> {
  if (impl === null) {
    console.warn("[confirm] ConfirmProvider 未挂载，已拒绝该操作");
    return false;
  }
  return impl(options);
}

export function confirmDelete(message: string, title = "删除确认"): Promise<boolean> {
  return runConfirm({ title, message, confirmLabel: "删除", danger: true });
}

export function confirmWarning(
  message: string,
  title = "请确认",
  confirmLabel = "继续",
): Promise<boolean> {
  return runConfirm({ title, message, confirmLabel, danger: false });
}

/** 带明细块的删除确认（路径 / 影响对象）。 */
export function confirmDeleteWithDetail(
  message: string,
  detail: string,
  title = "删除确认",
): Promise<boolean> {
  return runConfirm({ title, message, detail, confirmLabel: "删除", danger: true });
}

interface Pending {
  options: ConfirmOptions;
  resolve: (value: boolean) => void;
}

function KindIcon({ danger }: { danger: boolean }): React.JSX.Element {
  return (
    <span className={danger ? "cx-icon cx-icon--danger" : "cx-icon"} aria-hidden="true">
      {danger ? (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7">
          <path d="M4 7h16" strokeLinecap="round" />
          <path d="M9 7V5.5A1.5 1.5 0 0 1 10.5 4h3A1.5 1.5 0 0 1 15 5.5V7" />
          <path d="M6.5 7l.8 12.2A1.8 1.8 0 0 0 9.1 21h5.8a1.8 1.8 0 0 0 1.8-1.8L17.5 7" />
          <path d="M10 11v6M14 11v6" strokeLinecap="round" />
        </svg>
      ) : (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7">
          <circle cx="12" cy="12" r="8.4" />
          <path d="M12 7.8v4.8" strokeLinecap="round" />
          <circle cx="12" cy="16.2" r="0.95" fill="currentColor" stroke="none" />
        </svg>
      )}
    </span>
  );
}

export function ConfirmProvider({ children }: { children: React.ReactNode }): React.JSX.Element {
  const [pending, setPending] = useState<Pending | null>(null);
  const cancelRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    setConfirmImpl(
      (options) =>
        new Promise<boolean>((resolve) => {
          setPending({ options, resolve });
        }),
    );
    return () => setConfirmImpl(null);
  }, []);

  useEffect(() => {
    if (pending === null) return;
    cancelRef.current?.focus();
    function onKey(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        event.preventDefault();
        settle(false);
      } else if (event.key === "Enter") {
        event.preventDefault();
        settle(true);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pending]);

  function settle(value: boolean): void {
    setPending((current) => {
      current?.resolve(value);
      return null;
    });
  }

  return (
    <>
      {children}
      {pending !== null &&
        createPortal(
          <div className="cx-backdrop" role="presentation">
            <div
              className="cx-card"
              role="alertdialog"
              aria-modal="true"
              aria-labelledby="cx-title"
              aria-describedby="cx-message"
            >
              <header className="cx-head">
                <KindIcon danger={pending.options.danger === true} />
                <span className="cx-kicker">
                  {pending.options.danger === true ? "危险操作" : "需要确认"}
                </span>
              </header>

              <h2 id="cx-title" className="cx-title">
                {pending.options.title ?? "确认"}
              </h2>
              <p id="cx-message" className="cx-message">
                {pending.options.message}
              </p>

              {pending.options.detail !== undefined && pending.options.detail !== "" && (
                <pre className="cx-detail">{pending.options.detail}</pre>
              )}

              <footer className="cx-foot">
                <span className="cx-keys" aria-hidden="true">
                  <kbd>Esc</kbd> 取消
                  <span className="cx-keys__sep">·</span>
                  <kbd>Enter</kbd> 确认
                </span>
                <span className="cx-actions">
                  <button
                    ref={cancelRef}
                    type="button"
                    className="cx-btn cx-btn--ghost"
                    onClick={() => settle(false)}
                  >
                    {pending.options.cancelLabel ?? "取消"}
                  </button>
                  <button
                    type="button"
                    className={
                      pending.options.danger === true
                        ? "cx-btn cx-btn--danger"
                        : "cx-btn cx-btn--primary"
                    }
                    onClick={() => settle(true)}
                  >
                    {pending.options.confirmLabel ?? "确定"}
                  </button>
                </span>
              </footer>
            </div>
          </div>,
          document.body,
        )}
    </>
  );
}
