/**
 * Typed access to the built-in vector store (`get_vector_stats` command).
 *
 * Zero configuration by design: vectors live inside the same SQLite database
 * as everything else, under the active data directory.
 */

import { invoke } from "@tauri-apps/api/core";

/** Read-only store facts for the status card. */
export interface VectorStats {
  /** Stored chunk count across all documents. */
  count: number;
  /** Absolute path of the SQLite file hosting the vectors. */
  storagePath: string;
}

/** Read-only store facts for the status card. */
export async function getVectorStats(): Promise<VectorStats> {
  return invoke<VectorStats>("get_vector_stats");
}
