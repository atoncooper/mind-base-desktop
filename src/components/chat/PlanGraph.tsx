/**
 * DAG 计划图：节点按拓扑层级排布，边用 SVG 贝塞尔曲线连接。
 * 状态色：done 绿 / in_progress 蓝 / failed 红 / skipped 灰 / pending 中性；
 * 就绪节点（依赖已满足）加蓝色描边与「可开始」标记。
 */
import { useEffect, useMemo, useRef, useState } from "react";

export interface PlanNodeView {
  id: string;
  title: string;
  detail?: string;
  deps: string[];
  status: string;
  note?: string;
  agent?: string;
}

export interface PlanView {
  version: number;
  nodes: PlanNodeView[];
  ready: string[];
  done: number;
  total: number;
}

const SMALL = { w: 148, h: 56, gx: 42, gy: 16, pad: 12 };
const LARGE = { w: 210, h: 76, gx: 58, gy: 20, pad: 16 };

interface Positioned {
  node: PlanNodeView;
  x: number;
  y: number;
  layer: number;
}

function layout(
  nodes: PlanNodeView[],
  size: typeof SMALL,
): { items: Positioned[]; width: number; height: number } {
  const { w: NODE_W, h: NODE_H, gx: GAP_X, gy: GAP_Y, pad: PAD } = size;
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const depth = new Map<string, number>();
  const visiting = new Set<string>();

  const resolve = (id: string): number => {
    if (depth.has(id)) return depth.get(id) ?? 0;
    if (visiting.has(id)) return 0; // 环：防御性兜底
    visiting.add(id);
    const node = byId.get(id);
    const deps = node?.deps.filter((dep) => byId.has(dep)) ?? [];
    const value = deps.length === 0 ? 0 : Math.max(...deps.map((dep) => resolve(dep) + 1));
    visiting.delete(id);
    depth.set(id, value);
    return value;
  };

  const layers = new Map<number, PlanNodeView[]>();
  for (const node of nodes) {
    const level = resolve(node.id);
    const bucket = layers.get(level) ?? [];
    bucket.push(node);
    layers.set(level, bucket);
  }

  const items: Positioned[] = [];
  const maxLayer = Math.max(0, ...Array.from(layers.keys()));
  const tallest = Math.max(1, ...Array.from(layers.values(), (list) => list.length));
  const height = PAD * 2 + tallest * NODE_H + (tallest - 1) * GAP_Y;
  for (const [layer, list] of layers) {
    const totalHeight = list.length * NODE_H + (list.length - 1) * GAP_Y;
    const offset = (height - totalHeight) / 2;
    list.forEach((node, index) => {
      items.push({
        node,
        layer,
        x: PAD + layer * (NODE_W + GAP_X),
        y: offset + index * (NODE_H + GAP_Y),
      });
    });
  }
  return {
    items,
    width: PAD * 2 + (maxLayer + 1) * NODE_W + maxLayer * GAP_X,
    height,
  };
}

export default function PlanGraph({
  plan,
  large = false,
}: {
  plan: PlanView;
  /** 弹窗里用更大的节点，避免图太小、留白过多。 */
  large?: boolean;
}): React.JSX.Element {
  const size = large ? LARGE : SMALL;
  const { items, width, height } = useMemo(() => layout(plan.nodes, size), [plan.nodes, size]);
  const positions = useMemo(() => {
    const map = new Map<string, Positioned>();
    for (const item of items) map.set(item.node.id, item);
    return map;
  }, [items]);
  const ready = new Set(plan.ready);
  // 每层节点数：>1 表示这些节点可并行（互不依赖）。
  const layerCounts = new Map<number, number>();
  const layerX = new Map<number, number>();
  for (const item of items) {
    layerCounts.set(item.layer, (layerCounts.get(item.layer) ?? 0) + 1);
    layerX.set(item.layer, item.x);
  }

  // 容器放不下时整体等比缩小，避免节点被裁掉或出现横向滚动条。
  const hostRef = useRef<HTMLDivElement | null>(null);
  const [fit, setFit] = useState({ scale: 1, offset: 0 });
  useEffect(() => {
    const host = hostRef.current;
    if (host === null) return;
    const measure = (): void => {
      const available = host.clientWidth;
      if (available <= 0) return;
      const scale = Math.min(1, available / width);
      setFit({ scale, offset: Math.max(0, (available - width * scale) / 2) });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(host);
    return () => observer.disconnect();
  }, [width]);

  return (
    <div className="plan-panel" role="status">
      <div className="plan-panel__head">
        任务计划 v{plan.version} · DAG · {plan.done}/{plan.total} 完成
        {plan.ready.length > 0 && plan.done < plan.total && (
          <span className="plan-panel__ready">就绪 {plan.ready.length}</span>
        )}
      </div>
      <div className="plan-graph" ref={hostRef} style={{ height: Math.round(height * fit.scale) }}>
        <div
          className="plan-graph__canvas"
          style={{
            width,
            height,
            transform: "translateX(" + fit.offset + "px) scale(" + fit.scale + ")",
            transformOrigin: "left top",
          }}
        >
        <svg className="plan-graph__edges" width={width} height={height} aria-hidden="true">
          <defs>
            <marker id="plan-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M0 0 L8 4 L0 8 z" className="plan-arrowhead" />
            </marker>
          </defs>
          {items.flatMap((item) =>
            item.node.deps.map((dep) => {
              const from = positions.get(dep);
              if (!from) return null;
              const x1 = from.x + size.w;
              const y1 = from.y + size.h / 2;
              const x2 = item.x;
              const y2 = item.y + size.h / 2;
              const mid = (x1 + x2) / 2;
              const done = from.node.status === "done" || from.node.status === "skipped";
              return (
                <path
                  key={item.node.id + "->" + dep}
                  d={"M " + x1 + " " + y1 + " C " + mid + " " + y1 + ", " + mid + " " + y2 + ", " + x2 + " " + y2}
                  className={done ? "plan-edge plan-edge--done" : "plan-edge"}
                  markerEnd="url(#plan-arrow)"
                />
              );
            }),
          )}
        </svg>
        {Array.from(layerCounts.entries())
          .filter(([, count]) => count > 1)
          .map(([layer, count]) => (
            <span
              key={"layer-" + layer}
              className="plan-layer-badge"
              style={{ left: (layerX.get(layer) ?? 0) + size.w / 2 }}
              title={count + " 个节点可以并行执行"}
            >
              并行 ×{count}
            </span>
          ))}
        {items.map((item) => {
          const node = item.node;
          const classes = [
            "plan-node",
            "plan-node--" + node.status,
            ready.has(node.id) ? "plan-node--ready" : "",
          ]
            .filter(Boolean)
            .join(" ");
          return (
            <div
              key={node.id}
              className={classes}
              style={{ left: item.x, top: item.y, width: size.w, height: size.h }}
              title={node.detail || node.title}
            >
              <span className="plan-node__id">{node.id}</span>
              <span className="plan-node__title">{node.title}</span>
              <span className="plan-node__meta">
                {node.agent && node.agent !== "main" ? node.agent + " · " : ""}
                {node.status === "done"
                  ? "完成"
                  : node.status === "in_progress"
                    ? "进行中"
                    : node.status === "failed"
                      ? "失败"
                      : node.status === "skipped"
                        ? "跳过"
                        : ready.has(node.id)
                          ? "可开始"
                          : "等待"}
              </span>
            </div>
          );
        })}
        </div>
      </div>
    </div>
  );
}
