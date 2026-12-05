"""xlsx_preview.py — dump spreadsheet sheets as JSON rows for in-app preview.

Protocol: argv[1] = spreadsheet path (.xlsx/.xlsm/.csv/.tsv);
exactly one JSON line on stdout:
    {"ok": true, "sheets": [{"name": "Sheet1", "rows": [[...]],
                             "totalRows": 120, "totalCols": 6, "truncated": true}],
     "size": 12345}
    {"ok": false, "error": "..."}

Caps: 20 sheets, 300 rows x 60 cols per sheet, cells clipped to 200 chars.
"""

import csv
import json
import os
import sys

MAX_SHEETS = 20
MAX_ROWS = 300
MAX_COLS = 60
CELL_CHARS = 200


def clip(value):
    if value is None:
        return ""
    text = str(value)
    text = text.replace("\r\n", "\n").replace("\r", "\n").replace("\t", " ")
    return text if len(text) <= CELL_CHARS else text[:CELL_CHARS] + "…"


def read_csv(path):
    raw = open(path, "rb").read()
    for encoding in ("utf-8-sig", "utf-8", "gb18030"):
        try:
            text = raw.decode(encoding)
            break
        except UnicodeDecodeError:
            continue
    else:
        text = raw.decode("utf-8", "replace")
    delimiter = "\t" if path.lower().endswith(".tsv") else ","
    rows = []
    total_rows = 0
    width = 0
    for row in csv.reader(text.splitlines(), delimiter=delimiter):
        total_rows += 1
        width = max(width, len(row))
        if len(rows) < MAX_ROWS:
            rows.append([clip(cell) for cell in row[:MAX_COLS]])
    return [
        {
            "name": os.path.basename(path),
            "rows": rows,
            "totalRows": total_rows,
            "totalCols": width,
            "truncated": total_rows > len(rows) or width > MAX_COLS,
        }
    ]


def read_xlsx(path):
    from openpyxl import load_workbook

    workbook = load_workbook(filename=path, read_only=True, data_only=True)
    sheets = []
    try:
        for sheet in workbook.worksheets[:MAX_SHEETS]:
            rows = []
            total_rows = 0
            width = 0
            for row in sheet.iter_rows(values_only=True):
                total_rows += 1
                width = max(width, len(row))
                if len(rows) < MAX_ROWS:
                    rows.append([clip(cell) for cell in row[:MAX_COLS]])
            sheets.append(
                {
                    "name": sheet.title,
                    "rows": rows,
                    "totalRows": total_rows,
                    "totalCols": width,
                    "truncated": total_rows > len(rows) or width > MAX_COLS,
                }
            )
    finally:
        workbook.close()
    return sheets


def main():
    if len(sys.argv) < 2:
        print(json.dumps({"ok": False, "error": "缺少文件路径"}, ensure_ascii=False))
        return
    path = sys.argv[1]
    try:
        size = os.path.getsize(path)
        if path.lower().endswith((".csv", ".tsv")):
            sheets = read_csv(path)
        else:
            sheets = read_xlsx(path)
        print(
            json.dumps({"ok": True, "sheets": sheets, "size": size}, ensure_ascii=False)
        )
    except Exception as error:  # noqa: BLE001 - sidecar protocol: never crash
        print(json.dumps({"ok": False, "error": str(error)}, ensure_ascii=False))


if __name__ == "__main__":
    main()
