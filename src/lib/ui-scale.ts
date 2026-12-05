/**
 * 界面/字体缩放：通过 WebView 的 zoom 按比例缩放整个界面（等价浏览器缩放），
 * 立即生效并持久化到 localStorage。
 */
import { getCurrentWebview } from "@tauri-apps/api/webview";

export const UI_SCALE_KEY = "mb.ui.scale";

export interface UiScaleOption {
  value: number;
  label: string;
}

export const UI_SCALE_OPTIONS: UiScaleOption[] = [
  { value: 0.9, label: "小 · 90%" },
  { value: 1, label: "标准 · 100%" },
  { value: 1.1, label: "大 · 110%" },
  { value: 1.25, label: "特大 · 125%" },
];

/** 读取已保存的缩放（默认 1.0，限制在 80%–150%）。 */
export function getUiScale(): number {
  const raw = window.localStorage.getItem(UI_SCALE_KEY);
  const value = raw === null ? 1 : Number(raw);
  if (!Number.isFinite(value)) return 1;
  return Math.min(1.5, Math.max(0.8, value));
}

/** 立即应用缩放（失败时静默，不影响主流程）。 */
export function applyUiScale(scale: number): void {
  const clamped = Math.min(1.5, Math.max(0.8, scale));
  document.documentElement.style.setProperty("--ui-scale", String(clamped));
  try {
    void getCurrentWebview().setZoom(clamped).catch(() => undefined);
  } catch {
    // 非 Tauri 环境（纯浏览器调试）忽略
  }
}

/** 保存并应用。 */
export function setUiScale(scale: number): void {
  const clamped = Math.min(1.5, Math.max(0.8, scale));
  window.localStorage.setItem(UI_SCALE_KEY, String(clamped));
  applyUiScale(clamped);
}
