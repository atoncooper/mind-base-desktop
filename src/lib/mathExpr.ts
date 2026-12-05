/**
 * 极简数学表达式求值器（给 three 曲面/曲线用）：
 * 支持 + - * / ^ % 括号、变量 x/y/z/t、常量 pi/e、常用函数。
 * 手写递归下降，不 eval 字符串，避免执行任意代码。
 */

type Fn = (vars: Record<string, number>) => number;

const FUNCS: Record<string, (v: number) => number> = {
  sin: Math.sin,
  cos: Math.cos,
  tan: Math.tan,
  asin: Math.asin,
  acos: Math.acos,
  atan: Math.atan,
  sinh: Math.sinh,
  cosh: Math.cosh,
  tanh: Math.tanh,
  sqrt: Math.sqrt,
  abs: Math.abs,
  exp: Math.exp,
  log: Math.log,
  ln: Math.log,
  floor: Math.floor,
  ceil: Math.ceil,
  round: Math.round,
  sign: Math.sign,
};

const CONSTS: Record<string, number> = { pi: Math.PI, e: Math.E, tau: Math.PI * 2 };

interface Token {
  kind: "num" | "id" | "op" | "lparen" | "rparen" | "comma";
  text: string;
  value?: number;
}

function tokenize(input: string): Token[] {
  const tokens: Token[] = [];
  let i = 0;
  while (i < input.length) {
    const ch = input[i];
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (/[0-9.]/.test(ch)) {
      let j = i;
      while (j < input.length && /[0-9.]/.test(input[j])) j += 1;
      const text = input.slice(i, j);
      const value = Number(text);
      if (!Number.isFinite(value)) throw new Error("非法数字：" + text);
      tokens.push({ kind: "num", text, value });
      i = j;
      continue;
    }
    if (/[a-zA-Z_]/.test(ch)) {
      let j = i;
      while (j < input.length && /[a-zA-Z0-9_]/.test(input[j])) j += 1;
      tokens.push({ kind: "id", text: input.slice(i, j).toLowerCase() });
      i = j;
      continue;
    }
    if ("+-*/^%".includes(ch)) {
      tokens.push({ kind: "op", text: ch });
      i += 1;
      continue;
    }
    if (ch === "(") {
      tokens.push({ kind: "lparen", text: ch });
      i += 1;
      continue;
    }
    if (ch === ")") {
      tokens.push({ kind: "rparen", text: ch });
      i += 1;
      continue;
    }
    if (ch === ",") {
      tokens.push({ kind: "comma", text: ch });
      i += 1;
      continue;
    }
    throw new Error("不支持的字符：" + ch);
  }
  return tokens;
}

/** 把表达式编译成 (vars) => number。 */
export function compileExpr(input: string): Fn {
  const tokens = tokenize(input);
  let pos = 0;

  const peek = (): Token | undefined => tokens[pos];
  const eat = (kind: Token["kind"], text?: string): Token => {
    const token = tokens[pos];
    if (token === undefined || token.kind !== kind || (text !== undefined && token.text !== text)) {
      throw new Error("表达式语法错误，位置 " + pos);
    }
    pos += 1;
    return token;
  };

  // 加减
  function parseSum(): Fn {
    let left = parseProduct();
    while (peek()?.kind === "op" && (peek()!.text === "+" || peek()!.text === "-")) {
      const op = tokens[pos].text;
      pos += 1;
      const right = parseProduct();
      const l = left;
      left = op === "+" ? (v) => l(v) + right(v) : (v) => l(v) - right(v);
    }
    return left;
  }

  // 乘除取余
  function parseProduct(): Fn {
    let left = parseUnary();
    while (peek()?.kind === "op" && ["*", "/", "%"].includes(peek()!.text)) {
      const op = tokens[pos].text;
      pos += 1;
      const right = parseUnary();
      const l = left;
      if (op === "*") left = (v) => l(v) * right(v);
      else if (op === "/") left = (v) => l(v) / right(v);
      else left = (v) => l(v) % right(v);
    }
    return left;
  }

  // 一元负号
  function parseUnary(): Fn {
    if (peek()?.kind === "op" && peek()!.text === "-") {
      pos += 1;
      const inner = parseUnary();
      return (v) => -inner(v);
    }
    if (peek()?.kind === "op" && peek()!.text === "+") {
      pos += 1;
      return parseUnary();
    }
    return parsePower();
  }

  // 幂（右结合）
  function parsePower(): Fn {
    const base = parseAtom();
    if (peek()?.kind === "op" && peek()!.text === "^") {
      pos += 1;
      const exponent = parseUnary();
      return (v) => Math.pow(base(v), exponent(v));
    }
    return base;
  }

  function parseAtom(): Fn {
    const token = peek();
    if (token === undefined) throw new Error("表达式意外结束");
    if (token.kind === "num") {
      pos += 1;
      const value = token.value ?? 0;
      return () => value;
    }
    if (token.kind === "lparen") {
      pos += 1;
      const inner = parseSum();
      eat("rparen");
      return inner;
    }
    if (token.kind === "id") {
      pos += 1;
      const name = token.text;
      if (peek()?.kind === "lparen") {
        pos += 1;
        const arg = parseSum();
        eat("rparen");
        const fn = FUNCS[name];
        if (fn === undefined) throw new Error("未知函数：" + name);
        return (v) => fn(arg(v));
      }
      if (name in CONSTS) {
        const value = CONSTS[name];
        return () => value;
      }
      return (v) => {
        const value = v[name];
        if (value === undefined || Number.isNaN(value)) return Number.NaN;
        return value;
      };
    }
    throw new Error("表达式语法错误，位置 " + pos);
  }

  const compiled = parseSum();
  if (pos !== tokens.length) throw new Error("表达式有多余内容");
  return compiled;
}
