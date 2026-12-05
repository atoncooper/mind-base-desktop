//! User-facing workspace domains (one package per document kind).
//!
//! - [`notes`] — markdown notebook and revisions.
//! - [`mindmap`] — mind maps, snapshots, templates and icon packs.
//! - [`research`] — academic research projects and stage guidance.
//! - [`manuscript`] — manuscript sections + docx export.
//! - [`literature`] — reference library (BibTeX/CSL, Crossref verification).
//! - [`dataset`] — dataset import and analysis runs.
//! - [`library`] — the unified file library (recursive exports scan).
//! - [`resume`] — resume generation into the library.
//! - [`slides`] — slide outlines and export.

pub(crate) mod dataset;
pub(crate) mod experiment;
pub(crate) mod library;
pub(crate) mod literature;
pub(crate) mod git_changes;
pub(crate) mod workspaces;
pub(crate) mod manuscript;
pub(crate) mod manuscript_latex;
pub(crate) mod mindmap;
pub(crate) mod notes;
pub(crate) mod research;
pub(crate) mod resume;
pub(crate) mod slides;
