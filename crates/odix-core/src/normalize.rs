//! Key normalization (spec: Headword index → Normalization, Case folding).
//!
//! Steps run in a fixed order: NFKC, case folding, removal of combining marks
//! (if enabled), removal of the listed characters, whitespace collapse. When
//! removing the listed characters leaves nothing, the key is the normalized
//! text with none removed (a headword "-" with "-" listed is still a key).

use serde::{Deserialize, Serialize};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

pub const PROFILE_NAME: &str = "odix-norm-1";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CaseFold {
    /// Unicode full case folding, statuses C and F.
    Full,
    /// Full folding with the Turkic mappings (status T): I → ı, İ → i.
    Turkic,
    /// No folding; lookups are case-sensitive.
    None,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NormProfile {
    pub name: String,
    pub nfkc: bool,
    pub casefold: CaseFold,
    pub strip_marks: bool,
    /// Characters removed from keys, chosen when the dictionary was made. Written as
    /// an array of one-character strings; a plain string is read too (older files).
    #[serde(default, with = "char_list")]
    pub strip_chars: String,
    pub collapse_whitespace: bool,
    pub unicode_version: String,
}

pub fn unicode_version() -> String {
    let (a, b, c) = unicode_normalization::UNICODE_VERSION;
    format!("{a}.{b}.{c}")
}

impl Default for NormProfile {
    fn default() -> Self {
        NormProfile::new(CaseFold::Full, false, "")
    }
}

impl NormProfile {
    pub fn new(casefold: CaseFold, strip_marks: bool, strip_chars: &str) -> Self {
        NormProfile {
            name: PROFILE_NAME.into(),
            nfkc: true,
            casefold,
            strip_marks,
            strip_chars: strip_chars.into(),
            collapse_whitespace: true,
            unicode_version: unicode_version(),
        }
    }

    pub fn is_supported(&self) -> bool {
        self.name == PROFILE_NAME
    }

    /// The key for `s`, with the empty-key fallback: when removing the listed
    /// characters leaves nothing, the text normalized without removing them.
    pub fn normalize(&self, s: &str) -> String {
        self.normalize_checked(s).0
    }

    /// [`NormProfile::normalize`], and whether the empty-key fallback was used.
    pub fn normalize_checked(&self, s: &str) -> (String, bool) {
        let k = self.normalize_filtered(s);
        if !k.is_empty() || self.strip_chars.is_empty() {
            return (k, false);
        }
        let mut whole = self.clone();
        whole.strip_chars.clear();
        let w = whole.normalize_filtered(s);
        let used = !w.is_empty();
        (w, used)
    }

    fn normalize_filtered(&self, s: &str) -> String {
        // ASCII fast path: NFKC is the identity, folding is lowercasing and
        // there are no combining marks. Turkic folding maps 'I' outside ASCII.
        if s.is_ascii() && self.nfkc && !(self.casefold == CaseFold::Turkic && s.contains('I')) {
            let mut t = String::with_capacity(s.len());
            let fold = self.casefold != CaseFold::None;
            for c in s.chars() {
                if !self.strip_chars.is_empty() && self.strip_chars.contains(c) {
                    continue;
                }
                t.push(if fold { c.to_ascii_lowercase() } else { c });
            }
            return if self.collapse_whitespace { collapse(&t) } else { t };
        }

        let mut t: String = if self.nfkc { s.nfkc().collect() } else { s.to_owned() };
        t = match self.casefold {
            CaseFold::Full => caseless::default_case_fold_str(&t),
            CaseFold::Turkic => {
                let mapped: String = t
                    .chars()
                    .map(|c| match c {
                        'I' => 'ı',
                        'İ' => 'i',
                        c => c,
                    })
                    .collect();
                caseless::default_case_fold_str(&mapped)
            }
            CaseFold::None => t,
        };
        if self.strip_marks {
            t = t.nfd().filter(|c| !is_combining_mark(*c)).nfc().collect();
        }
        if !self.strip_chars.is_empty() {
            t.retain(|c| !self.strip_chars.contains(c));
        }
        if self.collapse_whitespace {
            t = collapse(&t);
        }
        t
    }
}

/// `strip_chars` in META: `["-", "_", "'"]`, one character per string, so every
/// character (a space, an apostrophe, a combining mark) is written out on its own.
pub mod char_list {
    use serde::de::{self, SeqAccess, Visitor};
    use serde::ser::SerializeSeq;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(s: &str, ser: S) -> Result<S::Ok, S::Error> {
        let mut seq = ser.serialize_seq(Some(s.chars().count()))?;
        let mut b = [0u8; 4];
        for c in s.chars() {
            seq.serialize_element(&*c.encode_utf8(&mut b))?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = String;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an array of one-character strings, or a string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<String, E> {
                Ok(v.to_owned())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<String, A::Error> {
                let mut out = String::new();
                while let Some(c) = a.next_element::<String>()? {
                    if c.chars().count() != 1 {
                        return Err(de::Error::custom(format!("strip_chars: {c:?} is not one character")));
                    }
                    out.push_str(&c);
                }
                Ok(out)
            }
        }
        d.deserialize_any(V)
    }
}

/// Characters as a list for people to read: `"-", "_", "'"`, or `(none)`.
pub fn describe_chars(s: &str) -> String {
    if s.is_empty() {
        return "(none)".into();
    }
    s.chars().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(", ")
}

fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for w in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_folding() {
        let p = NormProfile::default();
        assert_eq!(p.normalize("Straße"), p.normalize("STRASSE"));
        assert_eq!(p.normalize("  Ice   Cream "), "ice cream");
        assert_eq!(p.normalize("ﬁne"), "fine");
        assert_ne!(p.normalize("café"), p.normalize("cafe"));
    }

    #[test]
    fn turkic_folding() {
        let p = NormProfile::new(CaseFold::Turkic, false, "");
        assert_eq!(p.normalize("ISTANBUL"), "ıstanbul");
        assert_eq!(p.normalize("İstanbul"), "istanbul");
    }

    #[test]
    fn strip_chars_remove_only_what_is_listed() {
        let p = NormProfile::new(CaseFold::Full, false, "-");
        assert_eq!(p.normalize("E-Mail"), "email");
        assert_eq!(p.normalize("O.K."), "o.k.");
        assert_eq!(p.normalize("in  sight "), "in sight");
        assert_eq!(p.normalize("café"), "café");
        let p = NormProfile::new(CaseFold::None, false, "-_'’");
        assert_eq!(p.normalize("Don’t-Stop_it"), "DontStopit");
    }

    #[test]
    fn empty_key_fallback() {
        let p = NormProfile::new(CaseFold::Full, false, "-");
        assert_eq!(p.normalize_checked("-"), ("-".to_string(), true));
        assert_eq!(p.normalize_checked(" - - "), ("- -".to_string(), true));
        assert_eq!(p.normalize_checked("a-"), ("a".to_string(), false));
        assert_eq!(p.normalize_checked("   "), (String::new(), false));
        assert_eq!(NormProfile::default().normalize_checked("-"), ("-".to_string(), false));
    }

    #[test]
    fn strip_chars_json() {
        let p = NormProfile::new(CaseFold::Full, false, "-_' ");
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(j["strip_chars"], serde_json::json!(["-", "_", "'", " "]));
        let back: NormProfile = serde_json::from_value(j).unwrap();
        assert_eq!(back, p);
        // Older files wrote a string.
        let mut old = serde_json::to_value(&p).unwrap();
        old["strip_chars"] = serde_json::json!("-_' ");
        assert_eq!(serde_json::from_value::<NormProfile>(old).unwrap(), p);
        let mut bad = serde_json::to_value(&p).unwrap();
        bad["strip_chars"] = serde_json::json!(["-_"]);
        assert!(serde_json::from_value::<NormProfile>(bad).is_err());
    }

    #[test]
    fn strip_marks() {
        let p = NormProfile::new(CaseFold::Full, true, "");
        assert_eq!(p.normalize("Café"), "cafe");
    }
}
