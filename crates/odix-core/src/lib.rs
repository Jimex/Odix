//! ODIX dictionary format: the reader core shared by the Android and Windows apps.
//!
//! The format is described in "ODIX Dictionary Format — Spec v0.1". This crate
//! holds the on-disk constants, the key normalization and tokenizer profiles,
//! the reader (lookup, prefix, fuzzy, full-text search) and the HTML rendering.
//! The writer lives in `odix-build`.

pub mod anchors;
pub mod bitpack;
pub mod error;
pub mod format;
pub mod fts;
pub mod identity;
mod lev;
pub mod memtrace;
pub mod normalize;
pub mod page;
pub mod reader;
pub mod render;
pub mod resource;
pub mod text;
pub mod toc;
pub mod user;
pub mod varint;
pub mod views;

pub use error::{Error, Result};
pub use odix_view as view;
pub use format::{ContentType, Meta};
pub use identity::{EntryRef, Found};
pub use normalize::{CaseFold, NormProfile};
pub use page::{Extension, HostPage, LinkMap, PageContent, PageEntry, Part};
pub use reader::{Hit, KeyMatch, Odix};
pub use render::{Renderer, Templates};
pub use toc::Toc;
pub use user::UserItem;
