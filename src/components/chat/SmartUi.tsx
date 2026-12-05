/**
 * 智能 UI 预览：AI 输出的 HTML 片段在沙箱 iframe 里渲染（不执行脚本），
 * 用来演示界面 / 卡片 / 表单这类“可看的成品”，而不是让用户读 HTML 源码。
 */
import { useMemo, useRef, useState } from "react";

import BlockShell from "./BlockShell";

interface Props {
  code: string;
}

const STYLE = [
  "html,body{margin:0;padding:16px 18px 16px 16px;font-family:\"Geist Sans\",\"PingFang SC\",\"Microsoft YaHei\",sans-serif;color:#1f1f1f;background:#fff;font-size:14px;line-height:1.6}",
  "*{box-sizing:border-box}",
  "button{font:inherit;padding:6px 12px;border:1px solid #d0d7de;border-radius:8px;background:#fff;cursor:pointer}",
  "button:hover{background:#f3f4f6}",
  "input,select,textarea{font:inherit;padding:6px 10px;border:1px solid #d0d7de;border-radius:8px;width:100%}",
  ".card{border:1px solid #e8eaed;border-radius:12px;padding:16px;box-shadow:0 1px 2px rgba(60,64,67,.1)}",
  "h1{font-size:20px;margin:0 0 8px}h2{font-size:16px;margin:0 0 6px}",
  // 沙箱 iframe 是独立文档，主应用的滚动条样式不会继承，这里复刻一套。
  "::-webkit-scrollbar{width:10px;height:10px}",
  "::-webkit-scrollbar-track,::-webkit-scrollbar-corner{background:transparent}",
  "::-webkit-scrollbar-thumb{background-color:#c4c7c5;border:2px solid transparent;border-radius:999px;background-clip:padding-box}",
  "::-webkit-scrollbar-thumb:hover{background-color:#9aa0a6}",
  "html{scrollbar-gutter:stable}",
].join("");

export default function SmartUi({ code }: Props): React.JSX.Element {
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const [height, setHeight] = useState(360);
  const [full, setFull] = useState(false);

  const doc = useMemo(
    () =>
      '<!doctype html><html><head><meta charset="utf-8" /><style>' +
      STYLE +
      "</style></head><body>" +
      code +
      "</body></html>",
    [code],
  );

  function measure(): void {
    const frame = frameRef.current;
    if (frame === null) return;
    try {
      const body = frame.contentDocument?.body;
      if (body !== undefined && body !== null) {
        setHeight(Math.min(720, Math.max(120, body.scrollHeight + 32)));
      }
    } catch {
      // 不可读时保持默认高度。
    }
  }

  function onLoad(): void {
    measure();
    // 字体/图片稍后加载完再量一次，避免 iframe 里出现多余滚动条。
    window.setTimeout(measure, 120);
  }

  return (
    <BlockShell
      label="智能 UI"
      actions={
        <button type="button" className="md-block__action" onClick={() => setFull((value) => !value)}>
          {full ? "还原" : "全屏"}
        </button>
      }
    >
      <iframe
        ref={frameRef}
        className={full ? "smart-ui__frame is-full" : "smart-ui__frame"}
        style={full ? undefined : { height }}
        sandbox="allow-same-origin"
        title="智能 UI 预览"
        srcDoc={doc}
        onLoad={onLoad}
      />
    </BlockShell>
  );
}
