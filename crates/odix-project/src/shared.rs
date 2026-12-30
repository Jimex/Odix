//! Markup that entries share at their start and end: finding it, and moving it into the templates.
//!
//! Every page keeps its HTML when only wrappers and other parts around the entries are moved, except
//! for white space at the ends of entries. What goes to a page part is there once per page instead.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use odix_core::format::ContentType;
use odix_core::render::Templates;
use odix_tools::job::Job;
use odix_tools::templates::{part, part_mut, PARTS};
use odix_tools::{job, links};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{Error, Result};
use crate::project::Project;
use crate::snapshot;

/// Entries looked at to find out what they share; all are looked at to count it.
const SAMPLE: u64 = 4000;
/// Parts around the entries that are found at most. They have to fit into a `u64`.
const LAYERS: usize = 32;
/// Different styles and scripts that are counted, and that are listed.
const COUNTED: usize = 10_000;
const LISTED: usize = 100;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// `<link>` or `<style>`.
    Css,
    /// `<script src>`.
    Script,
    InlineScript,
    Comment,
    /// A whole element.
    Element,
    /// An opening tag and the closing tag that belongs to it.
    Wrapper,
}

/// A template, by what it is for.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    PageHead,
    BodyFooter,
    /// Before each entry, after each entry, or for a wrapper both.
    Entry,
}

/// Something entries have at their start or end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub kind: Kind,
    /// What is at the start of entries; empty for something at their end.
    pub start: String,
    /// What is at their end.
    pub end: String,
    /// How many entries have it, and how many don't.
    pub entries: usize,
    pub lacking: usize,
    /// Where it can go. The first is what should be offered.
    pub places: Vec<Place>,
    /// A page part has it already, so it is only taken out of the entries.
    pub known: bool,
    /// The parts, by their numbers, that have to be moved for this one to be: they are around it.
    pub needs: Vec<usize>,
    is: Is,
}

/// Where a part is in the [`Cut`] that takes out everything.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Is {
    /// A style or script that isn't bound to a place, by its name; whether it is at the end.
    Loose(String, bool),
    Layer(usize),
}

/// What was found, in a project as it was at one moment.
#[derive(Clone, Debug)]
pub struct Shared {
    pub parts: Vec<Part>,
    /// How many entries there are.
    pub total: usize,
    /// How many more styles and scripts there are than are listed.
    pub more: usize,
    revision: u64,
    templates: Templates,
    all: Cut,
}

/// A part that is to be moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub part: usize,
    pub place: Place,
    /// Also when entries lack it, which get it then too.
    pub to_all: bool,
}

/// What moving would make of the entries and templates.
#[derive(Clone, Debug)]
pub struct Plan {
    cut: Cut,
    pub templates: Templates,
}

/// What was moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub entries: usize,
    /// The templates that were changed.
    pub templates: Vec<&'static str>,
}

/// What is taken out of entries, as the database remembers it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cut {
    /// Styles, wherever they are at an entry's ends, and scripts at its start; by [`name_of`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    loose: Vec<String>,
    /// Scripts at its end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    end_scripts: Vec<String>,
    /// What is around it, from the outside inwards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    layers: Vec<Layer>,
    /// In compact HTML only what is before the first marker counts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    compact: bool,
}

/// What is at the start, at the end or, for a wrapper, at both. White space between it and what is
/// around it belongs to it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Layer {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    start: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    end: String,
    /// It went to a page part and not around every entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    on_page: bool,
}

// Reading HTML

/// White space as HTML means it. A no-break space is text.
pub(crate) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tag {
    /// Text, and whatever isn't understood.
    Text,
    Open,
    /// An opening tag whose content isn't part of the page like other content is.
    Special,
    Close,
    /// `<hr>`, `<img>` and the like.
    Void,
    Comment,
    Css,
    Script,
    InlineScript,
}

struct Token {
    at: Range<usize>,
    tag: Tag,
    /// For an opening or closing tag the number of its partner.
    mate: Option<usize>,
}

/// Splits HTML into tags and text. A closing tag belongs to the nearest open one of its name, so
/// others that were never closed don't matter. Styles and scripts with their content are one token.
fn tokens(text: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut open: Vec<(&str, Vec<usize>)> = Vec::new();
    let mut pos = 0;
    let put_text = |out: &mut Vec<Token>, at: Range<usize>| match out.last_mut() {
        Some(t) if t.tag == Tag::Text => t.at.end = at.end,
        _ => out.push(Token { at, tag: Tag::Text, mate: None }),
    };
    while pos < text.len() {
        let next = text[pos..].find('<').map_or(text.len(), |i| pos + i);
        let words = text[pos..next].trim_matches(is_space);
        if !words.is_empty() {
            let from = next - text[pos..next].trim_start_matches(is_space).len();
            put_text(&mut out, from..from + words.len());
        }
        if next == text.len() {
            break;
        }
        let Some((tag, name, end)) = markup(text, next) else {
            put_text(&mut out, next..next + 1);
            pos = next + 1;
            continue;
        };
        let n = out.len();
        let mut mate = None;
        if matches!(tag, Tag::Open | Tag::Special | Tag::Close) {
            let at = open.iter().position(|o| o.0.eq_ignore_ascii_case(name)).unwrap_or_else(|| {
                open.push((name, Vec::new()));
                open.len() - 1
            });
            if tag == Tag::Close {
                mate = open[at].1.pop();
                if let Some(m) = mate {
                    out[m].mate = Some(n);
                }
            } else {
                open[at].1.push(n);
            }
        }
        if tag == Tag::Text {
            put_text(&mut out, next..end);
        } else {
            out.push(Token { at: next..end, tag, mate });
        }
        pos = end;
    }
    out
}

/// The tag or comment at `at`, where a `<` is: what it is, its name and its end.
pub(crate) fn markup(text: &str, at: usize) -> Option<(Tag, &str, usize)> {
    let rest = &text[at..];
    if let Some(comment) = rest.strip_prefix("<!--") {
        return Some((Tag::Comment, "", at + 4 + comment.find("-->")? + 3));
    }
    let closing = rest.starts_with("</");
    let from = at + 1 + usize::from(closing);
    if !text[from..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let name = &text[from..];
    let name = &name[..name.find(|c| is_space(c) || matches!(c, '/' | '>')).unwrap_or(name.len())];
    let end = tag_end(text, from + name.len())?;
    let is = |names: &[&str]| names.iter().any(|n| n.eq_ignore_ascii_case(name));
    if closing {
        return Some((Tag::Close, name, end));
    }
    if is(&["script", "style"]) {
        // Whatever is in it isn't HTML.
        let close = text.as_bytes()[end..].windows(name.len() + 2).position(|w| w.starts_with(b"</") && w[2..].eq_ignore_ascii_case(name.as_bytes()))? + end;
        let whole = tag_end(text, close + 2 + name.len())?;
        let tag = if is(&["style"]) {
            Tag::Css
        } else if attributes(&text[at..end]).iter().any(|a| a.0 == "src") && text[end..close].trim_matches(is_space).is_empty() {
            Tag::Script
        } else {
            Tag::InlineScript
        };
        return Some((tag, name, whole));
    }
    let tag = if is(&["link"]) {
        Tag::Css
    } else if is(&["area", "base", "br", "col", "embed", "hr", "img", "input", "meta", "source", "track", "wbr"]) {
        Tag::Void
    } else if is(&["iframe", "math", "noscript", "object", "select", "svg", "template", "textarea", "title", "xmp"]) {
        Tag::Special
    } else {
        Tag::Open
    };
    Some((tag, name, end))
}

/// The end of a tag, after its `>`. One in the quotes of a value doesn't count.
fn tag_end(text: &str, from: usize) -> Option<usize> {
    let b = text.as_bytes();
    let (mut i, mut value) = (from, false);
    while i < b.len() {
        match b[i] {
            b'>' => return Some(i + 1),
            b'=' => value = true,
            q @ (b'"' | b'\'') if value => {
                i += 1 + b[i + 1..].iter().position(|c| *c == q)?;
                value = false;
            }
            c if is_space(c as char) => {}
            _ => value = false,
        }
        i += 1;
    }
    None
}

/// The attributes of an opening tag, names in lower case.
pub(crate) fn attributes(tag: &str) -> Vec<(String, &str)> {
    let mut rest = tag.trim_start_matches('<').trim_start_matches(|c: char| !is_space(c) && c != '/' && c != '>');
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c| is_space(c) || c == '/');
        let end = rest.find(|c| is_space(c) || matches!(c, '=' | '>' | '/')).unwrap_or(rest.len());
        if end == 0 {
            return out;
        }
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start_matches(is_space);
        let mut value = "";
        if let Some(v) = rest.strip_prefix('=') {
            let v = v.trim_start_matches(is_space);
            (value, rest) = match v.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                Some(q) => v[1..].split_once(q).unwrap_or((&v[1..], "")),
                None => v.split_at(v.find(|c| is_space(c) || c == '>').unwrap_or(v.len())),
            };
        }
        out.push((name, value));
    }
}

/// What makes two styles or scripts the same: they load the same with the same attributes, however
/// they are spelled, or for a `<style>` have the same rules.
fn name_of(tag: &str) -> String {
    let tag = links::rewrite(tag);
    if !tag.get(..5).is_some_and(|t| t.eq_ignore_ascii_case("<link")) && !tag.get(..7).is_some_and(|t| t.eq_ignore_ascii_case("<script")) {
        return tag.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    }
    let mut a = attributes(&tag);
    // These say what a browser takes them for anyway.
    a.retain(|(n, v)| !(n == "language" || n == "type" && ["text/css", "text/javascript", "application/javascript"].iter().any(|t| t.eq_ignore_ascii_case(v))));
    a.sort_unstable();
    a.dedup_by(|x, y| x.0 == y.0);
    let mut out = if tag[1..].starts_with(['l', 'L']) { "link" } else { "script" }.to_owned();
    for (n, v) in a {
        out += &format!(" {n}={v:?}");
    }
    out
}

/// The names of all styles and scripts in a template.
fn names_in(template: &str) -> Vec<String> {
    tokens(template).iter().filter(|t| matches!(t.tag, Tag::Css | Tag::Script)).map(|t| name_of(&template[t.at.clone()])).collect()
}

// Taking an entry apart

/// A style or script at one of the ends of an entry.
struct Loose<'a> {
    name: String,
    tag: &'a str,
    /// A script at the end.
    end_script: bool,
    /// Where it was, in the text without those that were taken out.
    at: usize,
}

/// An entry's text without some of its styles and scripts, and without white space at its ends.
struct Bare<'a> {
    text: String,
    /// All that were found, taken out or not. Only those taken out have a place.
    found: Vec<Loose<'a>>,
    taken: bool,
}

/// Takes styles and scripts out that `take` names, if they stand before all content of the entry or
/// after it. The white space around them goes too.
fn without_loose<'a>(text: &'a str, compact: bool, take: &dyn Fn(&str, bool) -> bool) -> Bare<'a> {
    let html = if compact { &text[..text.find('`').unwrap_or(text.len())] } else { text };
    let t = tokens(html);
    let start = t.iter().position(|t| !matches!(t.tag, Tag::Open | Tag::Comment | Tag::Css | Tag::Script | Tag::InlineScript)).unwrap_or(t.len());
    let end = if compact { t.len() } else { t[start..].iter().rposition(|t| !matches!(t.tag, Tag::Close | Tag::Comment | Tag::Css | Tag::Script | Tag::InlineScript)).map_or(start, |i| start + i + 1) };
    let (mut out, mut found, mut from, mut taken) = (String::new(), Vec::new(), 0, false);
    for (i, x) in t.iter().enumerate().filter(|(i, x)| (*i < start || *i >= end) && matches!(x.tag, Tag::Css | Tag::Script)) {
        let tag = &text[x.at.clone()];
        if tag.contains("{{") {
            continue;
        }
        let (name, end_script) = (name_of(tag), i >= start && x.tag == Tag::Script);
        if take(&name, end_script) {
            // The space before it, unless the one before that took it already.
            out.push_str(text[from..x.at.start].trim_end_matches(is_space));
            from = text.len() - text[x.at.end..].trim_start_matches(is_space).len();
            taken = true;
        }
        found.push(Loose { name, tag, end_script, at: out.len() });
    }
    out.push_str(&text[from..]);
    let left = out.len() - out.trim_start_matches(is_space).len();
    if left > 0 {
        out.drain(..left);
        found.iter_mut().for_each(|f| f.at = f.at.saturating_sub(left));
    }
    if !compact {
        out.truncate(out.trim_end_matches(is_space).len());
    }
    Bare { text: out, found, taken }
}

/// What is left of a text while its layers are taken off: a range of it, and of its tokens.
struct Rest<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    at: Range<usize>,
    of: Range<usize>,
    compact: bool,
}

impl<'a> Rest<'a> {
    fn new(text: &'a str, compact: bool) -> Rest<'a> {
        let end = if compact { text.find('`').unwrap_or(text.len()) } else { text.len() };
        let tokens = tokens(&text[..end]);
        Rest { text, at: 0..end, of: 0..tokens.len(), tokens, compact }
    }

    /// The last token of what starts with token `i`, if that is a whole element, a script or a comment.
    fn whole(&self, i: usize) -> Option<usize> {
        match self.tokens[i].tag {
            Tag::Open | Tag::Special => self.tokens[i].mate.filter(|m| *m < self.of.end),
            Tag::Text | Tag::Close => None,
            _ => Some(i),
        }
    }

    /// What the text starts with, and the number of its last token.
    fn first(&self) -> Option<(&'a str, usize)> {
        let last = if self.of.is_empty() { None } else { self.whole(self.of.start) }?;
        Some((&self.text[self.at.start..self.tokens[last].at.end], last))
    }

    /// What it ends with, and the number of its first token.
    fn last(&self) -> Option<(&'a str, usize)> {
        if self.of.is_empty() || self.compact {
            return None;
        }
        let i = self.of.end - 1;
        let first = match self.tokens[i].tag {
            Tag::Close => self.tokens[i].mate.filter(|m| self.of.contains(m))?,
            Tag::Text | Tag::Open | Tag::Special => return None,
            _ => i,
        };
        Some((&self.text[self.tokens[first].at.start..self.at.end], first))
    }

    /// The tags of an element that all of it is in.
    fn wrapper(&self) -> Option<(&'a str, &'a str)> {
        if self.compact || self.first()?.1 != self.of.end - 1 || self.tokens[self.of.start].tag != Tag::Open {
            return None;
        }
        Some((&self.text[self.at.start..self.tokens[self.of.start].at.end], &self.text[self.tokens[self.of.end - 1].at.start..self.at.end]))
    }

    /// Takes a layer off, if it is there.
    fn take(&mut self, l: &Layer) -> bool {
        match (l.start.is_empty(), l.end.is_empty()) {
            (false, false) => {
                if self.wrapper() != Some((&l.start, &l.end)) {
                    return false;
                }
                (self.of.start, self.of.end) = (self.of.start + 1, self.of.end - 1);
            }
            (false, true) => match self.first() {
                Some((s, last)) if s == l.start => self.of.start = last + 1,
                _ => return false,
            },
            (true, false) => match self.last() {
                Some((s, first)) if s == l.end => self.of.end = first,
                _ => return false,
            },
            (true, true) => return false,
        }
        (self.at.start, self.at.end) = (self.at.start + l.start.len(), self.at.end - l.end.len());
        true
    }

    /// The layers that could be taken off next.
    fn next(&self) -> Vec<Layer> {
        let layer = |start: &str, end: &str| Layer { start: start.into(), end: end.into(), on_page: false };
        let mut out = match self.wrapper() {
            Some((start, end)) => vec![layer(start, end)],
            None => self.first().map(|f| layer(f.0, "")).into_iter().chain(self.last().map(|l| layer("", l.0))).collect(),
        };
        // Long ones are content, and a template would fill in the placeholder.
        out.retain(|l| l.start.len() + l.end.len() <= 8 << 10 && !l.start.contains("{{") && !l.end.contains("{{"));
        out
    }

    /// The text with what is behind the first marker of compact HTML.
    fn text(&self) -> &'a str {
        &self.text[self.at.start..if self.compact { self.text.len() } else { self.at.end }]
    }
}

impl Cut {
    /// The entry's text without what it has of this; `None` when it has nothing of it.
    pub fn apply(&self, text: &str) -> Option<String> {
        self.take_from(text).0
    }

    /// The same, and whether the text lacks something that the templates have around every entry since.
    pub fn take_from(&self, text: &str) -> (Option<String>, bool) {
        let bare = without_loose(text, self.compact, &|n, end_script| if end_script { &self.end_scripts } else { &self.loose }.iter().any(|x| x == n));
        let mut rest = Rest::new(&bare.text, self.compact);
        let (mut had, mut lacks) = (bare.taken, false);
        for l in &self.layers {
            let has = rest.take(l);
            had |= has;
            lacks |= !has && !l.on_page;
        }
        (had.then(|| rest.text().to_owned()), lacks)
    }

    /// For texts whose links are rewritten, as those of a source are.
    pub fn with_links_rewritten(mut self) -> Cut {
        for s in self.layers.iter_mut().flat_map(|l| [&mut l.start, &mut l.end]) {
            *s = links::rewrite(s).into_owned();
        }
        self
    }
}

/// The layers at least half of these texts have, from the outside inwards.
fn layers(texts: &[String], compact: bool) -> Vec<Layer> {
    let mut rests: Vec<Rest> = texts.iter().map(|t| Rest::new(t, compact)).collect();
    let mut out = Vec::new();
    while out.len() < LAYERS {
        let mut n: HashMap<Layer, usize> = HashMap::new();
        rests.iter().flat_map(|r| r.next()).for_each(|l| *n.entry(l).or_default() += 1);
        // The most common; of several the same one each time.
        let Some((l, n)) = n.into_iter().max_by(|a, b| (a.1, &b.0.start, &b.0.end).cmp(&(b.1, &a.0.start, &a.0.end))) else { break };
        if n < 2 || n * 2 < rests.len() {
            break;
        }
        rests.iter_mut().for_each(|r| _ = r.take(&l));
        out.push(l);
    }
    out
}

// Finding

/// A style or script that was counted.
struct Counted {
    tag: String,
    entries: usize,
    /// The first entry that has it, and which of its styles and scripts it is there.
    first: (i64, usize),
    /// The layers that are inside of it in some entry, by their bits.
    around: u64,
}

/// Looks for what the entries share. Nothing changes.
pub fn find(p: &Project, job: &dyn Job) -> Result<Shared> {
    let compact = match p.manifest().dictionary.content {
        ContentType::Html => false,
        ContentType::HtmlCompact => true,
        _ => return Err(Error::Invalid("only entries in HTML have markup to share".into())),
    };
    p.db().at_one_moment(|db| {
        let (revision, templates, total) = (db.revision()?, p.templates()?, db.counts()?.0 as usize);
        let mut all = Cut { compact, ..Default::default() };
        let mut out = Shared { parts: Vec::new(), total, more: 0, revision, templates, all: all.clone() };
        if total < 2 {
            return Ok(out);
        }
        // Whatever it is, all but scripts at the end are out of the way of the layers.
        let bare = |text: &str| without_loose(text, compact, &|_, end_script| !end_script).text;
        let texts = db.sample_texts(SAMPLE, &bare, job)?;
        all.layers = layers(&texts, compact);
        drop(texts);

        let counts: Vec<AtomicUsize> = all.layers.iter().map(|_| AtomicUsize::new(0)).collect();
        let loose: Mutex<HashMap<(String, bool), Counted>> = Mutex::default();
        db.scan_texts(&|_| true, &|row, text| {
            let bare = without_loose(text, compact, &|_, end_script| !end_script);
            let mut rest = Rest::new(&bare.text, compact);
            // Where each layer that is there begins and ends, seen from outside.
            let mut places: Vec<(usize, Option<usize>, Option<usize>)> = Vec::new();
            for (i, l) in all.layers.iter().enumerate() {
                let at = rest.at.clone();
                if rest.take(l) {
                    counts[i].fetch_add(1, Ordering::Relaxed);
                    places.push((i, (!l.start.is_empty()).then_some(at.start), (!l.end.is_empty()).then_some(at.end)));
                }
            }
            if !bare.found.is_empty() {
                let middle = rest.at.start;
                let mut loose = loose.lock().unwrap_or_else(|e| e.into_inner());
                let mut seen = HashSet::new();
                for (n, f) in bare.found.into_iter().enumerate() {
                    let inside = |&&(_, start, end): &&(usize, Option<usize>, Option<usize>)| {
                        !f.end_script && if f.at <= middle { start.is_some_and(|s| f.at <= s) } else { end.is_some_and(|e| f.at >= e) }
                    };
                    let around = places.iter().filter(inside).fold(0, |b, l| b | 1u64 << l.0);
                    let key = (f.name, f.end_script);
                    let full = loose.len() >= COUNTED && !loose.contains_key(&key);
                    if full {
                        continue;
                    }
                    let first = (row.id(), n);
                    let c = loose.entry(key.clone()).or_insert_with(|| Counted { tag: f.tag.into(), entries: 0, first, around: 0 });
                    c.around |= around;
                    if first < c.first {
                        (c.first, c.tag) = (first, f.tag.into());
                    }
                    c.entries += usize::from(seen.insert(key));
                }
            }
            None::<()>
        }, job)?;

        let on_page: HashSet<String> = [&out.templates.page_head, &out.templates.body_footer].into_iter().flat_map(|t| names_in(t)).collect();
        let layer_names: Vec<Option<String>> = all.layers.iter().map(|l| loose_name(&l.start).or_else(|| loose_name(&l.end))).collect();
        let mut loose: Vec<((String, bool), Counted)> = loose.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().collect();
        // A script at the end that is one of the layers is listed as that.
        loose.retain(|((name, end_script), _)| !end_script || !layer_names.iter().flatten().any(|l| l == name));
        out.more = loose.len().saturating_sub(LISTED);
        loose.sort_unstable_by_key(|l| (std::cmp::Reverse(l.1.entries), l.1.first));
        loose.truncate(LISTED);
        loose.sort_unstable_by_key(|l| l.1.first);
        let first_layer = loose.len();
        let mut needs: Vec<Vec<usize>> = vec![Vec::new(); all.layers.len()];
        for (i, ((name, end_script), c)) in loose.into_iter().enumerate() {
            needs.iter_mut().enumerate().filter(|(l, _)| c.around & 1 << l != 0).for_each(|(_, n)| n.push(i));
            let kind = if tokens(&c.tag).first().is_some_and(|t| t.tag == Tag::Script) { Kind::Script } else { Kind::Css };
            let (start, end) = if end_script { (String::new(), c.tag) } else { (c.tag, String::new()) };
            let places = if kind == Kind::Css { vec![Place::PageHead] } else { vec![Place::PageHead, Place::BodyFooter] };
            out.parts.push(Part { kind, start, end, entries: c.entries, lacking: total - c.entries, places, known: on_page.contains(&name), needs: Vec::new(), is: Is::Loose(name, end_script) });
        }
        for (i, l) in all.layers.iter().enumerate() {
            let entries = counts[i].load(Ordering::Relaxed);
            let kind = l.kind();
            let places = match kind {
                Kind::Css => vec![Place::PageHead],
                Kind::Script if l.end.is_empty() => vec![Place::PageHead, Place::BodyFooter],
                Kind::Script | Kind::InlineScript => vec![Place::Entry, Place::PageHead, Place::BodyFooter],
                _ => vec![Place::Entry],
            };
            let side = |a: &str, b: &str| !a.is_empty() && !b.is_empty();
            let mut needs = std::mem::take(&mut needs[i]);
            needs.extend(all.layers[..i].iter().enumerate().filter(|(_, o)| side(&o.start, &l.start) || side(&o.end, &l.end)).map(|(o, _)| first_layer + o));
            let known = layer_names[i].as_ref().is_some_and(|n| on_page.contains(n));
            out.parts.push(Part { kind, start: l.start.clone(), end: l.end.clone(), entries, lacking: total - entries, places, known, needs, is: Is::Layer(i) });
        }
        out.all = all;
        Ok(out)
    })
}

/// The name of a style or script, if a layer is that.
fn loose_name(s: &str) -> Option<String> {
    let t = tokens(s);
    (t.len() == 1 && matches!(t[0].tag, Tag::Css | Tag::Script)).then(|| name_of(&s[t[0].at.clone()]))
}

impl Layer {
    fn kind(&self) -> Kind {
        if !self.start.is_empty() && !self.end.is_empty() {
            return Kind::Wrapper;
        }
        match tokens(if self.start.is_empty() { &self.end } else { &self.start }).first().map(|t| t.tag) {
            Some(Tag::Css) => Kind::Css,
            Some(Tag::Script) => Kind::Script,
            Some(Tag::InlineScript) => Kind::InlineScript,
            Some(Tag::Comment) => Kind::Comment,
            _ => Kind::Element,
        }
    }
}

// Moving

impl Plan {
    /// What would become of an entry's text; `None` when it stays.
    pub fn text(&self, text: &str) -> Option<String> {
        self.cut.apply(text)
    }
}

impl Shared {
    /// What moving these parts would do. Fails when that isn't possible: a part around one of them
    /// isn't chosen, or some entries lack one and wouldn't get it.
    pub fn plan(&self, choices: &[Choice]) -> Result<Plan> {
        let mut chosen: BTreeMap<usize, Choice> = BTreeMap::new();
        for c in choices {
            let p = self.parts.get(c.part).ok_or_else(|| Error::Invalid(format!("there is no part {}", c.part)))?;
            if !p.places.contains(&c.place) {
                return Err(Error::Invalid(format!("part {} can't go there", c.part)));
            }
            // Pages have a known one already.
            if p.lacking > 0 && !c.to_all && !p.known {
                return Err(Error::Invalid(format!("{} entries lack part {}", p.lacking, c.part)));
            }
            if chosen.insert(c.part, *c).is_some() {
                return Err(Error::Invalid(format!("part {} is chosen twice", c.part)));
            }
        }
        if chosen.is_empty() {
            return Err(Error::Invalid("nothing is chosen".into()));
        }
        if let Some((c, n)) = chosen.keys().flat_map(|&c| self.parts[c].needs.iter().map(move |&n| (c, n))).find(|(_, n)| !chosen.contains_key(n)) {
            return Err(Error::Invalid(format!("part {c} can only be moved together with part {n}, which is around it")));
        }

        let mut cut = Cut { compact: self.all.compact, ..Default::default() };
        let mut t = self.templates.clone();
        let mut on_page: HashSet<String> = [&t.page_head, &t.body_footer].into_iter().flat_map(|t| names_in(t)).collect();
        let (mut header, mut footer) = (String::new(), String::new());
        for c in chosen.values() {
            let p = &self.parts[c.part];
            let html = if p.start.is_empty() { &p.end } else { &p.start }.trim_matches(is_space);
            let name = match &p.is {
                Is::Loose(name, end_script) => {
                    if *end_script { &mut cut.end_scripts } else { &mut cut.loose }.push(name.clone());
                    Some(name.clone())
                }
                Is::Layer(i) => {
                    cut.layers.push(Layer { on_page: c.place != Place::Entry, ..self.all.layers[*i].clone() });
                    if c.place == Place::Entry {
                        header.push_str(&p.start);
                        footer.insert_str(0, &p.end);
                        continue;
                    }
                    loose_name(html)
                }
            };
            // The same one may be at the start of some entries and at the end of others.
            if name.is_none_or(|n| on_page.insert(n)) {
                if c.place == Place::PageHead { &mut t.page_head } else { &mut t.body_footer }.push_str(html);
            }
        }
        // What the author has there stays on the outside.
        t.entry_header.push_str(&header);
        t.entry_footer.insert_str(0, &footer);
        // A file can't hold line breaks at the end of a template.
        for name in PARTS {
            let s = part_mut(&mut t, name);
            s.truncate(s.trim_end_matches(['\r', '\n']).len());
        }
        Ok(Plan { cut, templates: t })
    }

    /// The entries that lack a part, in the order they were made.
    pub fn lacking(&self, p: &Project, number: usize, job: &dyn Job) -> Result<Vec<Uuid>> {
        let x = self.parts.get(number).ok_or_else(|| Error::Invalid(format!("there is no part {number}")))?;
        let compact = self.all.compact;
        let mut found = p.db().scan_texts(&|_| true, &|row, text| {
            let bare = without_loose(text, compact, &|_, end_script| !end_script);
            let has = match &x.is {
                Is::Loose(name, end_script) => bare.found.iter().any(|f| (&f.name, f.end_script) == (name, *end_script)),
                Is::Layer(i) => {
                    let mut rest = Rest::new(&bare.text, compact);
                    self.all.layers[..=*i].iter().map(|l| rest.take(l)).last() == Some(true)
                }
            };
            (!has).then_some((row.id(), row.uid))
        }, job)?;
        found.sort_unstable();
        Ok(found.into_iter().map(|f| f.1).collect())
    }
}

/// Each changed template before and after a move, by name.
pub(crate) type Changed = BTreeMap<String, [String; 2]>;

impl Project {
    /// Moves parts out of the entries into the templates, as one step for undo, after a snapshot.
    /// Fails with [`Error::Outdated`] when the project was changed since they were looked for.
    pub fn move_shared(&mut self, label: &str, s: &Shared, choices: &[Choice], job: &dyn Job) -> Result<Moved> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        let plan = s.plan(choices)?;
        if self.templates()? != s.templates {
            return Err(Error::Outdated("the templates were changed since the search".into()));
        }
        if self.db().revision()? != s.revision {
            return Err(Error::Outdated("entries were changed since the search".into()));
        }
        snapshot::take(self.manifest_path(), false)?;
        job::check(job)?;
        let changed: Vec<&'static str> = PARTS.into_iter().filter(|n| part(&s.templates, n) != part(&plan.templates, n)).collect();
        let both: Changed = changed.iter().map(|n| (n.to_string(), [part(&s.templates, n).clone(), part(&plan.templates, n).clone()])).collect();
        let entries = self.db_mut().move_markup(label, &plan.cut, &both, job)?;
        self.finish_templates()?;
        Ok(Moved { entries, templates: changed })
    }
}
