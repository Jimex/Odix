//! The built text: what an entry's text becomes in the `.odix` file. Builds, the preview and the
//! hash all use this one function.

use std::borrow::Cow;

use odix_core::ContentType;
use serde::{Deserialize, Serialize};

/// The rules of [`BodyRules::built_text`]. A change to what it returns needs a new name.
pub const BODY_RULES: &str = "odix-body-1";

/// How an entry's text is made into what is stored, kept with the hashes made that way
/// (`info.body_rules`). Hashes made under different rules are never compared.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BodyRules {
    pub name: String,
    /// The content is HTML, so links are rewritten.
    pub html: bool,
}

impl BodyRules {
    pub fn new(content: ContentType) -> BodyRules {
        BodyRules { name: BODY_RULES.into(), html: matches!(content, ContentType::Html | ContentType::HtmlCompact) }
    }

    /// The author's text as the build stores it. Nothing but links changes, and doing it twice
    /// changes nothing more.
    pub fn built_text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.html {
            odix_tools::links::rewrite(text)
        } else {
            Cow::Borrowed(text)
        }
    }

    /// `body_hash`: XXH3-64 of the built text, most significant byte first. For HTML content it
    /// is the `base_hash` of DictTango's edits; for other content it isn't.
    pub fn hash(&self, text: &str) -> [u8; 8] {
        xxhash_rust::xxh3::xxh3_64(self.built_text(text).as_bytes()).to_be_bytes()
    }
}
