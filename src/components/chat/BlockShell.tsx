/**
 * 块级容器外壳：三个圆点 + 居中标签 + 右侧操作，代码块 / Mermaid /
 * Three.js / 智能 UI 共用，保证四种渲染的头部完全一致。
 */
import type { ReactNode } from "react";

interface Props {
  /** dark = 代码 / 3D；light = 图表 / UI 预览。 */
  tone?: "light" | "dark";
  label: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}

export default function BlockShell({
  tone = "light",
  label,
  actions,
  children,
  className = "",
}: Props): React.JSX.Element {
  const classes = ["md-block", tone === "dark" ? "md-block--dark" : "", className]
    .filter(Boolean)
    .join(" ");
  return (
    <div className={classes}>
      <div className="md-block__head">
        <span className="md-block__dots" aria-hidden="true">
          <span />
          <span />
          <span />
        </span>
        <span className="md-block__label">{label}</span>
        <span className="md-block__actions">{actions}</span>
      </div>
      {children}
    </div>
  );
}
