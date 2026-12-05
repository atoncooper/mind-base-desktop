"""数学绘图脚本：stdin 读 JSON，matplotlib 画图存 PNG，stdout 回一行 JSON。

支持 kind：function / parametric2d / surface3d / scatter / bar / hist。
表达式用 sympy 解析，再 lambdify 成 numpy 函数。
"""
import json
import sys

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np
import sympy as sp
from matplotlib import rcParams

rcParams["font.sans-serif"] = ["Microsoft YaHei", "SimHei", "PingFang SC", "DejaVu Sans"]
rcParams["axes.unicode_minus"] = False


def _exprs(raw):
    if isinstance(raw, str):
        return [{"expr": raw}]
    items = []
    for item in raw or []:
        if isinstance(item, str):
            items.append({"expr": item})
        elif isinstance(item, dict):
            items.append(item)
    return items


def _f(expr, symbol):
    return sp.lambdify(symbol, sp.sympify(expr), "numpy")


def handle(req):
    kind = str(req.get("kind", "function")).strip().lower()
    output = str(req.get("output", "")).strip()
    if not output:
        raise ValueError("output 不能为空")
    title = str(req.get("title", ""))
    width = float(req.get("width", 7.2))
    height = float(req.get("height", 4.4))
    dpi = int(req.get("dpi", 150))

    fig, ax = plt.subplots(figsize=(width, height), dpi=dpi)

    if kind == "surface3d":
        ax.remove()
        ax = fig.add_subplot(111, projection="3d")
        x = sp.Symbol("x")
        y = sp.Symbol("y")
        xr = req.get("x_range") or [-5, 5]
        yr = req.get("y_range") or [-5, 5]
        seg = int(req.get("segments", 60))
        xs = np.linspace(float(xr[0]), float(xr[1]), seg)
        ys = np.linspace(float(yr[0]), float(yr[1]), seg)
        X, Y = np.meshgrid(xs, ys)
        for item in _exprs(req.get("expr")):
            fn = sp.lambdify((x, y), sp.sympify(item["expr"]), "numpy")
            Z = np.real_if_close(fn(X, Y)).astype(float)
            ax.plot_surface(X, Y, Z, cmap=item.get("cmap", "viridis"), alpha=0.9, linewidth=0)
        ax.view_init(elev=float(req.get("elev", 30)), azim=float(req.get("azim", -60)))
        ax.set_xlabel("x")
        ax.set_ylabel("y")
        ax.set_zlabel("z")

    elif kind == "parametric2d":
        t = sp.Symbol("t")
        tr = req.get("t_range") or [0, 6.283185307179586]
        ts = np.linspace(float(tr[0]), float(tr[1]), int(req.get("segments", 600)))
        for item in _exprs(req.get("expr")):
            fx = _f(item.get("x", "cos(t)"), t)
            fy = _f(item.get("y", "sin(t)"), t)
            ax.plot(np.real_if_close(fx(ts)), np.real_if_close(fy(ts)), label=item.get("label"))
        ax.axis("equal")
        ax.grid(alpha=0.25)

    elif kind in ("scatter", "bar", "hist"):
        data = [float(v) for v in (req.get("data") or [])]
        if not data:
            raise ValueError("data 不能为空")
        if kind == "scatter":
            ax.scatter(range(len(data)), data)
        elif kind == "bar":
            ax.bar(range(len(data)), data, color=req.get("color", "#4f8cff"))
        else:
            ax.hist(data, bins=int(req.get("bins", 12)), color=req.get("color", "#4f8cff"))
        ax.grid(alpha=0.2, axis="y")

    else:  # function
        x = sp.Symbol("x")
        xr = req.get("x_range") or [-10, 10]
        xs = np.linspace(float(xr[0]), float(xr[1]), int(req.get("samples", 800)))
        for item in _exprs(req.get("expr")):
            ys = np.real_if_close(_f(item["expr"], x)(xs))
            ax.plot(xs, ys, label=item.get("label") or item["expr"], color=item.get("color"))
        ax.axhline(0, color="#9aa0a6", lw=0.8)
        ax.axvline(0, color="#9aa0a6", lw=0.8)
        ax.grid(alpha=0.25)
        if any(item.get("label") for item in _exprs(req.get("expr"))):
            ax.legend()

    if title:
        ax.set_title(title)
    fig.tight_layout()
    fig.savefig(output, bbox_inches="tight")
    plt.close(fig)
    return {"path": output}


def main():
    raw = sys.stdin.read().strip()
    if not raw:
        print(json.dumps({"ok": False, "error": "缺少输入"}, ensure_ascii=False))
        return
    try:
        req = json.loads(raw)
        payload = handle(req)
        payload["ok"] = True
        print(json.dumps(payload, ensure_ascii=False))
    except Exception as err:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(err).__name__}: {err}"}, ensure_ascii=False))


if __name__ == "__main__":
    main()
