//! Resource links and the paths they name in a resource ZIP (spec: Resource files). Opening the
//! ZIP is left to the caller.

use unicode_normalization::UnicodeNormalization;

/// Sound files, which MDict links as `sound://`.
pub const SOUND_EXTENSIONS: &[&str] = &["mp3", "wav", "ogg", "oga", "opus", "spx", "m4a", "aac", "flac", "amr"];

/// Whether a path has a sound file's extension.
pub fn is_sound(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| SOUND_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// The path in the resource ZIP that a link names: `res://…`, `sound://…` or a path without a
/// scheme. The query and fragment are dropped, `%XX` is decoded and the result is in NFC. `None`
/// for a link to something else and for a path that could lead out of a folder (`..`, a drive).
///
/// Paths are case-sensitive: look for exactly this name.
pub fn resource_path(link: &str) -> Option<String> {
    let link = link.trim();
    let path = match link.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("res") || s.eq_ignore_ascii_case("sound") => rest,
        _ => link,
    };
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let path = percent_decode(path)?.replace('\\', "/");
    let mut out = String::with_capacity(path.len());
    for s in path.split('/').filter(|s| !s.is_empty() && *s != ".") {
        // The colon also refuses other schemes.
        if s == ".." || s.contains([':', '\0']) {
            return None;
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.extend(s.nfc());
    }
    (!out.is_empty()).then_some(out)
}

/// `%XX` decoded; `None` when the result is not UTF-8. A `%` that starts no escape stays.
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// What [`find_ignoring_case`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaseMatch<'a> {
    None,
    One(&'a str),
    /// Several names differ only in case: none of them is the right one.
    Ambiguous(Vec<&'a str>),
}

/// Looks for `path` among a ZIP's member names without regard to case, for an application that
/// chooses to accept older dictionaries whose links don't match their files. The format itself is
/// case-sensitive, so this is for after an exact lookup has failed; a name that does match
/// exactly is still preferred.
pub fn find_ignoring_case<'a>(path: &str, names: impl IntoIterator<Item = &'a str>) -> CaseMatch<'a> {
    let fold = |s: &str| caseless::default_case_fold_str(&s.nfc().collect::<String>());
    let want = fold(path);
    let mut found: Vec<&str> = Vec::new();
    for n in names {
        if n == path {
            return CaseMatch::One(n);
        }
        if fold(n) == want && !found.contains(&n) {
            found.push(n);
        }
    }
    match found.len() {
        0 => CaseMatch::None,
        1 => CaseMatch::One(found[0]),
        _ => CaseMatch::Ambiguous(found),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        let p = |s| resource_path(s);
        assert_eq!(p("res://img/A%20b.png?v=1#x").as_deref(), Some("img/A b.png"));
        assert_eq!(p("SOUND://uk\\a.mp3").as_deref(), Some("uk/a.mp3"));
        assert_eq!(p("/./img//a.png").as_deref(), Some("img/a.png"));
        assert_eq!(p("res://100%.png").as_deref(), Some("100%.png"));
        assert_eq!(p("res://e\u{301}.png").as_deref(), Some("é.png"), "NFC");
        assert_eq!(p("res://%E4%B8%AD.png").as_deref(), Some("中.png"));
        for bad in ["", "res://", "res://a/../b", "res://%2e%2e/b", "..%5cb", "http://x/a.png", "entry://a", "res://C:/a", "res://%ff", "a%00b", "data:x"] {
            assert_eq!(p(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn case() {
        let names = ["img/A.png", "img/a.PNG", "b.css", "B.css", "C.js", "C.js"];
        let f = |p| find_ignoring_case(p, names);
        assert_eq!(f("c.js"), CaseMatch::One("C.js"), "the same name twice is one name");
        assert_eq!(f("img/a.png"), CaseMatch::Ambiguous(vec!["img/A.png", "img/a.PNG"]));
        assert_eq!(f("B.css"), CaseMatch::One("B.css"), "an exact name is not ambiguous");
        assert_eq!(f("d.js"), CaseMatch::None);
    }
}
