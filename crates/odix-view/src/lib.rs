//! Entries in JSON: `docs/spec.md` (Content types, JSON) has the rules, `docs/json-content.md` the design.
//!
//! This crate knows no files and no other content types. [`json`] reads an entry and gives its
//! normal form, [`fields`] says which of its strings are text, HTML or the names of entries, and
//! [`engine`] makes HTML of it with the dictionary's views.

pub mod engine;
pub mod fields;
pub mod json;
mod markup;
mod number;
mod plain;

pub use engine::{Engine, Limits, Views};
pub use fields::Fields;
pub use json::Json;
pub use markup::check_markup;
pub use plain::plain_view;

/// The rules of the normal form, in META `json.rules`.
pub const JSON_RULES: &str = "odix-json-1";
/// The rules of the views, in META `json.views`.
pub const VIEW_RULES: &str = "odix-view-1";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The entry isn't JSON as the rules want it.
    #[error("line {line}, column {column}: {message}")]
    Json { line: usize, column: usize, message: String },
    #[error("the entry is JSON, but not in its normal form")]
    NotNormal,
    /// A pointer in META `json` can't be read, or two of them don't fit together.
    #[error("{0}")]
    Fields(String),
    /// A view breaks the rules, or can't make HTML of an entry.
    #[error("{0}")]
    View(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Puts `s` out as text in HTML or in an attribute.
pub(crate) fn escape(s: &str, out: &mut String) {
    let mut from = 0;
    for (i, b) in s.bytes().enumerate() {
        let e = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&s[from..i]);
        out.push_str(e);
        from = i + 1;
    }
    out.push_str(&s[from..]);
}
