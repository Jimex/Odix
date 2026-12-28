//! Page assembly: a dictionary's content ([`PageContent`]) and an application's additions
//! ([`HostPage`]) made into HTML. See `docs/page-assembly.md`.
//!
//! An application takes either the pieces, for a page of its own ([`PageContent::part`],
//! [`PageContent::entries_fragment`], [`crate::render::entries_event_js`]), or a whole page
//! ([`PageContent::assemble`]), which is made of the same pieces.
//!
//! Nothing here knows the reader: the content may come from a file ([`crate::Odix::page_content`]),
//! from an editor's unsaved entries or from another format.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::render::{self, Templates};
use crate::resource;

/// What a page shows, from the dictionary alone. Host additions never go in here.
#[derive(Clone, Debug, Default)]
pub struct PageContent<'a> {
    /// Fills `{{dict_title}}`.
    pub title: Cow<'a, str>,
    pub templates: Cow<'a, Templates>,
    pub entries: Vec<PageEntry<'a>>,
}

#[derive(Clone, Debug, Default)]
pub struct PageEntry<'a> {
    pub id: u32,
    pub headword: Cow<'a, str>,
    /// The body converted to HTML ([`crate::render::body_to_html`]), with links as an ODIX file
    /// has them (`res://`, `entry://`), without the entry header and footer.
    pub html: Cow<'a, str>,
}

/// A template part of a page. The entry header and footer are not among them: they are already
/// in the entries fragment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    PageHead,
    BodyHeader,
    BodyFooter,
}

impl Part {
    /// By its name in `TMPL`: `page_head`, `body_header` or `body_footer`.
    pub fn from_name(name: &str) -> Option<Part> {
        match name {
            "page_head" => Some(Part::PageHead),
            "body_header" => Some(Part::BodyHeader),
            "body_footer" => Some(Part::BodyFooter),
            _ => None,
        }
    }
}

/// What an application adds to a page. The default adds and changes nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostPage {
    /// Attributes of `<html>` and `<body>`, such as `lang` or `class`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub html_attrs: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub body_attrs: BTreeMap<String, String>,
    pub links: LinkMap,
    /// In this order within each slot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<Extension>,
}

impl HostPage {
    /// From JSON. A field it doesn't know, such as a misspelled slot, is an error.
    pub fn from_json(s: &str) -> serde_json::Result<HostPage> {
        serde_json::from_str(s)
    }

    fn slot(&self, slot: fn(&Extension) -> &str, out: &mut String) {
        for x in &self.extensions {
            out.push_str(slot(x));
        }
    }
}

/// HTML for the slots of a page, inserted as it is: links in it are not mapped, and only
/// `entry_start` and `entry_end` have placeholders. An empty slot adds nothing to the page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extension {
    /// For people reading a saved [`HostPage`]; not used in the page.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The application's base: `<meta>` tags, configuration scripts, default CSS.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub head_base: String,
    /// CSS over the application's base that still gives way to the dictionary's, such as the
    /// user's own.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub head_user: String,
    /// CSS that is meant to win over the dictionary's page head.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub head_override: String,
    /// Before the dictionary's body header.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub body_start: String,
    /// Between the body header and the entries.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub entries_start: String,
    /// Before each entry's header and after its footer. All four placeholders are filled in.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub entry_start: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub entry_end: String,
    /// Between the entries and the body footer.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub entries_end: String,
    /// After the dictionary's body footer.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub body_end: String,
}

/// What the start of a link in the dictionary's HTML becomes, wherever it is (attributes, CSS,
/// scripts); the rest of the link is kept as written. `None` leaves it alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkMap {
    /// Replaces `res://`; `""` makes resource links relative.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// Replaces `sound://`, and `res://` before a sound file (by its extension). Without it,
    /// sound files are resources like the others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    /// Replaces `entry://`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

impl LinkMap {
    /// Maps the links in `html`. Not to be applied to its own result: `entry://` mapped to
    /// `entry://item/` would become `entry://item/item/`.
    pub fn apply<'a>(&self, html: &'a str) -> Cow<'a, str> {
        if *self == LinkMap::default() {
            return Cow::Borrowed(html);
        }
        let b = html.as_bytes();
        let mut out = String::new();
        let (mut copied, mut from) = (0, 0);
        while let Some(p) = html[from..].find("://") {
            let colon = from + p;
            from = colon + 3;
            let start = b[..colon].iter().rposition(|c| !c.is_ascii_alphanumeric() && !b"+-.".contains(c)).map_or(0, |i| i + 1);
            let scheme = &html[start..colon];
            let to = if scheme.eq_ignore_ascii_case("res") {
                self.sound.as_ref().filter(|_| is_sound_link(&html[from..])).or(self.resource.as_ref())
            } else if scheme.eq_ignore_ascii_case("sound") {
                self.sound.as_ref()
            } else if scheme.eq_ignore_ascii_case("entry") {
                self.entry.as_ref()
            } else {
                None
            };
            if let Some(to) = to {
                out.push_str(&html[copied..start]);
                out.push_str(to);
                copied = from;
            }
        }
        if copied == 0 {
            return Cow::Borrowed(html);
        }
        out.push_str(&html[copied..]);
        Cow::Owned(out)
    }
}

/// Whether the link whose path starts `s` is to a sound file. It ends at a quote, whitespace,
/// `)` or `>`; its query doesn't count.
fn is_sound_link(s: &str) -> bool {
    let end = s.find(|c: char| matches!(c, '"' | '\'' | ')' | '>' | '?') || c.is_whitespace()).unwrap_or(s.len());
    resource::is_sound(&s[..end])
}

impl PageContent<'_> {
    /// A template part of the page, filled in and with its links mapped.
    pub fn part(&self, part: Part, host: &HostPage) -> String {
        let mut out = String::new();
        self.push_part(part, host, &mut out);
        out
    }

    fn push_part(&self, part: Part, host: &HostPage, out: &mut String) {
        let t = match part {
            Part::PageHead => &self.templates.page_head,
            Part::BodyHeader => &self.templates.body_header,
            Part::BodyFooter => &self.templates.body_footer,
        };
        render::fill(&host.links.apply(t), None, &self.title, out);
    }

    /// The entries fragment: each entry in its header and footer, with its links mapped, and the
    /// host's `entry_start` and `entry_end` around it. The other slots are not in it.
    ///
    /// It is finished HTML. An application may edit it, and then hands it to
    /// [`PageContent::assemble_around`], which processes it no further.
    pub fn entries_fragment(&self, host: &HostPage) -> String {
        let header = host.links.apply(&self.templates.entry_header);
        let footer = host.links.apply(&self.templates.entry_footer);
        let mut out = String::with_capacity(self.entries.iter().map(|e| e.html.len() + header.len() + footer.len() + 32).sum());
        for (n, e) in self.entries.iter().enumerate() {
            if n > 0 {
                out.push('\n');
            }
            let entry = Some((&*e.headword, e.id));
            for x in &host.extensions {
                render::fill(&x.entry_start, entry, &self.title, &mut out);
            }
            render::fill(&header, entry, &self.title, &mut out);
            out.push_str(&host.links.apply(&e.html));
            render::fill(&footer, entry, &self.title, &mut out);
            for x in &host.extensions {
                render::fill(&x.entry_end, entry, &self.title, &mut out);
            }
        }
        out
    }

    /// The whole page. It dispatches `odix:entries` once the document has loaded.
    pub fn assemble(&self, host: &HostPage) -> String {
        let ids: Vec<u32> = self.entries.iter().map(|e| e.id).collect();
        self.assemble_around(&self.entries_fragment(host), Some(&ids), host)
    }

    /// The whole page around a finished entries fragment, which is inserted as it is; `entries` is
    /// not used. `ids` are those `odix:entries` reports; with `None` the page doesn't dispatch it.
    pub fn assemble_around(&self, fragment: &str, ids: Option<&[u32]>, host: &HostPage) -> String {
        let mut out = String::with_capacity(fragment.len() + self.templates.page_head.len() + 256);
        out.push_str("<!DOCTYPE html>\n<html");
        push_attrs(&host.html_attrs, &mut out);
        out.push_str("><head><meta charset=\"utf-8\">");
        host.slot(|x| &x.head_base, &mut out);
        host.slot(|x| &x.head_user, &mut out);
        self.push_part(Part::PageHead, host, &mut out);
        host.slot(|x| &x.head_override, &mut out);
        out.push_str("</head><body");
        push_attrs(&host.body_attrs, &mut out);
        out.push_str(">\n");
        host.slot(|x| &x.body_start, &mut out);
        self.push_part(Part::BodyHeader, host, &mut out);
        out.push('\n');
        host.slot(|x| &x.entries_start, &mut out);
        out.push_str(fragment);
        host.slot(|x| &x.entries_end, &mut out);
        out.push('\n');
        self.push_part(Part::BodyFooter, host, &mut out);
        host.slot(|x| &x.body_end, &mut out);
        if let Some(ids) = ids {
            out.push_str(&render::entries_event_script(ids));
        }
        out.push_str("\n</body></html>");
        out
    }
}

fn push_attrs(attrs: &BTreeMap<String, String>, out: &mut String) {
    for (k, v) in attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        render::escape_html(v, out);
        out.push('"');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(resource: Option<&str>, sound: Option<&str>, entry: Option<&str>) -> LinkMap {
        LinkMap { resource: resource.map(Into::into), sound: sound.map(Into::into), entry: entry.map(Into::into) }
    }

    /// The mapping both apps make of `res://` today: relative paths, and `sound://` for sounds.
    #[test]
    fn maps_links_as_the_apps_do() {
        let m = map(Some(""), Some("sound://"), None);
        let src = "<img src=\"res://img/a.png\"><a href='res://uk/a.MP3?x=1.png'>s</a> url(res://f.woff) res://b.ogg>x.png\n\
                   <a href=\"entry://run\">r</a><a href=\"http://x/res/a.mp3\">h</a><a href=\"sound://c.wav\">c</a> res://é.mp3";
        let want = "<img src=\"img/a.png\"><a href='sound://uk/a.MP3?x=1.png'>s</a> url(f.woff) sound://b.ogg>x.png\n\
                    <a href=\"entry://run\">r</a><a href=\"http://x/res/a.mp3\">h</a><a href=\"sound://c.wav\">c</a> sound://é.mp3";
        assert_eq!(m.apply(src), want);
        assert_eq!(m.apply(want), want);
    }

    #[test]
    fn maps_only_what_it_is_given() {
        let src = "res://a.png res://a.mp3 sound://b.mp3 entry://c wares://d ://e";
        assert!(matches!(LinkMap::default().apply(src), Cow::Borrowed(_)));
        assert!(matches!(map(None, None, Some("/")).apply("no links"), Cow::Borrowed(_)));
        assert_eq!(map(Some("/r/"), None, None).apply(src), "/r/a.png /r/a.mp3 sound://b.mp3 entry://c wares://d ://e");
        assert_eq!(map(None, Some("/s/"), Some("/e/")).apply(src), "res://a.png /s/a.mp3 /s/b.mp3 /e/c wares://d ://e");
    }
}
