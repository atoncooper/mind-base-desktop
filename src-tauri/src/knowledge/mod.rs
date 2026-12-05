//! Knowledge pipeline: acquisition → extraction → chunking → vectors.
//!
//! - [`ingest`] — document bookkeeping and knowledge search.
//! - [`file_ingest`] — local document import (text extraction + OCR).
//! - [`web_capture`] — URL capture into the knowledge base.
//! - [`chunker`] — rule-based semantic chunker.
//! - [`vectors`] — SQLite vector store with FTS hybrid retrieval.

pub(crate) mod chunker;
pub(crate) mod file_ingest;
pub(crate) mod ingest;
pub(crate) mod vectors;
pub(crate) mod web_capture;
