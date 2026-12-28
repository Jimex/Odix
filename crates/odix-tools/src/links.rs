//! Link rewriting: entry:// stays, bword:// becomes entry://, sound:// and
//! relative file references become res:// paths.

use std::borrow::Cow;
use std::sync::OnceLock;

use regex::Regex;

fn attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)(\b(?:src|href)\s*=\s*)(?:"([^"]*)"|'([^']*)')"#).unwrap())
}

fn scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.\-]*:").unwrap())
}

/// A resource path as stored in the ZIP: forward slashes, no leading slash, no "./".
pub fn clean_path(p: &str) -> String {
    let p = p.replace('\\', "/");
    let mut s = p.trim_start_matches('/');
    while let Some(r) = s.strip_prefix("./") {
        s = r;
    }
    s.to_owned()
}

pub fn rewrite_url(u: &str) -> Option<String> {
    let t = u.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
        return None;
    }
    let lower = t.get(..8).map(|s| s.to_ascii_lowercase());
    match lower.as_deref() {
        Some("sound://") => return Some(format!("res://{}", clean_path(&t[8..]))),
        Some("bword://") => return Some(format!("entry://{}", &t[8..])),
        Some("entry://") => return None,
        _ => {}
    }
    if scheme_re().is_match(t) {
        return None;
    }
    Some(format!("res://{}", clean_path(t)))
}

pub fn rewrite(html: &str) -> Cow<'_, str> {
    attr_re().replace_all(html, |c: &regex::Captures| {
        let (val, q) = match (c.get(2), c.get(3)) {
            (Some(v), _) => (v.as_str(), '"'),
            (_, Some(v)) => (v.as_str(), '\''),
            _ => ("", '"'),
        };
        match rewrite_url(val) {
            Some(n) => format!("{}{q}{n}{q}", &c[1]),
            None => c[0].to_string(),
        }
    })
}

/// The `src` and `href` values in `html` that [`rewrite`] looks at.
pub fn urls(html: &str) -> impl Iterator<Item = &str> {
    attr_re().captures_iter(html).filter_map(|c| c.get(2).or(c.get(3)).map(|m| m.as_str()))
}

/// The other way, for MDict source text: `res://a/b.png` becomes `a/b.png`, and a sound
/// file `sound://a/b.mp3`. Other links are left alone.
pub fn unrewrite_url(u: &str) -> Option<String> {
    let t = u.trim();
    let rest = t.get(..6).filter(|p| p.eq_ignore_ascii_case("res://")).map(|_| &t[6..])?;
    Some(if odix_core::resource::is_sound(rest) { format!("sound://{rest}") } else { rest.to_owned() })
}

/// [`rewrite`] undone for MDict source text (see [`unrewrite_url`]).
pub fn unrewrite(html: &str) -> Cow<'_, str> {
    attr_re().replace_all(html, |c: &regex::Captures| {
        let (val, q) = match (c.get(2), c.get(3)) {
            (Some(v), _) => (v.as_str(), '"'),
            (_, Some(v)) => (v.as_str(), '\''),
            _ => ("", '"'),
        };
        match unrewrite_url(val) {
            Some(n) => format!("{}{q}{n}{q}", &c[1]),
            None => c[0].to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrewrites() {
        let src = r#"<a href="sound://media/a.mp3">x</a><img src='img/b.png'><a href="entry://run">r</a><link href="s.css">"#;
        assert_eq!(unrewrite(&rewrite(src)), src);
        assert_eq!(unrewrite_url("RES://x.SPX"), Some("sound://x.SPX".into()));
        assert_eq!(unrewrite_url("entry://x"), None);
    }

    #[test]
    fn rewrites() {
        assert_eq!(
            rewrite(r#"<a href="sound://media\a.mp3">x</a><img src='/img/b.png'><a href="entry://run">r</a><a href="http://x">h</a><link href="s.css">"#),
            r#"<a href="res://media/a.mp3">x</a><img src='res://img/b.png'><a href="entry://run">r</a><a href="http://x">h</a><link href="res://s.css">"#
        );
        assert_eq!(rewrite_url("bword://go"), Some("entry://go".into()));
        assert_eq!(rewrite_url("#top"), None);
        assert_eq!(rewrite_url("javascript:void(0)"), None);
    }
}
