/**
 * 模型选择器（药丸 + 弹层）。独立组件：菜单开关、分页、搜索、强度滑块的状态
 * 都留在这里，不触发 ChatView（含消息列表）重渲染。
 *
 * 加载策略（避免每次点开都卡）：
 * - 打开菜单本身不发任何网络请求；
 * - 展开某个提供方才拉它的第一页（50 条）；
 * - 输入搜索词时，防抖 300ms 后为已配置的提供方拉第一页（后端过滤）；
 * - 提供方列表只在首次进入 / 超过 60s 时刷新。
 */

import { useEffect, useRef, useState } from "react";
import {
  listProviderCatalog,
  listProviders,
  providerModelsPage,
  type ProviderStatus,
} from "../../lib/api-keys";
import IntensitySlider from "./IntensitySlider";

/** 每次加载的模型条数。 */
const MODEL_PAGE_SIZE = 50;
/** 提供方列表的刷新间隔（毫秒）。 */
const PROVIDER_CACHE_MS = 60_000;

const FALLBACK_LABELS: Record<string, string> = {
  dashscope: "DashScope",
  deepseek: "DeepSeek",
  openrouter: "OpenRouter",
};

interface PageState {
  models: string[];
  total: number;
  hasMore: boolean;
  loading: boolean;
}

interface Props {
  busy: boolean;
  provider: string | null;
  model: string | null;
  intensity: number;
  onSelect: (provider: string | null, model: string | null) => void;
  onIntensity: (value: number) => void;
}

function SparkleIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <path d="M12 3.5c.5 3.4 2.6 5.5 6 6-3.4.5-5.5 2.6-6 6-.5-3.4-2.6-5.5-6-6 3.4-.5 5.5-2.6 6-6z" />
      <path d="M19 15.5c.25 1.7 1.3 2.75 3 3-1.7.25-2.75 1.3-3 3-.25-1.7-1.3-2.75-3-3 1.7-.25 2.75-1.3 3-3z" />
    </svg>
  );
}

function ChevronDownIcon(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
      <path d="m6 9 6 6 6-6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export default function ModelPicker({
  busy,
  provider,
  model,
  intensity,
  onSelect,
  onIntensity,
}: Props): React.JSX.Element {
  const [menuOpen, setMenuOpen] = useState(false);
  // 首次打开前先把菜单渲染一遍（隐藏），把一次性的样式/布局开销挪到空闲时。
  const [warm, setWarm] = useState(false);
  const [providerOptions, setProviderOptions] = useState<ProviderStatus[]>([]);
  const [providerLabels, setProviderLabels] =
    useState<Record<string, string>>(FALLBACK_LABELS);
  const [catalogModels, setCatalogModels] = useState<Record<string, string[]>>({});
  const [pages, setPages] = useState<Record<string, PageState>>({});
  const [query, setQuery] = useState("");
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const pickerRef = useRef<HTMLDivElement>(null);
  const providersAt = useRef(0);

  // 提供方列表 + 目录：只在首次进入时拉；打开菜单时若已过期再刷新。
  useEffect(() => {
    let cancelled = false;
    void listProviderCatalog().then(
      (entries) => {
        if (cancelled) return;
        const labels: Record<string, string> = {};
        const models: Record<string, string[]> = {};
        for (const entry of entries) {
          if (!entry.chat) continue;
          labels[entry.id] = entry.label;
          if (entry.models.length > 0) models[entry.id] = entry.models;
        }
        if (Object.keys(labels).length > 0) setProviderLabels(labels);
        setCatalogModels(models);
      },
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, []);

  async function refreshProviders(force: boolean): Promise<void> {
    if (!force && Date.now() - providersAt.current < PROVIDER_CACHE_MS) return;
    providersAt.current = Date.now();
    try {
      const statuses = await listProviders();
      setProviderOptions(statuses.filter((item) => item.hasKey));
    } catch {
      // 读取失败保留上一次的列表。
    }
  }

  useEffect(() => {
    void refreshProviders(false);
    const timer = window.setTimeout(() => setWarm(true), 1200);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 空闲预取当前提供方的第一页：第一次打开菜单时模型已在内存里。
  useEffect(() => {
    if (provider === null || pages[provider] !== undefined) return;
    const timer = window.setTimeout(() => {
      void loadPage(provider, 0, "", false);
    }, 400);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [provider]);

  /** 拉一页模型；append=true 用于「加载更多」。 */
  async function loadPage(
    target: string,
    offset: number,
    text: string,
    append: boolean,
  ): Promise<void> {
    setPages((prev) => ({
      ...prev,
      [target]: {
        models: append ? (prev[target]?.models ?? []) : [],
        total: prev[target]?.total ?? 0,
        hasMore: prev[target]?.hasMore ?? false,
        loading: true,
      },
    }));
    try {
      const page = await providerModelsPage(target, offset, MODEL_PAGE_SIZE, text);
      setPages((prev) => ({
        ...prev,
        [target]: {
          models: append ? [...(prev[target]?.models ?? []), ...page.models] : page.models,
          total: page.total,
          hasMore: page.hasMore,
          loading: false,
        },
      }));
    } catch {
      setPages((prev) => ({
        ...prev,
        [target]: {
          models: prev[target]?.models ?? [],
          total: prev[target]?.total ?? 0,
          hasMore: false,
          loading: false,
        },
      }));
    }
  }

  function openMenu(): void {
    setQuery("");
    setMenuOpen(true);
    const next: Record<string, boolean> = {};
    if (provider !== null) next[provider] = true;
    setExpanded(next);
    // 先让菜单完成这一帧渲染，再做 IPC / 加载，避免首次点击掉帧。
    window.requestAnimationFrame(() => {
      void refreshProviders(false);
      if (provider !== null && pages[provider] === undefined) {
        void loadPage(provider, 0, "", false);
      }
    });
  }

  function toggleGroup(target: string): void {
    const willOpen = !(expanded[target] === true);
    setExpanded((prev) => ({ ...prev, [target]: willOpen }));
    if (willOpen && pages[target] === undefined) {
      void loadPage(target, 0, query, false);
    }
  }

  // 搜索：防抖后为每个已配置提供方拉第一页（后端过滤，翻页仍有效）。
  useEffect(() => {
    if (!menuOpen) return;
    const timer = window.setTimeout(() => {
      for (const option of providerOptions) {
        if (!(option.provider in providerLabels)) continue;
        if (query.trim() === "" && expanded[option.provider] !== true) continue;
        void loadPage(option.provider, 0, query, false);
      }
    }, 300);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, menuOpen]);

  // 点外部收起
  useEffect(() => {
    if (!menuOpen) return;
    function onPointerDown(event: PointerEvent): void {
      if (pickerRef.current && !pickerRef.current.contains(event.target as Node)) {
        setMenuOpen(false);
      }
    }
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [menuOpen]);

  const queryText = query.trim().toLowerCase();
  const groups = providerOptions
    .filter((option) => option.provider in providerLabels)
    .map((option) => {
      const page = pages[option.provider];
      const fallback = (catalogModels[option.provider] ?? []).filter((item) =>
        queryText === "" ? true : item.toLowerCase().includes(queryText),
      );
      const ready = page !== undefined && (page.models.length > 0 || !page.loading);
      return {
        provider: option.provider,
        label: providerLabels[option.provider] ?? option.provider,
        isDefault: option.isDefault,
        models: ready ? page.models : fallback,
        total: ready ? page.total : fallback.length,
        hasMore: ready ? page.hasMore : false,
        loading: page?.loading ?? false,
      };
    })
    .filter((group) => group.models.length > 0 || group.loading);

  const currentLabel =
    model !== null
      ? model
      : provider !== null
        ? (providerLabels[provider] ?? provider)
        : "默认模型";

  return (
    <div className="provider-picker" ref={pickerRef}>
      <button
        type="button"
        className="provider-pill"
        disabled={busy}
        aria-label="选择对话模型"
        title={provider === null ? "当前：默认模型（跟随模型配置）" : "当前：" + currentLabel}
        onClick={() => (menuOpen ? setMenuOpen(false) : openMenu())}
      >
        <SparkleIcon />
        <span className="provider-pill__label">{currentLabel}</span>
        <ChevronDownIcon />
      </button>
      {(menuOpen || warm) && (
        <div
          className={
            menuOpen
              ? "provider-menu provider-menu--models"
              : "provider-menu provider-menu--models provider-menu--warm"
          }
          role="menu"
          aria-hidden={!menuOpen}
        >
          <div className="provider-menu__scroll">
            <input
              className="provider-menu__search"
              type="search"
              placeholder="搜索模型…"
              value={query}
              autoFocus={menuOpen}
              onChange={(event) => setQuery(event.target.value)}
              aria-label="搜索模型"
            />
            <button
              type="button"
              role="menuitem"
              className={
                provider === null
                  ? "provider-menu__item provider-menu__item--active"
                  : "provider-menu__item"
              }
              onClick={() => {
                onSelect(null, null);
                setMenuOpen(false);
              }}
            >
              默认（跟随 API 设置）
            </button>
            {groups.some((group) => group.loading) && (
              <div className="provider-menu__loading-row" role="status" aria-live="polite">
                <span className="provider-menu__spinner" aria-hidden="true" />
                正在加载模型…
              </div>
            )}
            {groups.map((group) => {
              const open = queryText !== "" || expanded[group.provider] === true;
              const hasCurrent = provider === group.provider && model !== null;
              return (
                <div key={group.provider} className="provider-menu__group">
                  <button
                    type="button"
                    className={open ? "provider-menu__group-head is-open" : "provider-menu__group-head"}
                    aria-expanded={open}
                    onClick={() => toggleGroup(group.provider)}
                  >
                    <span className="provider-menu__chevron" aria-hidden="true">
                      ▸
                    </span>
                    <span className="provider-menu__group-label">
                      {group.label}
                      {group.isDefault ? " · 默认" : ""}
                      {hasCurrent && <span className="provider-menu__badge">当前</span>}
                    </span>
                    {group.loading ? (
                      <span className="provider-menu__spinner" aria-hidden="true" />
                    ) : (
                      <span className="provider-menu__count">{group.total}</span>
                    )}
                  </button>
                  {open &&
                    group.models.map((item) => (
                      <button
                        key={group.provider + "/" + item}
                        type="button"
                        role="menuitem"
                        className={
                          provider === group.provider && model === item
                            ? "provider-menu__item provider-menu__item--model provider-menu__item--active"
                            : "provider-menu__item provider-menu__item--model"
                        }
                        onClick={() => {
                          onSelect(group.provider, item);
                          setMenuOpen(false);
                        }}
                      >
                        {item}
                      </button>
                    ))}
                  {open && group.hasMore && (
                    <button
                      type="button"
                      className="provider-menu__more"
                      disabled={group.loading}
                      onClick={() => void loadPage(group.provider, group.models.length, query, true)}
                    >
                      {group.loading
                        ? "加载中…"
                        : "加载更多（已显示 " + group.models.length + "/" + group.total + "）"}
                    </button>
                  )}
                </div>
              );
            })}
            {groups.length === 0 && (
              <p className="provider-menu__empty">
                还没有已配置密钥的对话提供方，或没有匹配的模型
              </p>
            )}
          </div>
          <div className="provider-menu__intensity">
            <IntensitySlider value={intensity} onChange={onIntensity} />
          </div>
        </div>
      )}
    </div>
  );
}
