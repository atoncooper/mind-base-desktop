//! Local media runtimes and caches.
//!
//! - [`asr`] — speech-to-text (cloud DashScope + realtime WebSocket).
//! - [`whisper_server`] — managed local faster-whisper sidecar.
//! - [`ocr_server`] — managed local OCR sidecar.
//! - [`ffmpeg`] — ffmpeg/ffprobe sidecar resolution and helpers.
//! - [`media_cache`] — media cache quota + eviction (currently unused: the
//!   downloaded-audio pipeline that owned it was removed with the Bilibili
//!   integration; kept for the media workbench to re-adopt).

pub(crate) mod asr;
pub(crate) mod ffmpeg;
#[allow(dead_code)]
pub(crate) mod media_cache;
pub(crate) mod ocr_server;
pub(crate) mod whisper_server;
