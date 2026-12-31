//! Markup in a string, for the filter `markup`. Which tags and attributes it has is up to the
//! author: tags of their own, `canvas`, `script`. It comes out byte for byte or not at all. What is
//! checked is only that it stands by itself, so that it can't swallow what a view puts after it.
//!
//! Tags are read as browsers read them (HTML Standard, "Tokenization"), so both agree on where one
//! ends.

use std::borrow::Cow;

use crate::{Error, Result};

/// Those without a closing tag.
const EMPTY: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
/// Those whose content is text up to their closing tag, whatever is in it.
const RAW: [&str; 8] = ["script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes"];
/// Those that change the page around an entry.
const PAGE: [&str; 5] = ["html", "head", "body", "frameset", "plaintext"];

fn fail<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::View(s.into()))
}

fn start(s: &str) -> String {
    s.chars().take(40).collect()
}

/// Whether `markup` accepts this string.
pub fn check_markup(s: &str) -> Result<()> {
    walk(s, &mut |_, _| {})
}

/// The string for the text of an entry: without what is in comments, scripts and styles, and
/// without attributes, whose values may hold a `>`.
pub(crate) fn bare(s: &str) -> Cow<'_, str> {
    if !s.contains('<') {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let read = walk(s, &mut |part, t| match part {
        Part::Text => out.push_str(t),
        Part::Raw("script" | "style") | Part::Comment => {}
        // In these a `<` starts no tag.
        Part::Raw(_) => out.push_str(&t.replace('<', "&lt;")),
        Part::Open(name) => out.extend(["<", name, ">"]),
        Part::Close(name) => out.extend(["</", name, ">"]),
    });
    if read.is_ok() { out.into() } else { s.into() }
}

enum Part<'a> {
    Text,
    Raw(&'a str),
    Comment,
    Open(&'a str),
    Close(&'a str),
}

/// Reads the string and calls `f` with each part and its source.
fn walk<'a>(s: &'a str, f: &mut dyn FnMut(Part<'a>, &'a str)) -> Result<()> {
    // The open elements, and whether SVG's or MathML's rules count inside each.
    let mut open: Vec<(&str, bool)> = Vec::new();
    let mut rest = s;
    while let Some(p) = rest.find('<') {
        let after = &rest[p + 1..];
        // A `<` before anything else is text, but at the end it could make a tag of what follows.
        if !after.is_empty() && !after.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
            f(Part::Text, &rest[..=p]);
            rest = after;
            continue;
        }
        if p > 0 {
            f(Part::Text, &rest[..p]);
        }
        rest = &rest[p..];
        if let Some(c) = rest.strip_prefix("<!--") {
            let end = match (c.find("-->"), c.find("--!>")) {
                _ if c.starts_with('>') || c.starts_with("->") => None,
                (Some(a), Some(b)) if b < a => Some(b + 4),
                (Some(a), _) => Some(a + 3),
                (None, b) => b.map(|b| b + 4),
            };
            let Some(end) = end else { return fail(format!("a comment isn't closed: {}", start(rest))) };
            f(Part::Comment, &rest[..4 + end]);
            rest = &rest[4 + end..];
            continue;
        }
        let closing = rest.starts_with("</");
        let at = 1 + usize::from(closing);
        if !rest[at..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            return fail(format!("this is no tag: {}", start(rest)));
        }
        let name = &rest[at..at + rest[at..].find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>')).unwrap_or(rest.len() - at)];
        let Some((len, slash)) = tag_end(&rest[at + name.len()..]) else { return fail(format!("a tag isn't closed: {}", start(rest))) };
        let tag = &rest[..at + name.len() + len];
        rest = &rest[tag.len()..];
        let is = |list: &[&str]| list.iter().any(|n| n.eq_ignore_ascii_case(name));
        if closing {
            match open.pop() {
                Some((n, _)) if n.eq_ignore_ascii_case(name) => {}
                Some((n, _)) => return fail(format!("</{name}> comes before <{n}> is closed")),
                None => return fail(format!("</{name}> closes nothing that is open there")),
            }
            f(Part::Close(name), tag);
            continue;
        }
        if is(&PAGE) {
            return fail(format!("<{name}> belongs to a page, not to an entry"));
        }
        f(Part::Open(name), tag);
        let foreign = is(&["svg", "math"]) || open.last().is_some_and(|o| o.1);
        if slash && foreign || is(&EMPTY) && !foreign {
            continue;
        }
        if slash {
            return fail(format!("<{name}/> stays open in HTML; write <{name}></{name}>"));
        }
        if is(&RAW) && !foreign {
            let Some(end) = raw_end(rest, name) else { return fail(format!("<{name}> isn't closed")) };
            let text = &rest[..end];
            if name.eq_ignore_ascii_case("script") && text.contains("<!--") && text.to_ascii_lowercase().contains("<script") {
                return fail("a script with <!-- and <script in it ends somewhere else for a browser");
            }
            let known = RAW.into_iter().find(|n| n.eq_ignore_ascii_case(name)).unwrap_or(name);
            f(Part::Raw(known), text);
            rest = &rest[end..];
        }
        // HTML's rules come back inside these.
        open.push((name, foreign && !is(&["foreignObject", "desc", "title", "annotation-xml"])));
    }
    if !rest.is_empty() {
        f(Part::Text, rest);
    }
    match open.last() {
        Some((n, _)) => fail(format!("<{n}> isn't closed")),
        None => Ok(()),
    }
}

/// From after a tag's name: the length up to and with its `>`, and whether a `/` stands before it.
/// A `>` in a value in quotes doesn't end it.
fn tag_end(s: &str) -> Option<(usize, bool)> {
    let b = s.as_bytes();
    let space = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_whitespace());
    let mut i = 0;
    loop {
        while space(i) {
            i += 1;
        }
        match b.get(i)? {
            b'>' => return Some((i + 1, false)),
            b'/' if b.get(i + 1) == Some(&b'>') => return Some((i + 2, true)),
            b'/' => i += 1,
            _ => {
                // The name of an attribute; a `=` at its start belongs to it.
                i += 1;
                while b.get(i).is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b'/' | b'>' | b'=')) {
                    i += 1;
                }
                let mut v = i;
                while space(v) {
                    v += 1;
                }
                if b.get(v) != Some(&b'=') {
                    continue;
                }
                v += 1;
                while space(v) {
                    v += 1;
                }
                i = v;
                match b.get(i)? {
                    q @ (b'"' | b'\'') => i += 2 + s[i + 1..].bytes().position(|c| c == *q)?,
                    _ => {
                        while b.get(i).is_some_and(|c| !c.is_ascii_whitespace() && *c != b'>') {
                            i += 1;
                        }
                    }
                }
            }
        }
    }
}

/// Where the closing tag of an element with raw text starts.
fn raw_end(s: &str, name: &str) -> Option<usize> {
    s.match_indices("</").map(|(i, _)| i).find(|&i| {
        let t = &s.as_bytes()[i + 2..];
        t.len() > name.len() && t[..name.len()].eq_ignore_ascii_case(name.as_bytes()) && matches!(t[name.len()], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_stands_by_itself() {
        for s in [
            "to run", "a <b>b <i>c</i></b> &amp; d & e > f &x; < g 1<2 <3", "",
            // Tags of the author's own, with all that is theirs.
            "<handwriting data-word=\"字\">\n    <canvas id=\"strokeCanvas\"></canvas>\n</handwriting>", "<pinyin>zì</pinyin>（<ps>v</ps>）", "<my-word .x @click='a>b' v-if=a/b hidden DATA-Json='{\"a\":\">\"}'><X-y>z</x-Y></my-word>",
            "<a href='entry://jog' onclick=\"play(1 > 0)\">jog</a><a href=https://example.com/>x</a>", "<IMG src=x.png><br><br/><input disabled><p style=\"x\">a</p >",
            "<script>if (a<b && c</d) x('</p>');</script>", "<SCRIPT>1</script >", "<style>a>b{}</style><textarea><b></textarea>", "<!-- <b> --><!----><!-- a --!>b",
            "<svg viewBox=\"0 0 9 9\"><path d=\"M0 0\"/><title>a <b>b</b></title><g><circle r='1' /></g></svg>x", "<ruby>漢<rt>kan</rt></ruby>", "<table><tr><td>a</td></tr></table>",
        ] {
            assert_eq!(check_markup(s), Ok(()), "{s}");
        }
        for (s, why) in [
            ("<b>a", "<b> isn't closed"), ("a</b>", "closes nothing"), ("<b><i>a</b></i>", "</b> comes before <i> is closed"), ("<b", "isn't closed"), ("a <", "no tag"), ("<b x='>", "isn't closed"), ("<b x=", "isn't closed"),
            ("<handwriting/>", "stays open"), ("<handwriting data-a=\"</handwriting>", "isn't closed"), ("<br></br>", "closes nothing"), ("</>", "no tag"), ("<!doctype html>", "no tag"), ("<?x?>", "no tag"),
            ("<!-- a", "comment"), ("<!--> a -->", "comment"), ("<script>a", "<script> isn't closed"), ("<script>a</scripts>", "<script> isn't closed"), ("<script><!-- <script> </script>", "ends somewhere else"),
            ("<body>a</body>", "belongs to a page"), ("<plaintext>", "belongs to a page"), ("<svg><path></svg>", "comes before <path>"), ("<svg><desc><p/></desc></svg>", "stays open"),
        ] {
            let e = check_markup(s).unwrap_err().to_string();
            assert!(e.contains(why), "{s}: {e}");
        }
    }

    #[test]
    fn what_search_reads() {
        for (s, want) in [
            ("a & b", "a & b"), ("a <b x='>'>b</b>", "a <b>b</b>"), ("<!-- c -->d<script>e<f</script>", "d<script></script>"), ("<handwriting data-a=\"g>h\">字</handwriting> < i", "<handwriting>字</handwriting> < i"),
            ("<textarea><b></textarea>", "<textarea>&lt;b></textarea>"), ("<b x='>'>not closed", "<b x='>'>not closed"),
        ] {
            assert_eq!(bare(s), want);
        }
    }
}
