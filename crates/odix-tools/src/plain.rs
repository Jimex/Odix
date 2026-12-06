//! Entries as readable plain text, for a terminal (`odix-cli lookup`).
//!
//! Unlike the full-text index's text ([`odix_core::text::html_to_text`]), which only needs the
//! words, this keeps the layout: paragraphs, divisions, headings and table rows start new lines,
//! list items get a bullet, `<br>` breaks the line and `<hr>` draws one. Scripts, styles and
//! comments are skipped, and pictures show their `alt` text.

use odix_core::text::decode_entity;

/// Block elements: each starts and ends a paragraph.
const BLOCKS: &[&str] = &[
    "address", "article", "aside", "blockquote", "dd", "details", "dialog", "div", "dl", "dt",
    "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6",
    "header", "main", "nav", "ol", "p", "pre", "section", "summary", "table", "tbody", "thead",
    "tfoot", "tr", "ul",
];

/// Elements whose content is not shown.
const HIDDEN: &[&str] = &["script", "style", "head", "title", "template", "noscript"];

/// `html` as plain text: lines without trailing spaces, at most one blank line in a row, no
/// blank lines at the start or end.
pub fn html_to_plain_text(html: &str) -> String {
    let mut out = Out::default();
    let b = html.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'<' => {
                if html[i..].starts_with("<!--") {
                    i = html[i + 4..].find("-->").map_or(b.len(), |e| i + 4 + e + 3);
                    continue;
                }
                let Some(rel) = html[i..].find('>') else {
                    out.text("<");
                    i += 1;
                    continue;
                };
                let start = i;
                let tag = &html[i + 1..i + rel];
                i += rel + 1;
                let closing = tag.starts_with('/');
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if name.is_empty() {
                    // A "<" that starts no tag, as in "a < b > c" written unescaped.
                    out.text(&html[start..i]);
                    continue;
                }
                if !closing && HIDDEN.contains(&name.as_str()) && !tag.ends_with('/') {
                    let close = format!("</{name}");
                    i = match find_ascii_ci(&html[i..], &close) {
                        Some(p) => html[i + p..].find('>').map_or(b.len(), |q| i + p + q + 1),
                        None => b.len(),
                    };
                    continue;
                }
                match name.as_str() {
                    "br" => out.line_break(),
                    "hr" => {
                        out.paragraph();
                        out.text("――――――――");
                        out.paragraph();
                    }
                    "li" if !closing => {
                        out.line_break();
                        out.text("•");
                        out.space = true;
                    }
                    "li" => out.line_break(),
                    "td" | "th" if !closing => out.space = true,
                    "img" if !closing => {
                        if let Some(alt) = attr(tag, "alt").filter(|a| !a.trim().is_empty()) {
                            out.text(&format!("[{}]", html_to_plain_text(alt.trim())));
                        }
                    }
                    n if BLOCKS.contains(&n) => out.paragraph(),
                    _ => {}
                }
            }
            b'&' => {
                let rest = &html[i + 1..];
                let entity = rest.as_bytes().iter().take(12).position(|&c| c == b';').and_then(|s| decode_entity(&rest[..s]).map(|c| (s, c)));
                match entity {
                    Some((s, c)) => {
                        let mut buf = [0u8; 4];
                        out.text(c.encode_utf8(&mut buf));
                        i += s + 2;
                    }
                    None => {
                        out.text("&");
                        i += 1;
                    }
                }
            }
            _ => {
                let start = i;
                while i < b.len() && b[i] != b'<' && b[i] != b'&' {
                    i += 1;
                }
                out.text(&html[start..i]);
            }
        }
    }
    out.finish()
}

/// The text built so far, with whitespace collapsed as a browser would.
#[derive(Default)]
struct Out {
    s: String,
    /// Line breaks wanted before the next text: 1 for a new line, 2 for a blank line.
    breaks: u8,
    /// A space is wanted before the next text.
    space: bool,
}

impl Out {
    fn text(&mut self, t: &str) {
        for (n, word) in t.split(char::is_whitespace).enumerate() {
            if n > 0 {
                self.space = true;
            }
            if word.is_empty() {
                continue;
            }
            if !self.s.is_empty() {
                if self.breaks > 0 {
                    for _ in 0..self.breaks {
                        self.s.push('\n');
                    }
                } else if self.space {
                    self.s.push(' ');
                }
            }
            self.s.push_str(word);
            self.breaks = 0;
            self.space = false;
        }
    }

    fn line_break(&mut self) {
        self.breaks = self.breaks.max(1);
        self.space = false;
    }

    fn paragraph(&mut self) {
        self.breaks = 2;
        self.space = false;
    }

    fn finish(self) -> String {
        self.s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_owned()
    }
}

/// The value of attribute `name` in a tag's text, quoted or not.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find(name) {
        let at = from + p;
        from = at + name.len();
        let before_ok = at > 0 && lower.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = lower[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let v = tag[tag.len() - rest.len() + 1..].trim_start();
        return Some(match v.chars().next() {
            Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or(""),
            _ => v.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or(""),
        });
    }
    None
}

fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    if n.len() > h.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&p| h[p..p + n.len()].eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::html_to_plain_text as t;

    #[test]
    fn layout() {
        assert_eq!(t("<b>cat</b> <i>noun</i><br>A small  furry\nanimal."), "cat noun\nA small furry animal.");
        assert_eq!(t("<p>One.</p><p>Two &amp; three.</p>"), "One.\n\nTwo & three.");
        assert_eq!(t("<h2>tide</h2><ul><li>High</li><li><em>Low</em> tide</li></ul>"), "tide\n\n• High\n• Low tide");
        assert_eq!(t("a<span>b</span>c <hr> d"), "abc\n\n――――――――\n\nd");
        assert_eq!(t("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>"), "a b\n\nc");
    }

    #[test]
    fn skipped_and_kept() {
        assert_eq!(t("<style>.x{}</style><script>var a = '<p>';</script>Hi<!-- note -->!"), "Hi!");
        assert_eq!(t("<img src=\"a.png\" alt=\"A pear\"> pear <img src=b.png>"), "[A pear] pear");
        assert_eq!(t("1 < 2 &unknown; &#233;"), "1 < 2 &unknown; é");
        assert_eq!(t("   "), "");
    }
}
