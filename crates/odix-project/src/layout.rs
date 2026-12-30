//! White space in HTML: an import can lay entries out in lines, and a build can leave out what
//! doesn't show. Both change only white space and, for the second, comments. Tags, text, styles and
//! scripts stay as they are, and so does everything in `<pre>` and in elements whose `style` sets
//! `white-space`. What a stylesheet does isn't known here; [`keeps_space`] finds those that matter.

use odix_core::{ContentType, Templates};
use odix_tools::resources;

use crate::error::Result;
use crate::media::Part;
use crate::shared::{attributes, is_space, markup, Tag};

/// The rules of [`format`] and [`minify`], noted where they were used. A change to what either
/// returns needs a new name.
pub const LAYOUT: &str = "odix-layout-1";

/// The field of META `source` that says that a build left out what doesn't show.
pub(crate) const MINIFIED: &str = "minified";

/// The option of an import that says so.
pub(crate) const OPTION: &str = "format";

/// Deeper elements aren't indented further.
const DEEPEST: usize = 20;

/// Elements that are blocks without a stylesheet, or parts of a table or list.
const BLOCKS: &[&str] = &[
    "address", "article", "aside", "blockquote", "body", "caption", "center", "colgroup", "dd", "details", "dialog", "dir", "div", "dl", "dt", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3",
    "h4", "h5", "h6", "head", "header", "html", "legend", "li", "main", "menu", "nav", "ol", "p", "section", "summary", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul",
];

/// Whether entries of this type can be laid out and minified. In compact HTML the style table, which
/// isn't in the text, may have a `<pre>`.
pub fn applies_to(content: ContentType) -> bool {
    content == ContentType::Html
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// White space between other things.
    Gap,
    /// Text without the white space at its edges.
    Words,
    /// An inline tag, or something with its content that isn't looked into.
    Inline,
    /// A block's tags.
    Open,
    Close,
    /// `<hr>` and `<col>`, which have no content.
    Block,
    Br,
    /// A style, script or the like, which has no place on the page.
    Hidden,
    Comment,
}

/// A stretch of an entry. The name is that of a tag.
struct Piece<'a> {
    kind: Kind,
    text: &'a str,
    name: &'a str,
}

/// Splits HTML up. All pieces together are the text.
fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let (mut done, mut from) = (0, 0);
    while let Some(at) = text[from..].find('<').map(|i| from + i) {
        let Some((tag, name, mut end)) = markup(text, at) else {
            // It belongs to the text.
            from = at + 1;
            continue;
        };
        let is = |names: &[&str]| names.iter().any(|n| n.eq_ignore_ascii_case(name));
        let kind = match tag {
            Tag::Comment => Kind::Comment,
            Tag::Css | Tag::Script | Tag::InlineScript => Kind::Hidden,
            Tag::Void if is(&["br"]) => Kind::Br,
            Tag::Void if is(&["base", "meta"]) => Kind::Hidden,
            Tag::Void if is(&["hr", "col"]) => Kind::Block,
            Tag::Close if is(BLOCKS) => Kind::Close,
            Tag::Close | Tag::Void | Tag::Text => Kind::Inline,
            Tag::Special | Tag::Open if tag == Tag::Special || is(&["pre", "listing", "plaintext"]) || sets_white_space(&text[at..end]) => {
                end = element_end(text, name, end);
                Kind::Inline
            }
            _ if is(BLOCKS) => Kind::Open,
            _ => Kind::Inline,
        };
        put_text(&mut out, &text[done..at]);
        out.push(Piece { kind, text: &text[at..end], name });
        (done, from) = (end, end);
    }
    put_text(&mut out, &text[done..]);
    out
}

fn put_text<'a>(out: &mut Vec<Piece<'a>>, text: &'a str) {
    let words = text.trim_start_matches(is_space);
    let (before, words) = (&text[..text.len() - words.len()], words.trim_end_matches(is_space));
    let after = &text[before.len() + words.len()..];
    let parts = [(Kind::Gap, before), (Kind::Words, words), (Kind::Gap, after)];
    out.extend(parts.into_iter().filter(|p| !p.1.is_empty()).map(|(kind, text)| Piece { kind, text, name: "" }));
}

fn sets_white_space(tag: &str) -> bool {
    attributes(tag).iter().any(|(n, v)| n == "style" && v.to_ascii_lowercase().contains("white-space"))
}

/// Where the element ends whose opening tag ends at `from`; the end of the text when it isn't closed.
fn element_end(text: &str, name: &str, from: usize) -> usize {
    let (mut depth, mut pos) = (1, from);
    while let Some(at) = text[pos..].find('<').map(|i| pos + i) {
        let Some((tag, n, end)) = markup(text, at) else {
            pos = at + 1;
            continue;
        };
        pos = end;
        if n.eq_ignore_ascii_case(name) {
            match tag {
                Tag::Close => depth -= 1,
                _ => depth += 1,
            }
            if depth == 0 {
                return end;
            }
        }
    }
    text.len()
}

/// Lays an entry out in lines: blocks that follow each other directly begin new ones, indented by
/// their depth, and so does what comes after a `<br>`. Where text touches a tag nothing changes, so
/// no white space comes between words. Doing it twice changes nothing more.
///
/// It can show all the same where a stylesheet makes blocks flow like text (`li { display: inline }`),
/// or keeps white space as it is written.
pub fn format(text: &str) -> String {
    let all = pieces(text);
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    // The blocks that are open.
    let mut open: Vec<&str> = Vec::new();
    // Whether white space here is at the edge of a line, and whether any text may follow.
    let (mut edge, mut after_br) = (false, false);
    // The opening tag that is directly before.
    let mut opened: Option<&str> = None;
    let mut gap = "";
    for p in &all {
        if p.kind == Kind::Gap {
            gap = p.text;
            continue;
        }
        let same = |a: &str| a.eq_ignore_ascii_case(p.name);
        match p.kind {
            Kind::Open => {
                // These end without a closing tag.
                let ends = |names: &[&str], by: &[&str]| names.iter().any(|n| open.last().is_some_and(|o| o.eq_ignore_ascii_case(n))) && by.iter().any(|n| same(n));
                if ends(&["li"], &["li"]) || ends(&["dt", "dd"], &["dt", "dd"]) || ends(&["td", "th"], &["td", "th", "tr"]) || open.last().is_some_and(|o| o.eq_ignore_ascii_case("p")) {
                    open.pop();
                }
                if same("tr") && open.last().is_some_and(|o| o.eq_ignore_ascii_case("tr")) {
                    open.pop();
                }
            }
            Kind::Close => {
                if let Some(at) = open.iter().rposition(|o| same(o)) {
                    open.truncate(at);
                }
            }
            _ => {}
        }
        let is_block = matches!(p.kind, Kind::Open | Kind::Close | Kind::Block);
        // An empty block stays empty, for `:empty` in a stylesheet.
        let empties = p.kind == Kind::Close && gap.is_empty() && opened.is_some_and(same);
        if (after_br || edge && (is_block || matches!(p.kind, Kind::Hidden | Kind::Comment))) && !empties {
            out.push('\n');
            (0..open.len().min(DEEPEST)).for_each(|_| out.push_str("  "));
        } else {
            out.push_str(gap);
        }
        out.push_str(p.text);
        gap = "";
        opened = (p.kind == Kind::Open).then_some(p.name);
        if p.kind == Kind::Open {
            open.push(p.name);
        }
        match p.kind {
            // What was before still is.
            Kind::Hidden | Kind::Comment => {}
            Kind::Br => (edge, after_br) = (true, true),
            _ => (edge, after_br) = (is_block, false),
        }
    }
    out.push_str(gap);
    out
}

/// Leaves out what doesn't show: comments, and all but one character of white space in a row. That
/// one stays, a line break where there was one, because a stylesheet decides whether it shows. So
/// nothing looks different, except with a stylesheet that keeps white space as it is written.
pub fn minify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap: Option<char> = None;
    // The last text has one of these.
    let mut open_end = false;
    let space = |gap: &mut Option<char>, t: &str| {
        let c = if t.contains(['\n', '\r']) { '\n' } else { ' ' };
        *gap = Some(gap.map_or(c, |g| if g == '\n' { g } else { c }));
    };
    for p in pieces(text) {
        match p.kind {
            Kind::Gap => space(&mut gap, p.text),
            // Old browsers read some. After a `<` or `&` one may keep a tag or character from forming.
            Kind::Comment if !p.text.starts_with("<!--[if") && !(open_end && gap.is_none()) => {}
            Kind::Words => {
                open_end = p.text.contains(['<', '&']);
                out.extend(gap.take());
                let mut rest = p.text;
                while let Some(at) = rest.find(is_space) {
                    out.push_str(&rest[..at]);
                    let next = rest[at..].trim_start_matches(is_space);
                    space(&mut gap, &rest[at..rest.len() - next.len()]);
                    out.extend(gap.take());
                    rest = next;
                }
                out.push_str(rest);
            }
            _ => {
                open_end = false;
                out.extend(gap.take());
                out.push_str(p.text);
            }
        }
    }
    out.extend(gap);
    out
}

/// Whether a stylesheet, or the HTML with a `<style>` in it, keeps white space as it is written in
/// elements where that isn't expected, so that [`format`] and [`minify`] may show.
pub fn keeps_space(css: &str) -> bool {
    let css = css.to_ascii_lowercase();
    css.match_indices("white-space").any(|(at, name)| {
        let rest = css[at + name.len()..].strip_prefix("-collapse").unwrap_or(&css[at + name.len()..]);
        let Some(value) = rest.trim_start().strip_prefix(':') else { return false };
        if !["pre", "break-spaces"].iter().any(|v| value.trim_start().starts_with(v)) {
            return false;
        }
        // The rule it is in: `<pre>` isn't touched anyway.
        let Some(rule) = css[..at].rfind('{') else { return true };
        let selectors = &css[css[..rule].rfind(['{', '}', ';', '>', '/']).map_or(0, |i| i + 1)..rule];
        !selectors.split(',').all(|s| {
            let last = s.split_ascii_whitespace().last().unwrap_or_default();
            ["pre", "textarea", "listing", "xmp"].contains(&last.split(['.', ':', '[', '#']).next().unwrap_or_default())
        })
    })
}

/// The stylesheets among these media for which [`keeps_space`] holds, and the templates' own styles.
/// Those in a file that another one hides aren't looked at.
pub(crate) fn styles_that_keep_space(parts: &[Part], t: &Templates) -> Result<Vec<String>> {
    let is_css = |n: &str| n.len() > 4 && n.get(n.len() - 4..).is_some_and(|e| e.eq_ignore_ascii_case(".css"));
    let (mut seen, mut out) = (std::collections::HashSet::new(), Vec::new());
    if odix_tools::templates::PARTS.iter().any(|p| keeps_space(odix_tools::templates::part(t, p))) {
        out.push("in the templates".to_owned());
    }
    for p in parts.iter().filter(|p| p.path.exists()) {
        resources::for_each_member_if(&p.path, &|n| is_css(n) && p.takes(n), |name, data| {
            if seen.insert(name.to_owned()) && keeps_space(&String::from_utf8_lossy(data)) {
                out.push(name.to_owned());
            }
            Ok(())
        })?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        for (text, want) in [
            ("<div class=\"e\"><h2>cat</h2><ol><li>an <b>animal</b></li><li>a <i>cat</i> o’ nine</li></ol></div>", "<div class=\"e\">\n  <h2>cat</h2>\n  <ol>\n    <li>an <b>animal</b></li>\n    <li>a <i>cat</i> o’ nine</li>\n  </ol>\n</div>"),
            // Its own layout.
            ("<div>\r\n\t\t<p>a</p>   <p>b</p></div>\n", "<div>\n  <p>a</p>\n  <p>b</p>\n</div>\n"),
            // Not where text or inline tags are.
            ("a<div>b <p>c</p>d</div><b>x</b><i>y</i>", "a<div>b <p>c</p>d</div><b>x</b><i>y</i>"),
            ("a<br>b<br/><br><b>c</b> d", "a<br>\nb<br/>\n<br>\n<b>c</b> d"),
            // Empty ones stay empty, others keep what is in them.
            ("<div></div><td> </td>", "<div></div>\n<td>\n</td>"),
            // Not closed.
            ("<ul><li>a<li>b</ul><p>c<p>d<div>e</div>", "<ul>\n  <li>a<li>b</ul>\n<p>c<p>d<div>e</div>"),
            ("</div></div><p>x</p></div>", "</div>\n</div>\n<p>x</p>\n</div>"),
            // What isn't looked into.
            ("<div><pre><p>a</p><p>b</p></pre></div>", "<div><pre><p>a</p><p>b</p></pre></div>"),
            ("<div style=\"white-space: pre\"><p>a</p><div><p>b</p></div></div><p>c</p>", "<div style=\"white-space: pre\"><p>a</p><div><p>b</p></div></div><p>c</p>"),
            ("<div><svg><g></g><g></g></svg></div>", "<div><svg><g></g><g></g></svg></div>"),
            ("<pre><p>a</p><p>b</p>", "<pre><p>a</p><p>b</p>"),
            ("<link rel=stylesheet href=a.css><div><script>a  <  b</script><p>x</p></div>", "<link rel=stylesheet href=a.css><div>\n  <script>a  <  b</script>\n  <p>x</p>\n</div>"),
            ("a<!-- x --><!-- y -->b<p>c</p><!-- z -->d", "a<!-- x --><!-- y -->b<p>c</p>\n<!-- z -->d"),
            ("1 < 2 <p>a</p><p title=\"x > y\">b</p> <div", "1 < 2 <p>a</p>\n<p title=\"x > y\">b</p> <div"),
            ("", ""),
        ] {
            assert_eq!(format(text), want, "{text}");
            assert_eq!(format(want), want, "twice: {text}");
        }
    }

    #[test]
    fn minifies() {
        for (text, want) in [
            ("<div>\n    <p>a  b\r\n c</p>\n\n  <p title=\"x  y\">d</p>\n</div>\n", "<div>\n<p>a b\nc</p>\n<p title=\"x  y\">d</p>\n</div>\n"),
            ("a <!-- x --> b<!-- y -->c", "a bc"),
            ("a <!-- x -->\n<!-- y --> <b>b</b>", "a\n<b>b</b>"),
            ("<!--[if IE]>  <p>  </p><![endif]-->", "<!--[if IE]>  <p>  </p><![endif]-->"),
            ("<pre> a  b\n\n</pre>  <textarea>  </textarea>", "<pre> a  b\n\n</pre> <textarea>  </textarea>"),
            ("<p style='white-space:pre-wrap'>a  <b>b  </b></p>  c", "<p style='white-space:pre-wrap'>a  <b>b  </b></p> c"),
            ("<script>a  <  b // c\n\n</script><style>a  {}</style>", "<script>a  <  b // c\n\n</script><style>a  {}</style>"),
            // A no-break space is text.
            ("a\u{a0}  \u{a0}b", "a\u{a0} \u{a0}b"),
            ("<<!-- x -->a> &am<!-- x --><!-- y -->p; & <!-- z -->b", "<<!-- x -->a> &am<!-- x -->p; & b"),
            ("a <!-- not closed  x", "a <!-- not closed x"),
            ("", ""),
        ] {
            assert_eq!(minify(text), want, "{text}");
            assert_eq!(minify(want), want, "twice: {text}");
        }
    }

    #[test]
    fn finds_styles_that_keep_space() {
        for css in [".ex { white-space: pre-line }", "p{color:red;white-space:pre}", "pre, .x { WHITE-SPACE : PRE }", "/* a */ .pre { white-space: break-spaces }", "<style>.a{white-space:pre-wrap}</style>"] {
            assert!(keeps_space(css), "{css}");
        }
        for css in ["", "p { white-space: nowrap }", "pre { white-space: pre-wrap }", "a{} .x pre.y, textarea { color: red; white-space: pre-wrap }", "white-space", "<style>pre{white-space:pre-wrap}</style>"] {
            assert!(!keeps_space(css), "{css}");
        }
    }

    /// What a reader sees of the text: without tags and comments, its white space as one space.
    fn seen(text: &str) -> String {
        let mut out = String::new();
        for p in pieces(text) {
            match p.kind {
                Kind::Comment | Kind::Hidden => {}
                // Blocks and line breaks are the edges of lines.
                Kind::Open | Kind::Close | Kind::Block | Kind::Br => out.push('\n'),
                _ => out.push_str(p.text),
            }
        }
        let line = |l: &str| l.split(is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        out.split('\n').map(line).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn random_entries_look_the_same() {
        use rand::prelude::*;
        let parts = [
            "<div>", "</div>", "<p>", "</p>", "<li>", "</li>", "<ul class=\"a > b\">", "</ul>", "<b>", "</b>", "<br>", "<hr/>", " ", "  ", "\t", "a", "b c", "é", "<", ">", "<!-- x  y -->", "<!--", "<pre>", "</pre>", "<script>", "</script>",
            "<span style=\"white-space:pre\">", "<span>", "</span>", "<img src=\"a.png\">", "\u{a0}", "&nbsp;", "<td>", "</td>", "<TR>", "</tr>", "\"", "'", "=", "&", "amp;",
        ];
        let mut r = StdRng::seed_from_u64(7);
        for _ in 0..60_000 {
            let text: String = (0..r.gen_range(0..14)).map(|_| *parts.choose(&mut r).unwrap()).collect();
            assert_eq!(pieces(&text).iter().map(|p| p.text).collect::<String>(), text);
            let (f, m) = (format(&text), minify(&text));
            assert_eq!(format(&f), f, "{text:?}");
            assert_eq!(minify(&m), m, "{text:?}");
            assert_eq!((seen(&f), seen(&m)), (seen(&text), seen(&text)), "{text:?}");
            let bare = |t: &str| t.replace(is_space, "");
            assert_eq!(bare(&f), bare(&text), "{text:?}");
            assert!(m.len() <= text.len());
        }
    }
}
