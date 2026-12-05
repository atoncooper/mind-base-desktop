/**
 * 思考强度「变阻器」：连续可拖，值域 1.0–4.0（0.01 步进）。
 *
 * 轨道的颜色随位置连续插值：浅黄 → 琥珀 → 紫罗兰 → 深紫；
 * 四个刻度（轻/标准/加强/极致）只是参考点，点击可直接跳到该档。
 * 拖动/点击轨道任意位置都能得到中间值，滑块始终跟手。
 */

import { useCallback, useRef, useState } from "react";

export const INTENSITY_MIN = 1;
export const INTENSITY_MAX = 4;

export interface IntensityLevel {
  value: number;
  label: string;
  hint: string;
}

export const INTENSITY_LEVELS: readonly IntensityLevel[] = [
  { value: 1, label: "轻", hint: "少工具、直奔结论" },
  { value: 2, label: "标准", hint: "按需检索与核对" },
  { value: 3, label: "加强", hint: "先计划、再执行、做后自查" },
  { value: 4, label: "极致", hint: "列验收标准、交叉验证、可派子代理复核" },
];

/** 颜色锚点（RGB），与 CSS 渐变里的四个停靠点一致。 */
const COLOR_STOPS: { at: number; rgb: [number, number, number] }[] = [
  { at: 1, rgb: [233, 196, 106] },
  { at: 2, rgb: [242, 166, 59] },
  { at: 3, rgb: [139, 92, 246] },
  { at: 4, rgb: [76, 29, 149] },
];

function clampValue(value: number): number {
  if (!Number.isFinite(value)) return 2;
  return Math.min(INTENSITY_MAX, Math.max(INTENSITY_MIN, value));
}

function lerpChannel(a: number, b: number, t: number): number {
  return Math.round(a + (b - a) * t);
}

function colorAt(value: number): string {
  for (let index = 0; index < COLOR_STOPS.length - 1; index += 1) {
    const left = COLOR_STOPS[index];
    const right = COLOR_STOPS[index + 1];
    if (value <= right.at) {
      const t = (value - left.at) / (right.at - left.at);
      return (
        "rgb(" +
        lerpChannel(left.rgb[0], right.rgb[0], t) +
        ", " +
        lerpChannel(left.rgb[1], right.rgb[1], t) +
        ", " +
        lerpChannel(left.rgb[2], right.rgb[2], t) +
        ")"
      );
    }
  }
  const last = COLOR_STOPS[COLOR_STOPS.length - 1];
  return "rgb(" + last.rgb.join(", ") + ")";
}

/** 最近档位（只用于文案与提示，滑块本身是连续的）。 */
export function nearestLevel(value: number): IntensityLevel {
  let best = INTENSITY_LEVELS[0];
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const level of INTENSITY_LEVELS) {
    const distance = Math.abs(level.value - value);
    if (distance < bestDistance) {
      best = level;
      bestDistance = distance;
    }
  }
  return best;
}

interface Props {
  value: number;
  onChange: (value: number) => void;
}

export default function IntensitySlider({ value, onChange }: Props): React.JSX.Element {
  // 拖动期间用本地 draft 渲染：滑块 60fps 跟手，不受父组件重渲染影响；
  // 松手才把最终值提交给父组件（一次持久化，而不是每一帧都 setState）。
  const [draft, setDraft] = useState<number | null>(null);
  const [dragging, setDragging] = useState(false);
  const current = clampValue(draft ?? value);
  const trackRef = useRef<HTMLDivElement | null>(null);
  const percent = ((current - INTENSITY_MIN) / (INTENSITY_MAX - INTENSITY_MIN)) * 100;
  const level = nearestLevel(current);
  const accent = colorAt(current);

  const valueAtPointer = useCallback((clientX: number): number => {
    const track = trackRef.current;
    if (track === null) return clampValue(value);
    const rect = track.getBoundingClientRect();
    const ratio = rect.width === 0 ? 0 : (clientX - rect.left) / rect.width;
    const raw = INTENSITY_MIN + ratio * (INTENSITY_MAX - INTENSITY_MIN);
    // 0.01 步进：连续跟手，同时避免浮点噪声。
    return Math.round(clampValue(raw) * 100) / 100;
  }, [value]);

  return (
    <div className="intensity">
      <div className="intensity__head">
        <span className="intensity__label">思考强度</span>
        <span className="intensity__value" style={{ color: accent }}>
          {level.label} · {current.toFixed(1)}
        </span>
      </div>
      <div
        ref={trackRef}
        className={dragging ? "intensity__track is-dragging" : "intensity__track"}
        role="slider"
        tabIndex={0}
        aria-label="思考强度"
        aria-valuemin={INTENSITY_MIN}
        aria-valuemax={INTENSITY_MAX}
        aria-valuenow={current}
        aria-valuetext={level.label + " " + current.toFixed(1)}
        title={level.hint + "（可自由拖动，1.0–4.0）"}
        onPointerDown={(event) => {
          event.preventDefault();
          event.currentTarget.setPointerCapture(event.pointerId);
          setDragging(true);
          setDraft(valueAtPointer(event.clientX));
        }}
        onPointerMove={(event) => {
          if (!dragging) return;
          setDraft(valueAtPointer(event.clientX));
        }}
        onPointerUp={(event) => {
          if (!dragging) return;
          const committed = valueAtPointer(event.clientX);
          setDragging(false);
          setDraft(null);
          onChange(committed);
          if (event.currentTarget.hasPointerCapture(event.pointerId)) {
            event.currentTarget.releasePointerCapture(event.pointerId);
          }
        }}
        onPointerCancel={() => {
          setDragging(false);
          setDraft(null);
        }}
        onKeyDown={(event) => {
          if (event.key === "ArrowLeft" || event.key === "ArrowDown") {
            event.preventDefault();
            onChange(Math.round(clampValue(current - 0.1) * 100) / 100);
          } else if (event.key === "ArrowRight" || event.key === "ArrowUp") {
            event.preventDefault();
            onChange(Math.round(clampValue(current + 0.1) * 100) / 100);
          } else if (event.key === "Home") {
            event.preventDefault();
            onChange(INTENSITY_MIN);
          } else if (event.key === "End") {
            event.preventDefault();
            onChange(INTENSITY_MAX);
          }
        }}
      >
        <span
          className="intensity__fill"
          // 关键：渐变铺满整条轨道，用 clip-path 裁出已选部分——
          // 颜色随位置固定，不会被「拉伸」。
          style={{ clipPath: "inset(0 " + (100 - percent) + "% 0 0 round 999px)" }}
          aria-hidden="true"
        />
        <span
          className="intensity__thumb"
          style={{ left: percent + "%", borderColor: accent }}
          aria-hidden="true"
        />
      </div>
      <div className="intensity__scale" aria-hidden="true">
        {INTENSITY_LEVELS.map((item) => (
          <button
            key={item.value}
            type="button"
            className={item.value === level.value ? "intensity__tick is-active" : "intensity__tick"}
            tabIndex={-1}
            onClick={() => onChange(item.value)}
          >
            {item.label}
          </button>
        ))}
      </div>
    </div>
  );
}
