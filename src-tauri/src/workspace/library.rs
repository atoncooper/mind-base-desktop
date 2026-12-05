//! Local file library — every artifact the agents produce lands under
//! `<data>/exports` (resume / slides / manuscript exports / mind-map exports /
//! `write_file` deliveries). v1 surfaced these in per-feature pages; v2 has one
//! library view, so the scan is recursive and carries a semantic `kind`.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::State;

use crate::infra::db::Db;

/// Hard caps so a pathological exports tree cannot stall the UI.
const MAX_ENTRIES: usize = 2000;
const MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryEntry {
    /// File name including extension.
    pub name: String,
    /// Path relative to `<data>/exports` (folders joined with `/`).
    pub rel_path: String,
    /// Absolute path (validated to stay inside the library root).
    pub path: String,
    /// Semantic bucket used by the UI: doc / slide / sheet / markdown / pdf /
    /// image / data / code / other.
    pub kind: String,
    pub size_bytes: u64,
    /// Unix seconds.
    pub modified_at: u64,
}

pub(crate) fn library_root(data_dir: &Path) -> PathBuf {
    data_dir.join("exports")
}

/// Semantic kind of one extension. Kept in sync with the badge table in the
/// frontend (`FilesView.tsx`).
fn kind_of(ext: &str) -> &'static str {
    match ext {
        "doc" | "docx" | "odt" | "rtf" => "doc",
        "ppt" | "pptx" | "odp" | "key" => "slide",
        "xls" | "xlsx" | "ods" | "csv" | "tsv" => "sheet",
        "md" | "markdown" => "markdown",
        "pdf" => "pdf",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" => "image",
        "json" | "jsonl" | "yaml" | "yml" | "xml" | "toml" | "bib" => "data",
        "rs" | "ts" | "tsx" | "js" | "py" | "sh" | "ps1" | "html" | "css" | "tex" => "code",
        "zip" | "tar" | "gz" | "xmind" => "archive",
        _ => "other",
    }
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<LibraryEntry>,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_ENTRIES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_ENTRIES {
            return;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            walk(root, &path, depth + 1, out);
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_lowercase();
        out.push(LibraryEntry {
            name,
            rel_path: rel,
            path: path.to_string_lossy().to_string(),
            kind: kind_of(&ext).to_string(),
            size_bytes: meta.len(),
            modified_at: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0),
        });
    }
}

/// List the whole library, newest first. Creates `exports/` on first use so the
/// UI never has to special-case a missing root.
pub(crate) fn list_entries(root: &Path) -> Vec<LibraryEntry> {
    let _ = std::fs::create_dir_all(root);
    let mut entries = Vec::new();
    walk(root, root, 0, &mut entries);
    entries.sort_by(|a, b| b.modified_at.cmp(&a.modified_at).then(a.name.cmp(&b.name)));
    entries
}

/// Resolve a library path, refusing anything outside `<data>/exports`.
pub(crate) fn resolve_path(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(raw.trim());
    let root = root
        .canonicalize()
        .map_err(|err| format!("文件库目录不可用：{err}"))?;
    let resolved = candidate
        .canonicalize()
        .map_err(|err| format!("文件不存在或不可读：{err}"))?;
    if !resolved.starts_with(&root) {
        return Err("只能操作文件库内的文件".to_string());
    }
    Ok(resolved)
}

#[tauri::command]
pub async fn library_list(db: State<'_, Db>) -> Result<Vec<LibraryEntry>, String> {
    let dir = db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let root = library_root(&dir);
    tauri::async_runtime::spawn_blocking(move || list_entries(&root))
        .await
        .map_err(|err| format!("文件库扫描失败：{err}"))
}

#[tauri::command]
pub async fn library_resolve(db: State<'_, Db>, path: String) -> Result<String, String> {
    let dir = db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let root = library_root(&dir);
    let resolved = resolve_path(&root, &path)?;
    Ok(resolved.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn library_delete(db: State<'_, Db>, path: String) -> Result<(), String> {
    let dir = db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let root = library_root(&dir);
    let resolved = resolve_path(&root, &path)?;
    std::fs::remove_file(&resolved).map_err(|err| format!("删除失败：{err}"))
}


// ---------------------------------------------------------------------------
// In-app preview: bytes (docx-preview) / PDF pages / sheets / slides
// ---------------------------------------------------------------------------

/// Raw file bytes for front-end renderers (docx-preview, image tags).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryBytes {
    pub base64: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
    pub total_cols: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySheets {
    pub sheets: Vec<LibrarySheet>,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySlide {
    pub index: u32,
    pub title: String,
    pub lines: Vec<String>,
    pub notes: String,
    pub has_image: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySlides {
    pub slides: Vec<LibrarySlide>,
    pub size: u64,
    pub slide_count: u32,
}

const BYTES_CAP: u64 = 80 * 1024 * 1024;

fn mime_of(ext: &str) -> &'static str {
    match ext {
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "md" => "text/markdown",
        _ => "application/octet-stream",
    }
}

fn resolve_in_library(db: &Db, raw: &str) -> Result<(PathBuf, PathBuf), String> {
    let dir = db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let root = library_root(&dir);
    let target = resolve_path(&root, raw)?;
    Ok((dir, target))
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

/// 原样字节（docx-preview / <img> 用；≤80MB）。
#[tauri::command]
pub async fn library_preview_bytes(db: State<'_, Db>, path: String) -> Result<LibraryBytes, String> {
    let (_, target) = resolve_in_library(&db, &path)?;
    let size = std::fs::metadata(&target)
        .map_err(|err| format!("无法读取文件信息：{err}"))?
        .len();
    if size > BYTES_CAP {
        return Err(format!("文件过大（{size} 字节），无法在应用内预览"));
    }
    let bytes = std::fs::read(&target).map_err(|err| format!("读取失败：{err}"))?;
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(LibraryBytes {
        base64: encoded,
        mime: mime_of(&extension_of(&target)).to_string(),
        size,
    })
}

/// PDF 单页渲染（复用科研模块的 pdfium 侧车）。
#[tauri::command]
pub async fn library_preview_pdf_page(
    db: State<'_, Db>,
    path: String,
    page: u32,
    dpi: Option<u32>,
) -> Result<crate::workspace::research::files::ResearchFilePdfPage, String> {
    if page == 0 {
        return Err("页码必须从 1 开始".to_string());
    }
    let (dir, target) = resolve_in_library(&db, &path)?;
    if extension_of(&target) != "pdf" {
        return Err("仅支持 PDF 文件".to_string());
    }
    let dpi = dpi.unwrap_or(144).clamp(72, 200);
    tauri::async_runtime::spawn_blocking(move || {
        crate::workspace::research::files::render_pdf_page(&dir, &target, page, dpi)
    })
    .await
    .map_err(|err| format!("PDF 渲染任务失败：{err}"))?
}

/// 表格预览：xlsx / xlsm / csv / tsv 的逐 sheet 行数据。
#[tauri::command]
pub async fn library_preview_sheets(db: State<'_, Db>, path: String) -> Result<LibrarySheets, String> {
    let (dir, target) = resolve_in_library(&db, &path)?;
    match extension_of(&target).as_str() {
        "xlsx" | "xlsm" | "csv" | "tsv" => {}
        other => return Err(format!("仅支持表格文件预览（当前：{other}）")),
    }
    let stdout = tauri::async_runtime::spawn_blocking(move || {
        crate::infra::python_runtime::ensure_python_packages(&dir, &["openpyxl"], &["openpyxl"])?;
        crate::workspace::research::files::run_python_script(
            &dir,
            "xlsx_preview.py",
            false,
            false,
            &[target.to_string_lossy().to_string()],
            "表格预览",
        )
    })
    .await
    .map_err(|err| format!("表格预览任务失败：{err}"))??;
    parse_sheets(&stdout)
}

fn parse_sheets(stdout: &str) -> Result<LibrarySheets, String> {
    #[derive(serde::Deserialize)]
    struct Payload {
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        sheets: Vec<LibrarySheet>,
        #[serde(default)]
        size: u64,
        #[serde(default)]
        error: String,
    }
    let line = crate::workspace::research::files::last_json_line(stdout);
    let payload: Payload = serde_json::from_str(line)
        .map_err(|err| format!("表格预览输出无法解析：{err}"))?;
    if !payload.ok {
        return Err(if payload.error.trim().is_empty() {
            "表格预览失败（未知原因）".to_string()
        } else {
            payload.error
        });
    }
    Ok(LibrarySheets {
        sheets: payload.sheets,
        size: payload.size,
    })
}

/// 演示文稿预览：pptx 的逐页标题 / 要点 / 备注。
#[tauri::command]
pub async fn library_preview_slides(db: State<'_, Db>, path: String) -> Result<LibrarySlides, String> {
    let (dir, target) = resolve_in_library(&db, &path)?;
    if extension_of(&target) != "pptx" {
        return Err("仅支持 .pptx 文件预览".to_string());
    }
    let stdout = tauri::async_runtime::spawn_blocking(move || {
        crate::infra::python_runtime::ensure_python_packages(&dir, &["pptx"], &["python-pptx"])?;
        crate::workspace::research::files::run_python_script(
            &dir,
            "pptx_preview.py",
            false,
            false,
            &[target.to_string_lossy().to_string()],
            "演示文稿预览",
        )
    })
    .await
    .map_err(|err| format!("演示文稿预览任务失败：{err}"))??;
    parse_slides(&stdout)
}

fn parse_slides(stdout: &str) -> Result<LibrarySlides, String> {
    #[derive(serde::Deserialize)]
    struct Payload {
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        slides: Vec<LibrarySlide>,
        #[serde(default)]
        size: u64,
        #[serde(default, rename = "slideCount")]
        slide_count: u32,
        #[serde(default)]
        error: String,
    }
    let line = crate::workspace::research::files::last_json_line(stdout);
    let payload: Payload = serde_json::from_str(line)
        .map_err(|err| format!("演示文稿预览输出无法解析：{err}"))?;
    if !payload.ok {
        return Err(if payload.error.trim().is_empty() {
            "演示文稿预览失败（未知原因）".to_string()
        } else {
            payload.error
        });
    }
    let slide_count = if payload.slide_count == 0 {
        payload.slides.len() as u32
    } else {
        payload.slide_count
    };
    Ok(LibrarySlides {
        slides: payload.slides,
        size: payload.size,
        slide_count,
    })
}

/// 文本预览（md / txt / csv 源码 / 代码；≤2MB，超出截断）。
#[tauri::command]
pub fn library_preview_text(db: State<'_, Db>, path: String) -> Result<String, String> {
    const TEXT_CAP: u64 = 2 * 1024 * 1024;
    let (_, target) = resolve_in_library(&db, &path)?;
    let size = std::fs::metadata(&target)
        .map_err(|err| format!("无法读取文件信息：{err}"))?
        .len();
    let bytes = std::fs::read(&target).map_err(|err| format!("读取失败：{err}"))?;
    if bytes.contains(&0) {
        return Err("这是二进制文件，无法按文本预览".to_string());
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    if size > TEXT_CAP {
        let clipped: String = text.chars().take(200_000).collect();
        return Ok(format!("{clipped}\n\n…（文件较大，仅预览前 200000 字符）"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_cover_the_office_formats() {
        assert_eq!(kind_of("docx"), "doc");
        assert_eq!(kind_of("pptx"), "slide");
        assert_eq!(kind_of("xlsx"), "sheet");
        assert_eq!(kind_of("md"), "markdown");
        assert_eq!(kind_of("weird"), "other");
    }

    #[test]
    fn scan_is_recursive_newest_first_and_skips_dotfiles() {
        let temp = std::env::temp_dir().join(format!("mblib-{}", crate::infra::db::local_id()));
        let nested = temp.join("research");
        std::fs::create_dir_all(&nested).expect("mkdir");
        std::fs::write(temp.join("a.md"), "x").expect("write");
        std::fs::write(nested.join("b.docx"), "xx").expect("write");
        std::fs::write(temp.join(".hidden"), "x").expect("write");
        let entries = list_entries(&temp);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"a.md"));
        assert!(names.contains(&"b.docx"));
        assert!(!names.contains(&".hidden"));
        let docx = entries.iter().find(|e| e.name == "b.docx").expect("docx");
        assert_eq!(docx.rel_path, "research/b.docx");
        assert_eq!(docx.kind, "doc");
        std::fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn resolution_refuses_paths_outside_the_library() {
        let temp = std::env::temp_dir().join(format!("mblib2-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(&temp).expect("mkdir");
        std::fs::write(temp.join("ok.md"), "x").expect("write");
        assert!(resolve_path(&temp, temp.join("ok.md").to_str().unwrap()).is_ok());
        assert!(resolve_path(&temp, "C:/Windows/win.ini").is_err());
        std::fs::remove_dir_all(&temp).ok();
    }
}
