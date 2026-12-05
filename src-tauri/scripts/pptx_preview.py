"""pptx_preview.py — extract slide text for the in-app deck preview.

Protocol: argv[1] = .pptx path; exactly one JSON line on stdout:
    {"ok": true, "slides": [{"index": 1, "title": "...", "lines": ["..."],
                             "notes": "...", "hasImage": false}],
     "size": 12345, "slideCount": 12}
    {"ok": false, "error": "..."}

Caps: 200 slides, 40 text lines per slide, 400 chars per line.
"""

import json
import os
import sys

MAX_SLIDES = 200
MAX_LINES = 40
LINE_CHARS = 400


def clip(text):
    text = " ".join(str(text or "").split())
    return text if len(text) <= LINE_CHARS else text[:LINE_CHARS] + "…"


def slide_lines(slide):
    lines = []
    title = ""
    first_shape = slide.shapes[0] if len(slide.shapes) else None
    for shape in slide.shapes:
        if not getattr(shape, "has_text_frame", False):
            continue
        for paragraph in shape.text_frame.paragraphs:
            text = clip("".join(run.text for run in paragraph.runs) or paragraph.text)
            if not text:
                continue
            if not title and getattr(shape, "is_placeholder", False):
                title = text
                continue
            if not title and first_shape is not None and shape == first_shape:
                title = text
                continue
            lines.append(text)
    return title, lines


def has_picture(slide):
    for shape in slide.shapes:
        if shape.shape_type == 13:  # MSO_SHAPE_TYPE.PICTURE
            return True
    return False


def main():
    if len(sys.argv) < 2:
        print(json.dumps({"ok": False, "error": "缺少文件路径"}, ensure_ascii=False))
        return
    path = sys.argv[1]
    try:
        from pptx import Presentation

        size = os.path.getsize(path)
        presentation = Presentation(path)
        slides = []
        # 转成 list 再切：python-pptx 的 Slides 切片会返回原始 XML 列表并炸掉。
        for index, slide in enumerate(list(presentation.slides)[:MAX_SLIDES], start=1):
            title, lines = slide_lines(slide)
            notes = ""
            if slide.has_notes_slide:
                notes = clip(slide.notes_slide.notes_text_frame.text)
            slides.append(
                {
                    "index": index,
                    "title": title,
                    "lines": lines[:MAX_LINES],
                    "notes": notes,
                    "hasImage": has_picture(slide),
                }
            )
        print(
            json.dumps(
                {
                    "ok": True,
                    "slides": slides,
                    "size": size,
                    "slideCount": len(presentation.slides),
                },
                ensure_ascii=False,
            )
        )
    except Exception as error:  # noqa: BLE001 - sidecar protocol: never crash
        print(json.dumps({"ok": False, "error": str(error)}, ensure_ascii=False))


if __name__ == "__main__":
    main()
