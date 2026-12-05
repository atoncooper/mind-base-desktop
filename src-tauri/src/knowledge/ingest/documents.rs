//! documents 表的读取：文档列表与删除命令。
//!
//! 视频分P 的写入端（状态流转）随 B 站功能一并移除；文件入库
//! （`file_ingest`）自带写入逻辑，这里只保留两侧共用的读取/删除。

use rusqlite::params;
use serde::Serialize;
use tauri::State;

use crate::infra::db::Db;
use crate::knowledge::vectors;

/// One ingested document, as shown in the workspace document list.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentRow {
    pub doc_id: String,
    pub bvid: String,
    pub page_index: i64,
    pub video_title: String,
    pub page_title: String,
    /// asr | basic_info | file extension
    pub source: String,
    /// done | failed | processing | pending
    pub status: String,
    pub error: String,
    pub chunk_count: i64,
    pub char_count: i64,
    pub embed_model: String,
    pub embed_dim: i64,
    pub updated_at: i64,
    pub url: String,
    /// video | file — file documents carry an absolute local path instead of
    /// a video identity.
    pub source_type: String,
    pub file_path: String,
}

/// Canonical watch URL for one video 分P (empty bvid → no URL).
pub(super) fn page_url(bvid: &str, page_index: i64) -> String {
    format!("https://www.bilibili.com/video/{bvid}?p={page_index}")
}

/// Delete one ingested document (vectors + metadata row together).
#[tauri::command]
pub fn delete_document(doc_id: String, db: State<'_, Db>) -> Result<usize, String> {
    let doc_id = doc_id.trim().to_string();
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let tx = conn
        .unchecked_transaction()
        .map_err(|err| format!("failed to begin transaction: {err}"))?;
    let removed = vectors::delete_doc_conn(&tx, &doc_id)?;
    tx.execute("DELETE FROM documents WHERE doc_id = ?1", params![doc_id])
        .map_err(|err| format!("failed to delete document row: {err}"))?;
    tx.commit()
        .map_err(|err| format!("failed to commit delete: {err}"))?;
    Ok(removed)
}

/// List every ingested document, newest first.
#[tauri::command]
pub fn list_documents(db: State<'_, Db>) -> Result<Vec<DocumentRow>, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let mut statement = conn
        .prepare(
            "SELECT doc_id, bvid, page_index, video_title, page_title, source, status, error,
                    chunk_count, char_count, embed_model, embed_dim, updated_at,
                    source_type, file_path
             FROM documents ORDER BY updated_at DESC",
        )
        .map_err(|err| format!("failed to list documents: {err}"))?;
    let rows = statement
        .query_map([], |row| {
            let doc_id: String = row.get(0)?;
            let bvid: String = row.get(1)?;
            let page_index: i64 = row.get(2)?;
            // File documents (source_type = 'file') have no video identity —
            // their bvid column is empty and a watch URL would be bogus.
            let source_type: String = row.get(13)?;
            let file_path: String = row.get(14)?;
            let url = if bvid.is_empty() {
                String::new()
            } else {
                page_url(&bvid, page_index)
            };
            Ok(DocumentRow {
                url,
                doc_id,
                bvid,
                page_index,
                video_title: row.get(3)?,
                page_title: row.get(4)?,
                source: row.get(5)?,
                status: row.get(6)?,
                error: row.get(7)?,
                chunk_count: row.get(8)?,
                char_count: row.get(9)?,
                embed_model: row.get(10)?,
                embed_dim: row.get(11)?,
                updated_at: row.get(12)?,
                source_type,
                file_path,
            })
        })
        .map_err(|err| format!("failed to query documents: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read documents: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_url_shape_is_stable() {
        assert_eq!(
            page_url("BV1AbCdEfGhI", 3),
            "https://www.bilibili.com/video/BV1AbCdEfGhI?p=3"
        );
    }
}
