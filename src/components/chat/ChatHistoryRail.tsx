/**
 * ChatHistoryRail — 对话右侧的用户消息轨迹条（参考 frontendv2 的同名组件）。
 *
 * - 每条用户消息一个标记点；少于 2 条不显示；
 * - 悬停/聚焦显示消息预览；
 * - 点击平滑滚动到该消息；滚动时按锚点位置高亮「当前」；
 * - 超过 12 条时轨迹条内部滚动，不带动主列表。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

export interface RailItem {
  id: string;
  text: string;
}

const PREVIEW_MAX_CHARS = 240;
const MAX_VISIBLE_MARKERS = 12;
const MARKER_ROW_PX = 14;
const ACTIVE_LINE_PX = 64;

function toPreview(text: string): string {
  const compact = text.replace(/\s+/g, " ").trim();
  if (compact === "") return "（空消息）";
  return compact.length > PREVIEW_MAX_CHARS ? compact.slice(0, PREVIEW_MAX_CHARS) + "…" : compact;
}

interface Props {
  items: RailItem[];
  /** 消息滚动容器（.msg-scroll）的宿主元素。 */
  hostRef: React.RefObject<HTMLElement | null>;
}

export default function ChatHistoryRail({ items, hostRef }: Props): React.JSX.Element {
  const [activeId, setActiveId] = useState<string | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const itemsKey = useMemo(() => items.map((item) => item.id).join("|"), [items]);

  const scroller = useCallback(() => hostRef.current?.querySelector<HTMLElement>(".msg-scroll") ?? null, [hostRef]);

  const resolveActive = useCallback((): string | null => {
    const el = scroller();
    if (el === null) return null;
    const anchors = el.querySelectorAll<HTMLElement>("[data-chat-anchor]");
    if (anchors.length === 0) return null;
    const threshold = el.getBoundingClientRect().top + ACTIVE_LINE_PX;
    let current: string | null = null;
    for (const anchor of anchors) {
      if (anchor.getBoundingClientRect().top > threshold) break;
      current = anchor.dataset.chatAnchor ?? current;
    }
    return current ?? anchors[0]?.dataset.chatAnchor ?? null;
  }, [scroller]);

  useEffect(() => {
    const el = scroller();
    if (el === null) return;
    let frame = 0;
    const update = (): void => {
      frame = 0;
      setActiveId(resolveActive());
    };
    const schedule = (): void => {
      if (frame !== 0) return;
      frame = requestAnimationFrame(update);
    };
    el.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    const raf = requestAnimationFrame(update);
    return () => {
      cancelAnimationFrame(raf);
      if (frame !== 0) cancelAnimationFrame(frame);
      el.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
    };
  }, [itemsKey, resolveActive, scroller]);

  useEffect(() => {
    if (activeId === null) return;
    listRef.current?.querySelector<HTMLElement>("[data-rail-id=\"" + activeId + "\"]")?.scrollIntoView({ block: "nearest" });
  }, [activeId]);

  function jump(id: string): void {
    const el = scroller();
    if (el === null) return;
    const anchor = el.querySelector<HTMLElement>("[data-chat-anchor=\"" + id + "\"]");
    if (anchor === null) return;
    const top = anchor.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop - 16;
    el.scrollTo({ top, behavior: "smooth" });
    setActiveId(id);
  }

  if (items.length < 2) return <nav className="chat-rail" aria-hidden="true" />;
  const needsScroll = items.length > MAX_VISIBLE_MARKERS;

  return (
    <nav className="chat-rail" aria-label="消息历史导航">
      <div
        ref={listRef}
        className="chat-rail__list"
        style={needsScroll ? { maxHeight: MAX_VISIBLE_MARKERS * MARKER_ROW_PX } : undefined}
      >
        {items.map((item, index) => {
          const active = item.id === activeId;
          return (
            <button
              key={item.id}
              type="button"
              data-rail-id={item.id}
              className={active ? "chat-rail__mark is-active" : "chat-rail__mark"}
              aria-current={active ? "location" : undefined}
              aria-label={"跳转到第 " + (index + 1) + " 条用户消息"}
              onClick={() => jump(item.id)}
            >
              <span className="chat-rail__bar" aria-hidden="true" />
              <span className="chat-rail__preview" role="tooltip">
                {toPreview(item.text)}
              </span>
            </button>
          );
        })}
      </div>
    </nav>
  );
}
