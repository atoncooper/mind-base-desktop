"""数学求解脚本：从 stdin 读一行 JSON，符号运算（sympy）后向 stdout 输出一行 JSON。

协议：{"op": "eval|simplify|solve|derivative|integral|factor|expand|system|matrix|stats", ...}
输出：{"ok": true, "result": "...", "numeric": "...", "latex": "..."} 或 {"ok": false, "error": "..."}
"""
import json
import sys

import sympy as sp


def _symbols(names):
    return sp.symbols(" ".join(names))


def handle(req):
    op = str(req.get("op", "solve")).strip().lower()
    var_name = str(req.get("var", "x")).strip() or "x"
    var = sp.Symbol(var_name)

    if op == "eval":
        expr = sp.sympify(req.get("expr", ""), evaluate=True)
        exact = sp.sstr(sp.nsimplify(expr))
        numeric = sp.N(expr, int(req.get("precision", 12)))
        return {"result": exact, "numeric": sp.sstr(numeric)}

    if op == "simplify":
        expr = sp.sympify(req.get("expr", ""))
        return {"result": sp.sstr(sp.simplify(expr))}

    if op == "factor":
        expr = sp.sympify(req.get("expr", ""))
        return {"result": sp.sstr(sp.factor(expr))}

    if op == "expand":
        expr = sp.sympify(req.get("expr", ""))
        return {"result": sp.sstr(sp.expand(expr))}

    if op == "solve":
        raw = str(req.get("expr", "")).strip()
        if "=" in raw:
            left, right = raw.split("=", 1)
            equation = sp.Eq(sp.sympify(left), sp.sympify(right))
        else:
            equation = sp.Eq(sp.sympify(raw), 0)
        solutions = sp.solve(equation, var)
        if not solutions:
            return {"result": "无解（在实数/复数域内未找到解）"}
        return {
            "result": ", ".join(sp.sstr(s) for s in solutions),
            "numeric": ", ".join(sp.sstr(sp.N(s, 12)) for s in solutions),
        }

    if op == "derivative":
        expr = sp.sympify(req.get("expr", ""))
        order = int(req.get("order", 1))
        return {"result": sp.sstr(sp.diff(expr, var, order))}

    if op == "integral":
        expr = sp.sympify(req.get("expr", ""))
        lower = req.get("lower")
        upper = req.get("upper")
        if lower is not None and upper is not None:
            value = sp.integrate(expr, (var, sp.sympify(lower), sp.sympify(upper)))
            return {"result": sp.sstr(value), "numeric": sp.sstr(sp.N(value, 12))}
        return {"result": sp.sstr(sp.integrate(expr, var)) + " + C"}

    if op == "system":
        equations = req.get("equations") or []
        names = req.get("vars") or [var_name]
        syms = _symbols([str(n) for n in names])
        if not isinstance(syms, (list, tuple)):
            syms = [syms]
        parsed = []
        for raw in equations:
            raw = str(raw).strip()
            if "=" in raw:
                left, right = raw.split("=", 1)
                parsed.append(sp.Eq(sp.sympify(left), sp.sympify(right)))
            else:
                parsed.append(sp.Eq(sp.sympify(raw), 0))
        solutions = sp.solve(parsed, list(syms), dict=True)
        if not solutions:
            return {"result": "无解"}
        rendered = []
        for solution in solutions:
            rendered.append(", ".join(f"{k} = {sp.sstr(v)}" for k, v in solution.items()))
        return {"result": "；".join(rendered)}

    if op == "matrix":
        rows = req.get("matrix") or []
        matrix = sp.Matrix([[sp.sympify(cell) for cell in row] for row in rows])
        action = str(req.get("action", "det")).lower()
        if action == "det":
            return {"result": sp.sstr(matrix.det())}
        if action in ("inv", "inverse"):
            return {"result": sp.sstr(matrix.inv())}
        if action in ("transpose", "t"):
            return {"result": sp.sstr(matrix.T)}
        if action == "rref":
            return {"result": sp.sstr(matrix.rref()[0])}
        return {"result": sp.sstr(matrix)}

    if op == "stats":
        numbers = [sp.sympify(n) for n in (req.get("numbers") or [])]
        if not numbers:
            raise ValueError("numbers 不能为空")
        ordered = sorted(numbers, key=lambda n: float(n))
        count = len(ordered)
        mean = sum(ordered) / count
        if count % 2 == 1:
            median = ordered[count // 2]
        else:
            median = (ordered[count // 2 - 1] + ordered[count // 2]) / 2
        variance = sum((n - mean) ** 2 for n in ordered) / count
        return {
            "result": (
                f"mean = {sp.sstr(sp.nsimplify(mean))}, "
                f"median = {sp.sstr(sp.nsimplify(median))}, "
                f"std = {sp.sstr(sp.sqrt(variance))}, "
                f"variance = {sp.sstr(variance)}, "
                f"min = {sp.sstr(min(numbers))}, max = {sp.sstr(max(numbers))}"
            )
        }

    raise ValueError(f"不支持的 op: {op}")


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
    except Exception as err:  # noqa: BLE001 - 统一回传错误给工具层
        print(json.dumps({"ok": False, "error": f"{type(err).__name__}: {err}"}, ensure_ascii=False))


if __name__ == "__main__":
    main()
