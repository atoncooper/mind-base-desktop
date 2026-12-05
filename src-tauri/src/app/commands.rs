//! IPC surface exposed to the webview.
//!
//! Every `#[tauri::command]` of the domain packages is registered here and
//! nowhere else, grouped by package so the boundary between UI and logic is
//! one file to read.

use tauri::Wry;

/// 本会话修改过的文件清单（工作区 / 科研项目对话用）。
#[tauri::command]
pub fn chat_file_edits(
    db: tauri::State<'_, crate::infra::db::Db>,
    session_id: String,
) -> Result<Vec<crate::agent::core::FileEditRow>, String> {
    crate::agent::core::list_file_edits(&db, &session_id)
}

/// 工作区当前的 git 改动（已跟踪 + 未跟踪），供对话里的「已编辑文件」卡片使用。
#[tauri::command]
pub fn workspace_git_changes(
    db: tauri::State<'_, crate::infra::db::Db>,
    path: String,
    session_id: Option<String>,
) -> Result<Vec<crate::workspace::git_changes::GitFileChange>, String> {
    let baseline = session_id
        .as_deref()
        .and_then(|id| crate::agent::core::git_baseline_of(&db, id));
    crate::workspace::git_changes::collect(&path, baseline.as_ref())
}

/// 单文件 diff（基线 → 当前），供右侧代码查看器使用。
#[tauri::command]
pub fn workspace_file_diff(
    db: tauri::State<'_, crate::infra::db::Db>,
    path: String,
    session_id: Option<String>,
    file: String,
) -> Result<crate::workspace::git_changes::FileDiff, String> {
    let baseline = session_id
        .as_deref()
        .and_then(|id| crate::agent::core::git_baseline_of(&db, id));
    crate::workspace::git_changes::file_diff(&path, baseline.as_ref(), &file)
}

/// 工作区目录树（右侧抽屉用）：一次只列一层，展开时按需加载，
/// 因此不限制深度/节点数，也不会因为大仓库卡住。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNode {
    pub name: String,
    /// 绝对路径（前端展开时直接用它请求下一层）。
    pub path: String,
    pub kind: String,
    #[serde(default)]
    pub size: u64,
    /// 目录下是否还有内容（决定是否显示展开箭头）。
    #[serde(default)]
    pub has_children: bool,
    #[serde(default)]
    pub children: Vec<WorkspaceNode>,
}

fn list_dir_entries(dir: &std::path::Path) -> Vec<WorkspaceNode> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" {
            continue;
        }
        let absolute = path.to_string_lossy().to_string();
        let is_dir = path.is_dir();
        if is_dir {
            let has_children = std::fs::read_dir(&path)
                .map(|mut iter| iter.next().is_some())
                .unwrap_or(false);
            dirs.push(WorkspaceNode {
                name,
                path: absolute,
                kind: "dir".to_string(),
                size: 0,
                has_children,
                children: Vec::new(),
            });
        } else {
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            files.push(WorkspaceNode {
                name,
                path: absolute,
                kind: "file".to_string(),
                size,
                has_children: false,
                children: Vec::new(),
            });
        }
    }
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    dirs.extend(files);
    dirs
}

/// 列出工作区（或指定目录）的一层内容。path 为空时取会话绑定的工作区根。
#[tauri::command]
pub async fn workspace_tree(
    db: tauri::State<'_, crate::infra::db::Db>,
    session_id: Option<String>,
    path: Option<String>,
) -> Result<WorkspaceNode, String> {
    let explicit = path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let dir = match explicit {
        Some(dir) => dir,
        None => {
            let session_id = session_id.unwrap_or_default();
            let conn = db.conn.lock().map_err(|err| format!("数据库锁失败：{err}"))?;
            crate::agent::core::workspace_of_conn(&conn, &session_id)
                .ok_or_else(|| "当前对话没有绑定工作区".to_string())?
        }
    };
    if !dir.is_dir() {
        return Err(format!("目录不存在：{}", dir.display()));
    }
    let name = dir
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.to_string_lossy().to_string());
    let absolute = dir.to_string_lossy().to_string();
    let children = tauri::async_runtime::spawn_blocking(move || list_dir_entries(&dir))
        .await
        .map_err(|err| format!("读取目录失败：{err}"))?;
    Ok(WorkspaceNode {
        name,
        path: absolute,
        kind: "dir".to_string(),
        size: 0,
        has_children: !children.is_empty(),
        children,
    })
}

/// 工作区文件预览（左侧抽屉）：文本/代码/图片返回内容，二进制只给元信息。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFilePreview {
    pub name: String,
    pub path: String,
    pub size: u64,
    /// text | image | binary | too_large
    pub kind: String,
    pub content: String,
    pub language: String,
    pub truncated: bool,
}

const PREVIEW_TEXT_CAP: u64 = 400 * 1024;
const PREVIEW_HARD_CAP: u64 = 4 * 1024 * 1024;

fn language_of(ext: &str) -> &'static str {
    match ext {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "py" => "python",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "swift" => "swift",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "lua" => "lua",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" => "powershell",
        "sql" => "sql",
        "css" | "scss" | "less" => "css",
        "html" | "htm" | "vue" | "svelte" => "markup",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        "xml" | "svg" => "markup",
        _ => "",
    }
}

fn is_image_ext(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg")
}

/// 预览一个工作区文件：文本/代码返回内容（超限截断），图片返回元信息，其它返回 binary。
#[tauri::command]
pub async fn workspace_read_file(
    db: tauri::State<'_, crate::infra::db::Db>,
    path: String,
    session_id: Option<String>,
) -> Result<WorkspaceFilePreview, String> {
    let target = std::path::PathBuf::from(path.trim());
    if !target.is_file() {
        return Err("文件不存在".to_string());
    }
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        let root = {
            let conn = db.conn.lock().map_err(|err| format!("数据库锁失败：{err}"))?;
            crate::agent::core::workspace_of_conn(&conn, &session_id)
        };
        if let Some(root) = root {
            let root = std::fs::canonicalize(&root).unwrap_or(root);
            let real = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
            if !real.starts_with(&root) {
                return Err("只能预览当前工作区内的文件".to_string());
            }
        }
    }
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = target
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    let meta = std::fs::metadata(&target).map_err(|err| format!("读取文件信息失败：{err}"))?;
    let size = meta.len();
    let mut preview = WorkspaceFilePreview {
        name,
        path: target.to_string_lossy().to_string(),
        size,
        kind: "binary".to_string(),
        content: String::new(),
        language: language_of(&ext).to_string(),
        truncated: false,
    };
    if is_image_ext(&ext) {
        preview.kind = "image".to_string();
        return Ok(preview);
    }
    if size > PREVIEW_HARD_CAP {
        preview.kind = "too_large".to_string();
        return Ok(preview);
    }
    let bytes = tauri::async_runtime::spawn_blocking(move || std::fs::read(&target))
        .await
        .map_err(|err| format!("读取文件失败：{err}"))?
        .map_err(|err| format!("读取文件失败：{err}"))?;
    let head = &bytes[..bytes.len().min(8192)];
    if head.contains(&0) {
        return Ok(preview);
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    let truncated = size > PREVIEW_TEXT_CAP;
    let content: String = if truncated {
        text.chars().take(PREVIEW_TEXT_CAP as usize).collect()
    } else {
        text
    };
    preview.kind = "text".to_string();
    preview.content = content;
    preview.truncated = truncated;
    Ok(preview)
}

/// 当前会话里正在运行的 agent（含各自的 DAG 计划与当前步骤）。
#[tauri::command]
pub fn chat_live_agents(session_id: String) -> Vec<crate::agent::harness::LiveAgentView> {
    crate::agent::harness::live_agents::list(&session_id)
}

/// 撤销一个运行中的子代理（临时工解雇）：步边界退出。
#[tauri::command]
pub fn chat_agent_revoke(session_id: String, agent_id: String) -> Result<(), String> {
    crate::agent::harness::live_agents::cancel(&session_id, &agent_id);
    Ok(())
}

/// 当前运行中的单元（后台 Agent / 终端命令），可按会话过滤。
#[tauri::command]
pub fn runtime_units_list(
    session_id: Option<String>,
) -> Vec<crate::agent::harness::runtime_units::RuntimeUnitView> {
    let filter = session_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    crate::agent::harness::runtime_units::list()
        .into_iter()
        .filter(|unit| {
            filter
                .as_deref()
                .map(|id| unit.session_id == id)
                .unwrap_or(true)
        })
        .collect()
}

/// 后台任务面板的一行：运行中的进程（内存注册表）+ 已结束的历史（SQLite）。
///
/// `status` 为 running 时表示仍在运行；其余是历史状态：
/// exited / failed / stopped / timeout / interrupted。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskView {
    pub task_id: String,
    pub session_id: String,
    pub kind: String,
    pub label: String,
    pub owner: String,
    pub pid: Option<u32>,
    pub status: String,
    pub exit_code: Option<i32>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub elapsed_secs: u64,
    pub stdout_path: Option<String>,
    pub stderr_path: Option<String>,
}

fn history_view(record: crate::repositories::background_tasks::BackgroundTaskRecord) -> BackgroundTaskView {
    let elapsed_secs = record
        .finished_at
        .map(|end| (end - record.started_at).max(0) as u64)
        .unwrap_or(0);
    BackgroundTaskView {
        task_id: record.task_id,
        session_id: record.session_id,
        kind: record.kind,
        label: record.label,
        owner: record.owner,
        pid: record.pid,
        status: record.status,
        exit_code: record.exit_code,
        started_at: record.started_at,
        finished_at: record.finished_at,
        elapsed_secs,
        stdout_path: record.stdout_path,
        stderr_path: record.stderr_path,
    }
}

/// 某个会话的后台任务：先运行中，再历史（各按开始时间倒序）。
///
/// 会话隔离就落在这里：`session_id` 之外的任务（别的会话发起的、或运行
/// 注册表里的全局残留）一律不返回。
#[tauri::command]
pub fn background_tasks_list(
    db: tauri::State<'_, crate::infra::db::Db>,
    session_id: String,
) -> Result<Vec<BackgroundTaskView>, String> {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows: Vec<BackgroundTaskView> = crate::agent::harness::runtime_units::list()
        .into_iter()
        .filter(|unit| unit.session_id == session_id)
        .map(|unit| BackgroundTaskView {
            task_id: unit.id,
            session_id: unit.session_id,
            kind: unit.kind,
            label: unit.label,
            owner: unit.owner,
            pid: unit.pid,
            status: "running".to_string(),
            exit_code: None,
            started_at: unit.started_at,
            finished_at: None,
            elapsed_secs: unit.elapsed_secs,
            stdout_path: unit.stdout_path,
            stderr_path: unit.stderr_path,
        })
        .collect();
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let history =
        crate::repositories::background_tasks::list_history_conn(&conn, &session_id, 50)?;
    drop(conn);
    rows.extend(history.into_iter().map(history_view));
    Ok(rows)
}

/// 停止一个运行中的单元。
#[tauri::command]
pub fn runtime_unit_stop(id: String) -> Result<(), String> {
    crate::agent::harness::runtime_units::stop(&id)
}

/// 停止运行中的单元：给 session_id 就只停这个会话的（面板按会话隔离）。
#[tauri::command]
pub fn runtime_stop_all(session_id: Option<String>) -> usize {
    match session_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
    {
        Some(id) => crate::agent::harness::runtime_units::stop_all_for_session(&id),
        None => crate::agent::harness::runtime_units::stop_all(),
    }
}


/// 后台任务的输出预览：命令读取 stdout/stderr 日志尾部，Agent 返回任务结果摘要。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeUnitOutput {
    pub stdout: String,
    pub stderr: String,
}

fn tail_of(path: &str, limit: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(limit);
    String::from_utf8_lossy(&bytes[start..]).to_string()
}

/// 读取某个任务（运行中或已结束）的输出尾部。
///
/// 运行中的从注册表拿日志路径；已结束的落到历史账本里，仍能回看。传了
/// `session_id` 时校验归属，避免从别的会话面板读到不属于它的任务。
#[tauri::command]
pub fn runtime_unit_output(
    db: tauri::State<'_, crate::infra::db::Db>,
    id: String,
    session_id: Option<String>,
) -> Result<RuntimeUnitOutput, String> {
    let expected = session_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let running = crate::agent::harness::runtime_units::list()
        .into_iter()
        .find(|row| row.id == id);
    let (owner_session, stdout_path, stderr_path) = if let Some(unit) = running {
        (unit.session_id, unit.stdout_path, unit.stderr_path)
    } else {
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        let record = crate::repositories::background_tasks::get_conn(&conn, &id)?
            .ok_or_else(|| format!("后台任务不存在或已结束：{id}"))?;
        (record.session_id, record.stdout_path, record.stderr_path)
    };
    if let Some(expected) = expected {
        if expected != owner_session {
            return Err("该后台任务不属于当前会话".to_string());
        }
    }
    let stdout = stdout_path
        .as_deref()
        .map(|path| tail_of(path, 16 * 1024))
        .unwrap_or_default();
    let stderr = stderr_path
        .as_deref()
        .map(|path| tail_of(path, 16 * 1024))
        .unwrap_or_default();
    Ok(RuntimeUnitOutput { stdout, stderr })
}

/// Attach the full command registry to the builder.
pub(crate) fn register(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    builder.invoke_handler(
tauri::generate_handler![
        // llm
        crate::llm::api_keys::list_api_keys,
        crate::llm::api_keys::provider_catalog,
        crate::llm::api_keys::provider_models,
        crate::llm::api_keys::provider_models_page,
        crate::llm::api_keys::list_provider_models,
        crate::llm::api_keys::save_provider_config,
        crate::llm::api_keys::clear_provider_key,
        crate::llm::api_keys::test_provider_config,
        crate::llm::api_keys::test_proxy,
        crate::llm::api_keys::set_default_provider,
        // infra
        crate::infra::config::get_config,
        crate::infra::config::set_config,
        crate::infra::db::get_data_dir,
        crate::infra::db::set_data_dir,
        crate::infra::db::reset_data_dir,
        crate::infra::ssh::ssh_hosts_list,
        crate::infra::ssh::ssh_hosts_save,
        crate::infra::ssh::ssh_host_test,
        crate::infra::ssh::ssh_host_trust_fingerprint,
        crate::infra::ssh::ssh_host_forget_fingerprint,
        crate::infra::ssh::ssh_connect,
        crate::infra::ssh::ssh_write,
        crate::infra::ssh::ssh_resize,
        crate::infra::ssh::ssh_disconnect,
        crate::infra::ssh::ssh_sessions_list,
        crate::infra::ssh::sftp_list,
        crate::infra::ssh::sftp_download,
        crate::infra::ssh::sftp_upload,
        crate::infra::ssh::sftp_mkdir,
        crate::infra::ssh::sftp_delete,
        crate::infra::ssh::ssh_forward_add,
        crate::infra::ssh::ssh_forward_remove,
        crate::infra::ssh::ssh_forward_list,
        crate::infra::updater::check_update,
        crate::infra::updater::download_update,
        crate::infra::updater::run_update_installer,
        crate::infra::updater::updater_check,
        crate::infra::updater::updater_install,
        // knowledge
        crate::knowledge::vectors::get_vector_stats,
        crate::knowledge::vectors::upsert_doc_chunks,
        crate::knowledge::vectors::search_vectors,
        crate::knowledge::vectors::delete_doc_vectors,
        crate::knowledge::ingest::delete_document,
        crate::knowledge::ingest::list_documents,
        crate::knowledge::ingest::search_knowledge,
        crate::knowledge::file_ingest::scan_import_paths,
        crate::knowledge::file_ingest::ingest_files,
        crate::knowledge::web_capture::capture_urls,
        // media
        crate::media::ffmpeg::ffmpeg_status,
        crate::media::whisper_server::local_asr_model_status,
        crate::media::whisper_server::local_asr_model_download,
        crate::media::ocr_server::local_ocr_model_status,
        crate::media::ocr_server::local_ocr_model_download,
        // workspace
        crate::workspace::notes::notes_list,
        crate::workspace::notes::note_create,
        crate::workspace::notes::note_get,
        crate::workspace::notes::note_update,
        crate::workspace::notes::note_save,
        crate::workspace::notes::note_rename,
        crate::workspace::notes::note_delete,
        crate::workspace::notes::note_toggle_pin,
        crate::workspace::notes::revisions_list,
        crate::workspace::notes::revision_get,
        crate::workspace::notes::revision_restore,
        crate::workspace::research::research_projects_list,
        crate::workspace::research::research_project_create,
        crate::workspace::research::research_project_get,
        crate::workspace::research::research_project_update,
        crate::workspace::research::research_stage_update,
        crate::workspace::research::research_artifact_add,
        crate::workspace::research::research_events_list,
        crate::workspace::research::research_ask,
        crate::workspace::research::research_advice_latest,
        crate::workspace::research::research_advice_list,
        crate::workspace::research::research_stage_gate_set,
        crate::workspace::research::research_overview_stats,
        crate::workspace::research::research_venue_recommend,
        crate::workspace::research::research_plan_get,
        crate::workspace::research::research_plan_generate,
        crate::workspace::research::research_plan_task_set,
        crate::workspace::research::research_files_list,
        crate::workspace::research::research_file_read,
        crate::workspace::research::research_file_image,
        crate::workspace::research::research_file_pdf_page,
        crate::workspace::research::research_file_docx_html,
        crate::workspace::research::research_file_open_path,
        crate::workspace::research::research_file_bytes,
        crate::workspace::research::research_import_paper,
        crate::workspace::research::research_file_import,
        crate::agent::core::chat_live_state,
        crate::workspace::manuscript::manuscript_documents_list,
        crate::workspace::manuscript::manuscript_document_create,
        crate::workspace::manuscript::manuscript_document_update,
        crate::workspace::manuscript::manuscript_document_delete,
        crate::workspace::manuscript::manuscript_list,
        crate::workspace::manuscript::manuscript_save,
        crate::workspace::manuscript::manuscript_delete,
        crate::workspace::manuscript::export_docx,
        crate::workspace::manuscript::export_latex,
        crate::workspace::literature::literature_list,
        crate::workspace::literature::literature_download_pdf,
        crate::workspace::literature::literature_import,
        crate::workspace::literature::literature_verify,
        crate::workspace::literature::literature_delete,
        crate::workspace::literature::literature_export_bibtex,
        crate::workspace::dataset::dataset_list,
        crate::workspace::dataset::dataset_import,
        crate::workspace::dataset::analysis_run,
        crate::workspace::dataset::analysis_script_import,
        crate::workspace::dataset::analysis_scripts_list,
        crate::workspace::resume::exports_list,
        crate::workspace::workspaces::workspace_list,
        crate::workspace::workspaces::workspace_open,
        crate::workspace::workspaces::workspace_rename,
        crate::workspace::workspaces::workspace_remove,
        crate::workspace::library::library_list,
        crate::workspace::library::library_preview_bytes,
        crate::workspace::library::library_preview_pdf_page,
        crate::workspace::library::library_preview_sheets,
        crate::workspace::library::library_preview_slides,
        crate::workspace::library::library_preview_text,
        crate::workspace::library::library_resolve,
        crate::workspace::library::library_delete,
        crate::workspace::mindmap::mindmap_create,
        crate::workspace::mindmap::mindmap_list,
        crate::workspace::mindmap::mindmap_get,
        crate::workspace::mindmap::mindmap_save,
        crate::workspace::mindmap::mindmap_rename,
        crate::workspace::mindmap::mindmap_delete,
        crate::workspace::mindmap::mindmap_export_save,
        crate::workspace::mindmap::mindmap_icon_pack_save,
        crate::workspace::mindmap::mindmap_icon_pack_list,
        crate::workspace::mindmap::mindmap_icon_pack_delete,
        crate::workspace::mindmap::mindmap_snapshot_create,
        crate::workspace::mindmap::mindmap_snapshot_list,
        crate::workspace::mindmap::mindmap_snapshot_restore,
        crate::workspace::mindmap::mindmap_template_save,
        crate::workspace::mindmap::mindmap_template_list,
        crate::workspace::mindmap::mindmap_template_delete,
        // agent
        crate::agent::core::chat_sessions_list,
        crate::agent::core::chat_new_topic,
        chat_file_edits,
        workspace_git_changes,
        workspace_file_diff,
        chat_agent_revoke,
        workspace_tree,
        workspace_read_file,
        chat_live_agents,
        runtime_units_list,
        background_tasks_list,
        runtime_unit_stop,
        runtime_stop_all,
        runtime_unit_output,
        crate::agent::core::chat_session_create,
        crate::agent::core::chat_session_set_workspace,
        crate::agent::core::chat_session_rename,
        crate::agent::core::chat_session_delete,
        crate::agent::core::chat_history,
        crate::agent::core::chat_ask,
        crate::agent::core::stop_chat,
        crate::agent::harness::harness_health,
        crate::agent::harness::harness_tools,
        crate::agent::core::chat_summarize,
        crate::agent::core::chat_summary_get,
        crate::agent::skills::skills_list,
        crate::agent::skills::skills_set_enabled,
        crate::agent::skills::skills_open_dir,
        crate::agent::skills::skills_install_from_path,
        crate::agent::skills::skills_install_zip,
        crate::agent::skills::skills_store_search,
        crate::agent::skills::skills_store_install,
        crate::agent::skills::skills_uninstall,
        crate::agent::harness::tasks::agent_task_inject,
        crate::agent::harness::tasks::agent_task_stop,
        crate::agent::harness::tasks::agent_task_get,
        crate::agent::harness::tasks::agent_task_list,
    ])
}
