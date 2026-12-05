/** Unified file library: every artifact the agents produce lives under
 *  `<data>/exports` and is listed here (recursive, newest first). */

export interface LibraryEntry {
  name: string;
  relPath: string;
  path: string;
  kind: string;
  sizeBytes: number;
  modifiedAt: number;
}

export const KIND_LABELS: Record<string, string> = {
  all: "全部",
  doc: "Word 文档",
  slide: "演示文稿",
  sheet: "表格",
  markdown: "Markdown",
  pdf: "PDF",
  image: "图片",
  data: "数据",
  code: "代码",
  archive: "压缩包",
  other: "其它",
};

const KIND_BADGES: Record<string, string> = {
  doc: "DOC",
  slide: "PPT",
  sheet: "XLS",
  markdown: "MD",
  pdf: "PDF",
  image: "IMG",
  data: "DAT",
  code: "CODE",
  archive: "ZIP",
  other: "FILE",
};

export function kindBadge(kind: string): string {
  return KIND_BADGES[kind] ?? "FILE";
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(2)} GB`;
}

export function formatModified(unixSeconds: number): string {
  if (unixSeconds === 0) return "";
  return new Date(unixSeconds * 1000).toLocaleString();
}

import { invoke } from "@tauri-apps/api/core";

/** List the whole library (recursive scan of `<data>/exports`). */
export function listLibrary(): Promise<LibraryEntry[]> {
  return invoke<LibraryEntry[]>("library_list");
}

/** Resolve a library entry to an absolute path (backend enforces the root). */
export function resolveLibraryPath(path: string): Promise<string> {
  return invoke<string>("library_resolve", { path });
}

/** Delete one library entry (permanent; the UI asks first). */
export function deleteLibraryFile(path: string): Promise<void> {
  return invoke<void>("library_delete", { path });
}

/** Group counts for the filter chips. */
export function countByKind(entries: LibraryEntry[]): Record<string, number> {
  const counts: Record<string, number> = { all: entries.length };
  for (const entry of entries) {
    counts[entry.kind] = (counts[entry.kind] ?? 0) + 1;
  }
  return counts;
}

/** 原样字节（docx-preview / 图片渲染用）。 */
export interface LibraryBytes {
  base64: string;
  mime: string;
  size: number;
}

export interface LibraryPdfPage {
  base64: string;
  mime: string;
  page: number;
  pageCount: number;
}

export interface LibrarySheet {
  name: string;
  rows: string[][];
  totalRows: number;
  totalCols: number;
  truncated: boolean;
}

export interface LibrarySheets {
  sheets: LibrarySheet[];
  size: number;
}

export interface LibrarySlide {
  index: number;
  title: string;
  lines: string[];
  notes: string;
  hasImage: boolean;
}

export interface LibrarySlides {
  slides: LibrarySlide[];
  size: number;
  slideCount: number;
}

/** 预览命令：按 path 读取（后端已校验必须落在文件库内）。 */
export function libraryPreviewBytes(path: string): Promise<LibraryBytes> {
  return invoke<LibraryBytes>("library_preview_bytes", { path });
}

export function libraryPreviewPdfPage(
  path: string,
  page: number,
  dpi = 144,
): Promise<LibraryPdfPage> {
  return invoke<LibraryPdfPage>("library_preview_pdf_page", { path, page, dpi });
}

export function libraryPreviewSheets(path: string): Promise<LibrarySheets> {
  return invoke<LibrarySheets>("library_preview_sheets", { path });
}

export function libraryPreviewSlides(path: string): Promise<LibrarySlides> {
  return invoke<LibrarySlides>("library_preview_slides", { path });
}

export function libraryPreviewText(path: string): Promise<string> {
  return invoke<string>("library_preview_text", { path });
}

/** base64 → ArrayBuffer（docx-preview 需要二进制）。 */
export function base64ToArrayBuffer(base64: string): ArrayBuffer {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes.buffer;
}

/** base64 → data URI（图片 / PDF 页面）。 */
export function toDataUri(base64: string, mime: string): string {
  if (base64.startsWith("data:")) return base64;
  return "data:" + (mime === "" ? "application/octet-stream" : mime) + ";base64," + base64;
}
