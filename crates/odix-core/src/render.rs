//! Converting entry bodies to HTML and assembling pages
//! (spec: Content types, Templates, Display models).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use crate::error::{corrupt, Result};
use crate::format::ContentType;
use crate::varint;

pub type Styles = HashMap<u32, (String, String)>;

pub fn styles_from_meta(m: &BTreeMap<String, [String; 2]>) -> Styles {
    m.iter()
        .filter_map(|(k, [o, c])| k.parse::<u32>().ok().map(|n| (n, (o.clone(), c.clone()))))
        .collect()
}

/// Finds the next `` `N` `` marker at or after `from`: returns (start, end, N).
fn next_marker(b: &[u8], from: usize) -> Option<(usize, usize, u32)> {
    let mut i = from;
    while i < b.len() {
        if b[i] == b'`' {
            let mut j = i + 1;
            let mut n: u32 = 0;
            while j < b.len() && j - i <= 3 && b[j].is_ascii_digit() {
                n = n * 10 + (b[j] - b'0') as u32;
                j += 1;
            }
            if j > i + 1 && j < b.len() && b[j] == b'`' {
                return Some((i, j + 1, n));
            }
        }
        i += 1;
    }
    None
}

/// Whether a text has something that compact HTML reads as a style marker.
pub fn has_marker(body: &str) -> bool {
    next_marker(body.as_bytes(), 0).is_some()
}

/// The numbers of the style markers in a text, in their order, as [`expand_compact`] reads them.
pub fn markers(body: &str) -> impl Iterator<Item = u32> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let (_, end, n) = next_marker(body.as_bytes(), at)?;
        at = end;
        Some(n)
    })
}

/// Expands compact HTML style markers, matching MDict: text before the first
/// marker is unchanged; each later piece becomes opening + piece + closing,
/// with a trailing line break moved after the closing string.
pub fn expand_compact(body: &str, styles: &Styles) -> String {
    let b = body.as_bytes();
    let Some(first) = next_marker(b, 0) else {
        return body.to_owned();
    };
    let mut out = String::with_capacity(body.len() * 2);
    out.push_str(&body[..first.0]);
    let mut cur = first;
    loop {
        let next = next_marker(b, cur.1);
        let piece_end = next.map_or(b.len(), |m| m.0);
        let piece = &body[cur.1..piece_end];
        let (text, br) = if let Some(t) = piece.strip_suffix("\r\n") {
            (t, "\r\n")
        } else if let Some(t) = piece.strip_suffix('\n') {
            (t, "\n")
        } else {
            (piece, "")
        };
        let (open, close) = styles.get(&cur.2).map_or(("", ""), |(o, c)| (o.as_str(), c.as_str()));
        out.push_str(open);
        out.push_str(text);
        out.push_str(close);
        out.push_str(br);
        match next {
            Some(m) => cur = m,
            None => break,
        }
    }
    out
}

pub fn escape_html(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

pub fn text_to_html(t: &str) -> String {
    let mut out = String::with_capacity(t.len() + t.len() / 8);
    let mut first = true;
    for line in t.split('\n') {
        if !first {
            out.push_str("<br>\n");
        }
        first = false;
        escape_html(line.strip_suffix('\r').unwrap_or(line), &mut out);
    }
    out
}

pub fn markdown_to_html(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_HEADING_ATTRIBUTES;
    let mut out = String::with_capacity(md.len() * 3 / 2);
    html::push_html(&mut out, Parser::new_ext(md, opts));
    out
}

pub fn body_to_html<'a>(ct: ContentType, body: &'a str, styles: &Styles) -> Cow<'a, str> {
    match ct {
        ContentType::Html => Cow::Borrowed(body),
        ContentType::HtmlCompact => Cow::Owned(expand_compact(body, styles)),
        ContentType::Markdown => Cow::Owned(markdown_to_html(body)),
        ContentType::Text => Cow::Owned(text_to_html(body)),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Templates {
    pub page_head: String,
    pub body_header: String,
    pub body_footer: String,
    pub entry_header: String,
    pub entry_footer: String,
}

impl Templates {
    fn parts(&self) -> [(&'static str, &String); 5] {
        [
            ("page_head", &self.page_head),
            ("body_header", &self.body_header),
            ("body_footer", &self.body_footer),
            ("entry_header", &self.entry_header),
            ("entry_footer", &self.entry_footer),
        ]
    }

    pub fn is_empty(&self) -> bool {
        self.parts().iter().all(|(_, v)| v.is_empty())
    }

    /// The uncompressed TMPL payload: u32 part count, then name and body for each part.
    pub fn serialize(&self) -> Vec<u8> {
        let parts: Vec<_> = self.parts().into_iter().filter(|(_, v)| !v.is_empty()).collect();
        let mut out = Vec::new();
        out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
        for (name, body) in parts {
            varint::write(&mut out, name.len() as u64);
            out.extend_from_slice(name.as_bytes());
            varint::write(&mut out, body.len() as u64);
            out.extend_from_slice(body.as_bytes());
        }
        out
    }

    pub fn parse(buf: &[u8]) -> Result<Templates> {
        if buf.len() < 4 {
            return corrupt("TMPL too short");
        }
        let n = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let mut pos = 4usize;
        let mut t = Templates::default();
        for _ in 0..n {
            let nl = varint::read_usize(buf, &mut pos)?;
            let name = buf.get(pos..pos + nl).ok_or_else(|| crate::Error::Corrupt("TMPL name".into()))?;
            pos += nl;
            let bl = varint::read_usize(buf, &mut pos)?;
            let body = buf.get(pos..pos + bl).ok_or_else(|| crate::Error::Corrupt("TMPL body".into()))?;
            pos += bl;
            let body = String::from_utf8_lossy(body).into_owned();
            match name {
                b"page_head" => t.page_head = body,
                b"body_header" => t.body_header = body,
                b"body_footer" => t.body_footer = body,
                b"entry_header" => t.entry_header = body,
                b"entry_footer" => t.entry_footer = body,
                _ => {} // unknown parts are ignored
            }
        }
        Ok(t)
    }
}

/// Fills `{{headword}}`, `{{entry_id}}`, `{{anchor}}` and `{{dict_title}}` in
/// one pass. Pass `entry = None` for page parts, which may use only
/// `{{dict_title}}`. Unknown placeholders are left as written.
pub fn fill(t: &str, entry: Option<(&str, u32)>, title: &str, out: &mut String) {
    let mut rest = t;
    while let Some(p) = rest.find("{{") {
        out.push_str(&rest[..p]);
        let after = &rest[p + 2..];
        let Some(e) = after.find("}}") else {
            out.push_str(&rest[p..]);
            return;
        };
        let name = &after[..e];
        match (name, entry) {
            ("headword", Some((hw, _))) => escape_html(hw, out),
            ("entry_id", Some((_, id))) => out.push_str(&id.to_string()),
            ("anchor", Some((_, id))) => {
                out.push('e');
                out.push_str(&id.to_string());
            }
            ("dict_title", _) => escape_html(title, out),
            _ => {
                out.push_str("{{");
                out.push_str(name);
                out.push_str("}}");
            }
        }
        rest = &after[e + 2..];
    }
    out.push_str(rest);
}

/// JavaScript that dispatches `odix:entries` when it runs, for an application that knows when
/// the entries are in place.
pub fn entries_event_js(ids: &[u32]) -> String {
    let list: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
    format!("document.dispatchEvent(new CustomEvent(\"odix:entries\",{{detail:{{ids:[{}]}}}}));", list.join(","))
}

/// The `<script>` a full-page reader adds so `odix:entries` fires once after load.
pub fn entries_event_script(ids: &[u32]) -> String {
    format!("<script>document.addEventListener(\"DOMContentLoaded\",function(){{{}}});</script>", entries_event_js(ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact() {
        let mut s = Styles::new();
        s.insert(1, ("<b>".into(), "</b>".into()));
        s.insert(2, ("<i>".into(), "</i>".into()));
        assert_eq!(expand_compact("a`1`bold\n`2`it", &s), "a<b>bold</b>\n<i>it</i>");
        assert_eq!(expand_compact("plain", &s), "plain");
        assert_eq!(markers("a`1`b`20``3`c`x`4`1234``007`").collect::<Vec<_>>(), [1, 20, 3, 4, 7]);
    }

    #[test]
    fn placeholders() {
        let mut out = String::new();
        fill("<div id=\"{{anchor}}\">{{headword}} {{x}}", Some(("a<b", 7)), "T", &mut out);
        assert_eq!(out, "<div id=\"e7\">a&lt;b {{x}}");
    }
}
