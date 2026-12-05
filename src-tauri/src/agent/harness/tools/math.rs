//! math_solve 工具：把数学问题交给 sympy 做符号运算（求值 / 化简 / 解方程 / 求导 /
//! 积分 / 方程组 / 矩阵 / 统计）。纯本地计算，不联网。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

const SCRIPT: &str = "math_sym.py";

fn script_path(name: &str) -> PathBuf {
    // dev: CARGO_MANIFEST_DIR/scripts；打包后: 工作目录下 scripts/
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts").join(name);
    if dev.exists() {
        return dev;
    }
    Path::new("scripts").join(name)
}

pub(crate) struct MathSolveTool;

impl LocalTool for MathSolveTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_MATH
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let op = value
            .get("op")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|op| !op.is_empty())
            .ok_or("op 不能为空（eval/solve/simplify/derivative/integral/system/matrix/stats）")?;
        if !matches!(
            op,
            "eval" | "solve" | "simplify" | "factor" | "expand" | "derivative" | "integral"
                | "system" | "matrix" | "stats"
        ) {
            return Err(format!("不支持的 op：{op}"));
        }

        let data_dir = ctx
            .db
            .data_dir
            .lock()
            .map(|dir| dir.clone())
            .map_err(|err| format!("读取数据目录失败：{err}"))?;
        let exe = crate::infra::python_runtime::ensure_python_packages(
            &data_dir,
            &["sympy"],
            &["sympy"],
        )?;
        let script = script_path(SCRIPT);
        if !script.is_file() {
            return Err(format!("数学脚本缺失：{}", script.display()));
        }

        let payload = json!({
            "op": op,
            "expr": value.get("expr").cloned().unwrap_or(Value::Null),
            "var": value.get("var").cloned().unwrap_or(Value::Null),
            "order": value.get("order").cloned().unwrap_or(json!(1)),
            "lower": value.get("lower").cloned().unwrap_or(Value::Null),
            "upper": value.get("upper").cloned().unwrap_or(Value::Null),
            "equations": value.get("equations").cloned().unwrap_or(json!([])),
            "vars": value.get("vars").cloned().unwrap_or(json!([])),
            "matrix": value.get("matrix").cloned().unwrap_or(json!([])),
            "action": value.get("action").cloned().unwrap_or(Value::Null),
            "numbers": value.get("numbers").cloned().unwrap_or(json!([])),
            "precision": value.get("precision").cloned().unwrap_or(json!(12)),
        });

        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new(&exe);
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new(&exe);

        let mut child = command
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("无法启动数学计算进程：{err}"))?;
        child
            .stdin
            .as_mut()
            .ok_or("无法写入数学计算进程")?
            .write_all(payload.to_string().as_bytes())
            .map_err(|err| format!("写入数学计算进程失败：{err}"))?;
        let output = child
            .wait_with_output()
            .map_err(|err| format!("数学计算进程失败：{err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "数学计算失败：{}",
                stderr.lines().last().unwrap_or("未知错误")
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .rev()
            .find(|line| line.trim_start().starts_with('{'))
            .ok_or("数学计算没有返回结果")?;
        let parsed: Value =
            serde_json::from_str(line).map_err(|err| format!("数学结果解析失败：{err}"))?;
        if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            let error = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            return Err(format!("数学计算失败：{error}"));
        }
        let result = parsed.get("result").and_then(Value::as_str).unwrap_or("");
        let numeric = parsed.get("numeric").and_then(Value::as_str).unwrap_or("");
        let mut text = format!("op={op}\n结果：{result}");
        if !numeric.is_empty() && numeric != result {
            text.push_str(&format!("\n数值：{numeric}"));
        }
        Ok(ToolOutput::text(text))
    }
}

static SPEC_MATH: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "math_solve",
        "数学求解器（sympy）：op=eval 求值 / solve 解方程 / simplify 化简 / factor 因式分解 / \
         expand 展开 / derivative 求导 / integral 积分 / system 方程组 / matrix 矩阵 / stats 统计。\
         方程用等号写法，如 2*x + 3 = 7；方程组用 equations 数组 + vars 变量名。\
         结果给出精确式与数值近似；无解会明确返回「无解」。数学计算优先用它，不要口算出结论。",
        json!({
            "type": "object",
            "required": ["op"],
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["eval", "solve", "simplify", "factor", "expand", "derivative", "integral", "system", "matrix", "stats"],
                    "description": "要做的运算"
                },
                "expr": { "type": "string", "description": "表达式或方程，如 2*x + 3 = 7、sin(x)**2 + cos(x)**2" },
                "var": { "type": "string", "description": "主变量（默认 x）" },
                "order": { "type": "integer", "minimum": 1, "description": "求导阶数（默认 1）" },
                "lower": { "type": "string", "description": "定积分下限（可选）" },
                "upper": { "type": "string", "description": "定积分上限（可选）" },
                "equations": { "type": "array", "items": { "type": "string" }, "description": "方程组（op=system）" },
                "vars": { "type": "array", "items": { "type": "string" }, "description": "方程组变量（op=system）" },
                "matrix": { "type": "array", "items": { "type": "array", "items": { "type": "string" } }, "description": "矩阵（op=matrix）" },
                "action": { "type": "string", "enum": ["det", "inv", "transpose", "rref"], "description": "矩阵运算（默认 det）" },
                "numbers": { "type": "array", "items": { "type": "string" }, "description": "统计样本（op=stats）" },
                "precision": { "type": "integer", "minimum": 1, "maximum": 50, "description": "数值精度位数（默认 12）" }
            }
        }),
    )
});
