//! math_plot 工具：把数学表达式画成 PNG（matplotlib），落到文件库，
//! 回复里用 Markdown 图片语法引用即可在对话里直接看到。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

const SCRIPT: &str = "math_plot.py";

fn script_path(name: &str) -> PathBuf {
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts").join(name);
    if dev.exists() {
        return dev;
    }
    Path::new("scripts").join(name)
}

fn safe_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = if trimmed.is_empty() { "plot" } else { trimmed };
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.to_ascii_lowercase().ends_with(".png") {
        cleaned
    } else {
        format!("{cleaned}.png")
    }
}

pub(crate) struct MathPlotTool;

impl LocalTool for MathPlotTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_PLOT
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("function");
        if !matches!(kind, "function" | "parametric2d" | "surface3d" | "scatter" | "bar" | "hist") {
            return Err(format!("不支持的 kind：{kind}"));
        }

        let data_dir = ctx
            .db
            .data_dir
            .lock()
            .map(|dir| dir.clone())
            .map_err(|err| format!("读取数据目录失败：{err}"))?;
        let exports = data_dir.join("exports");
        std::fs::create_dir_all(&exports)
            .map_err(|err| format!("创建文件库目录失败：{err}"))?;
        let file_name = safe_name(
            value
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or("math-plot"),
        );
        let target = exports.join(&file_name);

        let exe = crate::infra::python_runtime::ensure_python_packages(
            &data_dir,
            &["numpy", "matplotlib", "sympy"],
            &["numpy", "matplotlib", "sympy"],
        )?;
        let script = script_path(SCRIPT);
        if !script.is_file() {
            return Err(format!("绘图脚本缺失：{}", script.display()));
        }

        let mut payload = value.clone();
        payload["output"] = json!(target.to_string_lossy().to_string());

        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new(&exe);
            command.creation_flags(0x0800_0000);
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
            .map_err(|err| format!("无法启动绘图进程：{err}"))?;
        child
            .stdin
            .as_mut()
            .ok_or("无法写入绘图进程")?
            .write_all(payload.to_string().as_bytes())
            .map_err(|err| format!("写入绘图进程失败：{err}"))?;
        let output = child
            .wait_with_output()
            .map_err(|err| format!("绘图进程失败：{err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("绘图失败：{}", stderr.lines().last().unwrap_or("未知错误")));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .rev()
            .find(|line| line.trim_start().starts_with('{'))
            .ok_or("绘图没有返回结果")?;
        let parsed: Value =
            serde_json::from_str(line).map_err(|err| format!("绘图结果解析失败：{err}"))?;
        if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            let error = parsed.get("error").and_then(Value::as_str).unwrap_or("未知错误");
            return Err(format!("绘图失败：{error}"));
        }
        let path = parsed
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let display = path.replace('\\', "/");
        Ok(ToolOutput::text(format!(
            "图像已生成：{display}\n在回复里用 Markdown 图片语法引用它即可让用户直接看到：![]({display})\n该文件同时出现在「文件库」。",
        )))
    }
}

static SPEC_PLOT: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "math_plot",
        "数学绘图（matplotlib）：把表达式/数据画成 PNG 存进文件库，用于解释函数、曲面、参数曲线、分布。\
         kind=function 画 y=f(x)；parametric2d 画 (x(t), y(t))；surface3d 画 z=f(x,y)；\
         scatter / bar / hist 画数据。expr 可以是字符串或数组（数组可带 label/color）。\
         生成后在回复里用 ![](路径) 引用，图片会直接显示在对话里。",
        json!({
            "type": "object",
            "required": ["kind"],
            "properties": {
                "kind": { "type": "string", "enum": ["function", "parametric2d", "surface3d", "scatter", "bar", "hist"] },
                "expr": {
                    "description": "表达式：字符串或数组；数组项可为 {expr,label,color}；parametric2d 用 {x,y}；surface3d 用 z 表达式",
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": {} }
                    ]
                },
                "x_range": { "type": "array", "items": { "type": "number" }, "description": "x 范围（默认 [-10,10]）" },
                "y_range": { "type": "array", "items": { "type": "number" }, "description": "surface3d 的 y 范围（默认 [-5,5]）" },
                "t_range": { "type": "array", "items": { "type": "number" }, "description": "参数 t 范围（默认 [0,2π]）" },
                "data": { "type": "array", "items": { "type": "number" }, "description": "scatter/bar/hist 的数据" },
                "title": { "type": "string", "description": "图标题（可用中文）" },
                "output": { "type": "string", "description": "文件名（不含扩展名也可）" },
                "elev": { "type": "number", "description": "3D 俯仰角（默认 30）" },
                "azim": { "type": "number", "description": "3D 方位角（默认 -60）" }
            }
        }),
    )
});
