/**
 * Typed access to the document commands (`list_documents` /
 * `delete_document` on the Rust side).
 *
 * Rows come from every ingestion source — local files (`ingest_files`) and
 * URL captures. Video 分P ingestion and its progress `Channel` were removed
 * together with the Bilibili integration.
 */

import { invoke } from "@tauri-apps/api/core";

/** One ingested document as shown in the workspace document list. */
export interface DocumentRow {
  docId: string;
  bvid: string;
  pageIndex: number;
  videoTitle: string;
  pageTitle: string;
  source: string;
  status: "done" | "failed" | "processing" | "pending";
  error: string;
  chunkCount: number;
  charCount: number;
  embedModel: string;
  embedDim: number;
  updatedAt: number;
  /** Empty for file documents — they have no watch URL. */
  url: string;
  /** video | file */
  sourceType: string;
  /** Absolute local path (file documents only, else empty). */
  filePath: string;
}

/** List every ingested document, newest first. */
export function listDocuments(): Promise<DocumentRow[]> {
  return invoke<DocumentRow[]>("list_documents");
}

/** Delete one document's vectors and metadata row; resolves to rows removed. */
export function deleteDocument(docId: string): Promise<number> {
  return invoke<number>("delete_document", { docId });
}
