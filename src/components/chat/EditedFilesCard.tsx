/**
 * 「已编辑文件」卡片（Codex 风格）：本会话内 agent 改过的文件与行级增删。
 * 只对绑定工作区 / 科研项目的会话展示。
 */

import { useState } from "react";
import type { ChatFileEdit } from "../../lib/chat";

interface Props {
  edits: ChatFileEdit[];
  /** 点击某一行：打开右侧代码查看器。 */
  onSelect?: (path: string) => void;
}

const COLLAPSED_COUNT = 4;

export default function EditedFilesCard({ edits, onSelect }: Props): React.JSX.Element | null {
  // 整卡折叠：收起后只留一行汇总。
  const [collapsed, setCollapsed] = useState(false);
  const [expanded, setExpanded] = useState(false);
  if (edits.length === 0) return null;
  const totalAdded = edits.reduce((sum, item) => sum + item.added, 0);
  const totalRemoved = edits.reduce((sum, item) => sum + item.removed, 0);
  const shown = expanded ? edits : edits.slice(0, COLLAPSED_COUNT);

  return (
    <section className="edited-files" aria-label="本次对话修改的文件">
      <button
        type="button"
        className="edited-files__head"
        aria-expanded={!collapsed}
        onClick={() => setCollapsed((value) => !value)}
      >
        <span className="edited-files__icon" aria-hidden="true">
          {"</>"}
        </span>
        <span className="edited-files__title">已编辑 {edits.length} 个文件</span>
        <span className="edited-files__total">
          <span className="edited-files__plus">+{totalAdded}</span>
          <span className="edited-files__minus">−{totalRemoved}</span>
        </span>
        <span className={collapsed ? "edited-files__chevron is-folded" : "edited-files__chevron"} aria-hidden="true">
          ⌄
        </span>
      </button>
      {!collapsed && (
        <>
      <ul className="edited-files__list">
        {shown.map((item) => (
          <li key={item.path} className="edited-files__row">
            <button
              type="button"
              className="edited-files__open"
              title={"查看改动：" + item.path}
              onClick={() => onSelect?.(item.path)}
            >
              <span className="edited-files__path">{item.path}</span>
              <span className="edited-files__nums">
                <span className="edited-files__plus">+{item.added}</span>
                <span className="edited-files__minus">−{item.removed}</span>
              </span>
            </button>
          </li>
        ))}
      </ul>
      {edits.length > COLLAPSED_COUNT && (
        <button
          type="button"
          className="edited-files__more"
          aria-expanded={expanded}
          onClick={() => setExpanded((value) => !value)}
        >
          {expanded ? "收起" : "全部 " + edits.length + " 个文件"}
          <span aria-hidden="true">⌄</span>
        </button>
      )}
        </>
      )}
    </section>
  );
}
