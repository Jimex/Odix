//! MDX/MDD → ODIX + resource ZIP, following the spec's converter steps.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use rayon::prelude::*;

use odix_build::job::{self, Job, Meter, NoJob, Phase};
use odix_build::{move_into_place, BodySource, BuildInput, BuildReport, InputEntry, InputKey, Settings, TempFile};
use odix_core::format::{ContentType, JsonMeta, Meta};
use odix_core::render::{self, Templates};
use odix_core::view::{json, Views};
use odix_core::{CaseFold, Odix, NormProfile};
use mdx::{Inflater, Mdx};

use crate::anchors::{self, Anchors};
use crate::links;
use crate::resources::{self, ResReport};
use crate::sortcheck::{self, SortCheck};
use crate::toc::{self, Toc, TocReport};

#[derive(Clone, Debug)]
pub struct Options {
    pub settings: Settings,
    /// Expand compact HTML markers instead of keeping html-compact.
    pub expand_compact: bool,
    pub casefold: CaseFold,
    /// Take the case rule from the source header instead: no folding when the MDX
    /// says `KeyCaseSensitive="Yes"`, otherwise full folding.
    pub casefold_from_source: bool,
    /// Kept false by the converters (accents stay in keys); only a merge of an
    /// older file whose profile has it sets it.
    pub strip_marks: bool,
    /// Characters removed from keys, exactly as the user chose them.
    pub strip_chars: String,
    /// For dangling redirects, also look the target up with MDict's punctuation
    /// removed and report a unique match (the redirect stays dangling).
    pub redirect_hints: bool,
    /// Keep the anchor of a redirect like `@@@LINK=word#anchor`, where nothing has the whole target
    /// as its key but something has the word. Without this it leads to the word all the same.
    pub link_anchors: bool,
    /// Move shared CSS/script links and the common entry prefix and suffix into TMPL.
    pub templates: bool,
    /// Use these templates instead of finding them in the entries (`odix-cli build --templates`).
    /// The entries are stored as they are, and META `source.templates` says so.
    pub given_templates: Option<Templates>,
    pub resources: bool,
    pub verify: bool,
    /// META fields an MDX header doesn't have (`odix-cli build` takes them from its settings).
    pub languages: Vec<String>,
    pub author: Option<String>,
    pub licence: Option<String>,
    /// Keep this UUID (a merge keeps the file's identity, so its resource ZIP still pairs).
    pub uuid: Option<[u8; 16]>,
    /// META `created`, `modified` and `source` to write instead of the new file's own
    /// (a merge keeps where the dictionary came from and when it was made).
    pub created: Option<String>,
    pub modified: Option<String>,
    pub source_note: Option<serde_json::Value>,
    /// META `custom`: the author's own properties, written as they are.
    pub custom: serde_json::Map<String, serde_json::Value>,
    /// The USER section to write (the author's own data), as `odix_core::user::encode` makes it.
    pub user_data: Option<Vec<u8>>,
    /// The contents trees.
    pub toc: Option<Toc>,
    /// The entries are JSON: META `json`, and their views. Whatever the source's header says.
    pub json: Option<(JsonMeta, Views)>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            settings: Settings::default(),
            expand_compact: false,
            casefold: CaseFold::Full,
            casefold_from_source: false,
            strip_marks: false,
            strip_chars: String::new(),
            redirect_hints: true,
            link_anchors: true,
            templates: true,
            given_templates: None,
            resources: true,
            verify: true,
            languages: Vec::new(),
            author: None,
            licence: None,
            uuid: None,
            created: None,
            modified: None,
            source_note: None,
            custom: serde_json::Map::new(),
            user_data: None,
            toc: None,
            json: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Verify {
    pub checked: usize,
    pub lookup_failures: usize,
    pub body_mismatches: usize,
    pub headword_mismatches: usize,
    pub redirects_checked: usize,
    pub redirect_failures: usize,
    /// Nodes of the contents trees that don't lead where a lookup of their word does.
    pub toc_failures: usize,
    pub examples: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub mdx_keys: usize,
    pub entries: usize,
    pub redirects: usize,
    pub redirect_keys: usize,
    pub dangling_redirects: Vec<String>,
    /// Dangling redirects whose target matches exactly one entry once MDict's
    /// punctuation is ignored: diagnostics only, nothing was redirected.
    pub redirect_hints: Vec<String>,
    /// Dangling redirects whose target matches several entries that way.
    pub redirect_hints_ambiguous: usize,
    pub redirect_loops: Vec<String>,
    /// Redirects that lead to a place in their entry, and those whose anchor was left out
    /// (`Options::link_anchors`).
    pub anchors: usize,
    pub anchors_ignored: usize,
    /// Redirects whose anchor is in none of the entries they lead to. A diagnostic of the check
    /// against the source, not an error: a script may still make the element.
    pub anchors_missing: Vec<String>,
    /// Redirects whose anchor isn't used, because an earlier one with the same key leads to another
    /// place in the same entry.
    pub anchors_conflicting: Vec<String>,
    /// The key rules used (META `normalization`).
    pub normalization: Option<NormProfile>,
    /// The source header's StripKey value, if it has one. It is not used: keys
    /// lose only the characters in `strip_chars`.
    pub source_strip_key: Option<String>,
    /// The source header's KeyCaseSensitive value, if it has one.
    pub source_key_case_sensitive: Option<String>,
    pub content: Option<ContentType>,
    pub styles: usize,
    pub page_head: String,
    /// The templates were given (`Options::given_templates`), not found in the entries.
    pub templates_given: Option<Templates>,
    /// The USER items written: how many, and their total size.
    pub user_data: Option<(usize, u64)>,
    /// What became of the contents trees, when there were any.
    pub toc: Option<TocReport>,
    pub entry_header_len: usize,
    /// Entries whose leading head tags moved to the page head.
    pub head_moved: usize,
    pub entry_footer_len: usize,
    pub mdx_body_bytes: u64,
    pub stored_body_bytes: u64,
    pub sort: SortCheck,
    pub build: BuildReport,
    pub resources: Option<ResReport>,
    pub verify: Option<Verify>,
    pub timings: Vec<(String, f64)>,
    pub odix_path: PathBuf,
    pub zip_path: Option<PathBuf>,
}

/// MDict's StyleSheet attribute: number, opening string, closing string, one per line.
pub fn parse_stylesheet(s: &str) -> BTreeMap<String, [String; 2]> {
    let lines: Vec<&str> = s.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut out = BTreeMap::new();
    let mut i = 0;
    while i + 2 < lines.len() {
        if let Ok(n) = lines[i].trim().parse::<u32>() {
            out.insert(n.to_string(), [lines[i + 1].to_string(), lines[i + 2].to_string()]);
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// The prefix and suffix every body shares, tracked one body at a time
/// against the first body seen.
#[derive(Default)]
struct Shared {
    first: Option<String>,
    pre: usize,
    suf: usize,
    min_len: usize,
}

impl Shared {
    fn add(&mut self, b: &str) {
        let Some(f) = &self.first else {
            self.first = Some(b.to_owned());
            (self.pre, self.suf, self.min_len) = (b.len(), b.len(), b.len());
            return;
        };
        let m = Self::measure(f, self.pre, self.suf, b);
        self.merge(m);
    }

    /// The prefix and suffix `b` shares with `first` (at most `pre` and `suf`
    /// bytes) and its length: [`Shared::add`]'s work, for a worker thread.
    fn measure(first: &str, pre: usize, suf: usize, b: &str) -> (usize, usize, usize) {
        let (fb, bb) = (first.as_bytes(), b.as_bytes());
        let p = fb[..pre].iter().zip(bb).take_while(|(x, y)| x == y).count();
        let s = fb[fb.len() - suf..].iter().rev().zip(bb.iter().rev()).take_while(|(x, y)| x == y).count();
        (p, s, b.len())
    }

    fn merge(&mut self, (p, s, len): (usize, usize, usize)) {
        self.pre = self.pre.min(p);
        self.suf = self.suf.min(s);
        self.min_len = self.min_len.min(len);
    }

    /// Length of the shared prefix, cut back to just after a '>' (and before
    /// the first compact marker when `stop_at_marker`).
    fn prefix_len(&self, stop_at_marker: bool) -> usize {
        let Some(first) = &self.first else { return 0 };
        let mut n = self.pre;
        if n == 0 {
            return 0;
        }
        while !first.is_char_boundary(n) {
            n -= 1;
        }
        let mut p = &first[..n];
        if stop_at_marker {
            if let Some(m) = p.find('`') {
                p = &p[..m];
            }
        }
        p.rfind('>').map_or(0, |i| i + 1)
    }

    /// Length of the shared suffix, at most `max`, cut forward to start at a '<'.
    fn suffix_len(&self, max: usize) -> usize {
        let Some(first) = &self.first else { return 0 };
        let mut n = self.suf.min(max);
        if n == 0 {
            return 0;
        }
        while !first.is_char_boundary(first.len() - n) {
            n -= 1;
        }
        match first[first.len() - n..].find('<') {
            Some(i) => n - i,
            None => 0,
        }
    }
}

/// Reads a whole range of a file at an offset, from any thread.
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        f.read_exact_at(buf, off)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            let n = f.seek_read(&mut buf[done..], off + done as u64)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            done += n;
        }
        Ok(())
    }
}

/// The prepared entry bodies, written to a temporary file in the output folder
/// during the first pass and read back by the builder, so the converter never
/// holds the dictionary's text in memory. The file is deleted when this is dropped.
struct SpillFile {
    path: PathBuf,
    file: Option<File>,
}

impl Drop for SpillFile {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// zstd level for the spill file: fast, and it keeps the temporary file at
/// about a quarter of the text (8 GB of text from a very large dictionary would not fit on many phones).
const SPILL_LEVEL: i32 = 1;

/// One body in the spill file, compressed on its own so it can be read in any order.
#[derive(Clone, Copy, Default)]
struct SpillRange {
    offset: u64,
    stored: u32,
    /// Length of the whole prepared body.
    raw: u32,
    /// Bytes left out at the start (moved head tags, entry header) and the length kept.
    skip: u32,
    len: u32,
}

/// Bodies in the spill file by input entry index, with the moved head tags
/// and the shared header and footer left out when they are read.
struct SpillBodies {
    spill: SpillFile,
    ranges: Vec<SpillRange>,
}

impl BodySource for SpillBodies {
    fn body_len(&self, i: usize) -> usize {
        self.ranges[i].len as usize
    }
    fn read_body(&self, i: usize, out: &mut Vec<u8>) -> Result<()> {
        self.read_range(self.ranges[i], out)
    }
}

impl SpillBodies {
    fn read_range(&self, r: SpillRange, out: &mut Vec<u8>) -> Result<()> {
        let mut stored = vec![0u8; r.stored as usize];
        read_at(self.spill.file.as_ref().unwrap(), &mut stored, r.offset).context("reading the body spill file")?;
        let body = zstd::bulk::decompress(&stored, r.raw as usize).context("decompressing a spilled body")?;
        if body.len() != r.raw as usize {
            anyhow::bail!("a spilled body has the wrong length");
        }
        out.extend_from_slice(&body[r.skip as usize..(r.skip + r.len) as usize]);
        Ok(())
    }
}

/// Raw MDX text gathered before a batch is prepared on worker threads. One
/// batch is being prepared while the next is gathered.
const BATCH_BYTES: usize = 16 << 20;

const HEAD_TAG: &str = r#"(?:<link\b[^>]*>|<script\b[^>]*\bsrc\s*=[^>]*>\s*</script\s*>|<style\b[^>]*>.*?</style\s*>)"#;

fn head_tag_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(&format!(r"(?is)^\s*{HEAD_TAG}")).unwrap())
}

/// The leading `<link>`, `<script src>` and `<style>` tags of a body, and how
/// many bytes they (with the whitespace around them) take.
fn take_head_tags(body: &str) -> (Vec<String>, usize) {
    let mut tags = Vec::new();
    let mut pos = 0usize;
    while let Some(m) = head_tag_re().find(&body[pos..]) {
        tags.push(m.as_str().trim().to_owned());
        pos += m.end();
    }
    let ws = body[pos..].len() - body[pos..].trim_start().len();
    let consumed = if tags.is_empty() { 0 } else { pos + ws };
    (tags, consumed)
}

/// Tags are the same head resource when they load the same URL.
fn head_key(tag: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)\b(?:href|src)\s*=\s*["']([^"']*)["']"#).unwrap());
    match re.captures(tag) {
        Some(c) => c[1].to_owned(),
        None => tag.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// The tags at the start of a prepared body that [`prepare`] moves to the page head.
#[derive(Debug, Default)]
pub struct HeadTags {
    /// What each loads, or its text for a `<style>`, which is what makes two tags the same; and
    /// where it is.
    pub tags: Vec<(String, std::ops::Range<usize>)>,
    /// Where the rest of the body starts, after the white space that follows them.
    pub end: usize,
}

/// Finds the leading `<link>`, `<script src>` and `<style>` tags of a body. There are none when one
/// of them has a template placeholder.
pub fn head_tags(body: &str) -> HeadTags {
    let mut out = HeadTags::default();
    while let Some(m) = head_tag_re().find(&body[out.end..]) {
        let tag = m.as_str().trim_start();
        if tag.contains("{{") {
            return HeadTags::default();
        }
        let end = out.end + m.end();
        out.tags.push((head_key(tag), end - tag.len()..end));
        out.end = end;
    }
    if !out.tags.is_empty() {
        out.end = body.len() - body[out.end..].trim_start().len();
    }
    out
}

/// The same names for all such tags of a page head, wherever they are in it.
pub fn page_head_keys(page_head: &str) -> Vec<String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(&format!("(?is){HEAD_TAG}")).unwrap());
    re.find_iter(page_head).map(|m| head_key(m.as_str())).collect()
}

/// Moves a body's leading head tags out unless they use template
/// placeholders. Returns the tags taken, or None if the body is unchanged.
fn strip_head_tags(r: &mut String) -> Option<Vec<String>> {
    let (tags, consumed) = take_head_tags(r);
    if tags.is_empty() || tags.iter().any(|t| t.contains("{{")) {
        return None;
    }
    r.drain(..consumed);
    Some(tags)
}

/// A record as stored before templates: compact markers expanded if asked,
/// links rewritten and trailing whitespace dropped (HTML only).
fn prepare_body(b: String, is_html: bool, expand: Option<&render::Styles>) -> String {
    let b = match expand {
        Some(st) => render::expand_compact(&b, st),
        None => b,
    };
    if is_html {
        // Trailing whitespace is insignificant in HTML.
        let rewritten = match links::rewrite(&b) {
            std::borrow::Cow::Owned(o) => Some(o),
            std::borrow::Cow::Borrowed(_) => None,
        };
        let mut r = rewritten.unwrap_or(b);
        r.truncate(r.trim_end().len());
        r
    } else {
        b
    }
}

/// An entry in JSON as stored: its normal form. What isn't JSON stays as it is; the builder names it
/// with the other wrong entries.
fn prepare_json(b: String) -> String {
    json::normalize(&b).unwrap_or(b)
}

/// A [`Record::Finished`] as stored.
fn finished_body(b: String, expand: Option<&render::Styles>) -> String {
    match expand {
        Some(st) => render::expand_compact(&b, st),
        None => b,
    }
}

/// What one record of a [`Source`] holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// MDict text: an entry's body, or `@@@LINK=word`, a redirect to every entry of that headword.
    MDict(String),
    /// An entry's body, whatever it starts with.
    Body(String),
    /// An entry's body stored exactly as it is: links and trailing space stay, and no templates
    /// are looked for in it, so the options must give the templates or turn them off. Only compact
    /// markers are expanded if that is asked for.
    Finished(String),
    /// A redirect to every entry of a headword, as `@@@LINK=` text is.
    Redirect(String),
    /// Another key of the record with this number. Unlike a redirect by headword, it leads to
    /// that entry alone when others share its headword.
    Alias(usize),
    /// A redirect to a place in the entries it leads to: the `id` of an element there.
    Anchored(Link, String),
}

/// Where a redirect record leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Every entry of this headword.
    Headword(String),
    /// The entry of this record, or where that record leads.
    Record(usize),
}

/// An entry's text, and whether it is stored exactly as it is ([`Record::Finished`]).
type Text = (String, bool);

/// A redirect as a record gives it.
struct Lead {
    link: Link,
    anchor: Option<String>,
    /// It is `@@@LINK=` text, in which `#` may start an anchor.
    text: bool,
}

impl Lead {
    fn to(link: Link) -> Lead {
        Lead { link, anchor: None, text: false }
    }
}

impl Record {
    /// Bytes of text in the source.
    fn text_len(&self) -> usize {
        match self {
            Record::MDict(t) | Record::Body(t) | Record::Finished(t) => t.len(),
            Record::Redirect(_) | Record::Alias(_) | Record::Anchored(..) => 0,
        }
    }

    fn split(self) -> std::result::Result<Text, Lead> {
        match self {
            Record::MDict(t) => match t.trim_start().strip_prefix("@@@LINK=") {
                Some(l) => Err(Lead { text: true, ..Lead::to(Link::Headword(l.lines().next().unwrap_or("").trim().to_owned())) }),
                None => Ok((t, false)),
            },
            Record::Body(t) => Ok((t, false)),
            Record::Finished(t) => Ok((t, true)),
            Record::Redirect(k) => Err(Lead::to(Link::Headword(k))),
            Record::Alias(i) => Err(Lead::to(Link::Record(i))),
            Record::Anchored(link, a) => Err(Lead { anchor: Some(a).filter(|a| !a.is_empty()), ..Lead::to(link) }),
        }
    }
}

/// Where a converter's input comes from: an MDX file, MDict source text or an ODIX file with
/// changes. Records are numbered `0..len()`.
///
/// Memory: the converter does not hold the dictionary's text. Entry bodies go to
/// a spill file in `out_dir` (deleted afterwards), the builder reads them back
/// block by block, and the check against the source reads the records again, so
/// a source must give the same records each time.
pub trait Source: Sync {
    fn len(&self) -> usize;
    fn key(&self, i: usize) -> &str;
    /// MDict header attributes: Title, Description, StyleSheet, Compact, Format, …
    fn header(&self) -> &BTreeMap<String, String>;
    /// Calls `f` once with each record, in whatever order is cheapest, and stops at its first error.
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> Result<()>) -> Result<()>;
    /// For the META source note.
    fn file_name(&self) -> String;
    /// The MDX key order check; not available for other sources.
    fn sort_check(&self) -> SortCheck {
        SortCheck::default()
    }
}

pub struct MdxSource {
    pub mdx: Mdx,
    name: String,
}

impl MdxSource {
    pub fn open(path: &Path) -> Result<MdxSource> {
        Ok(MdxSource {
            mdx: Mdx::open(path, Inflater::Libdeflate)?,
            name: path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
        })
    }
}

impl Source for MdxSource {
    fn len(&self) -> usize {
        self.mdx.keys.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.mdx.keys[i].key
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.mdx.header
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> Result<()>) -> Result<()> {
        self.mdx.for_each_record_par(|b| self.mdx.record_text(b), |i, t| f(i, Record::MDict(t)))
    }
    fn file_name(&self) -> String {
        self.name.clone()
    }
    fn sort_check(&self) -> SortCheck {
        sortcheck::check(&self.mdx)
    }
}

/// Where the resource ZIP's files come from.
pub enum ResourcePlan {
    /// The MDD files (or resource ZIPs) and loose files beside an MDX, as MDict readers find them.
    BesideMdx(PathBuf),
    /// MDD, MDX, ZIP files or folders, as `odix-cli res pack` takes them; the first file of a name wins.
    Sources(Vec<PathBuf>),
    /// Resource ZIPs that are already there: listed in META, nothing written.
    Keep(Vec<String>),
}

/// MDX (and the MDD files beside it) → `<out_dir>/<name>.odix` and `<name>.res.zip`.
pub fn convert(mdx_path: &Path, out_dir: &Path, opts: &Options) -> Result<Report> {
    convert_with(mdx_path, out_dir, opts, &NoJob)
}

/// [`convert`], reporting to `job`.
pub fn convert_with(mdx_path: &Path, out_dir: &Path, opts: &Options, job: &dyn Job) -> Result<Report> {
    let src = MdxSource::open(mdx_path)?;
    let stem = mdx_path.file_stem().unwrap().to_string_lossy().into_owned();
    convert_source_with(&src, &stem, &ResourcePlan::BesideMdx(mdx_path.to_path_buf()), out_dir, opts, job)
}

fn header_flag(h: &BTreeMap<String, String>, name: &str) -> bool {
    h.get(name).is_some_and(|v| v.eq_ignore_ascii_case("yes"))
}

/// The characters MDict readers ignore in keys (DictTango's MDX lookup). Used only
/// for the redirect diagnostics, never for ODIX keys.
pub const LEGACY_MDICT_PUNCTUATION: &str = " @_&$/.,-'()[]#<>!
";

/// The case rule an MDX header asks for: none with `KeyCaseSensitive="Yes"`, else full.
pub fn source_casefold(h: &BTreeMap<String, String>) -> CaseFold {
    if header_flag(h, "KeyCaseSensitive") {
        CaseFold::None
    } else {
        CaseFold::Full
    }
}

/// The content type an MDict header asks for, and its compact HTML style table. The type is compact
/// HTML only when there is a table.
pub fn source_content(h: &BTreeMap<String, String>) -> (ContentType, BTreeMap<String, [String; 2]>) {
    let compact = header_flag(h, "Compact") || header_flag(h, "Compat");
    let styles = if compact { parse_stylesheet(h.get("StyleSheet").map_or("", String::as_str)) } else { BTreeMap::new() };
    let content = match h.get("Format").map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("text") => ContentType::Text,
        Some("markdown") => ContentType::Markdown,
        _ if !styles.is_empty() => ContentType::HtmlCompact,
        _ => ContentType::Html,
    };
    (content, styles)
}

/// The records of a [`Source`], prepared for storing: links taken apart, bodies rewritten and in a
/// temporary file, and the templates found in them (or given) left out. [`prepare`] makes it.
pub struct Prepared {
    pub content: ContentType,
    /// The compact HTML style table, links rewritten; empty when the markers were expanded.
    pub styles: BTreeMap<String, [String; 2]>,
    pub templates: Templates,
    /// By record: where a redirect leads, None for an entry.
    pub links: Vec<Option<Link>>,
    /// The anchors of the redirects that have one.
    pub anchors: Anchors,
    /// By record; a redirect's body is empty.
    bodies: SpillBodies,
    /// What the check against the source needs to prepare a record again.
    is_html: bool,
    is_json: bool,
    expand: Option<render::Styles>,
    /// The templates were found: leading head tags are left out of the bodies.
    moved: bool,
}

impl Prepared {
    /// The records that are entries, in the source's order.
    pub fn entries(&self) -> Vec<usize> {
        (0..self.links.len()).filter(|&i| self.links[i].is_none()).collect()
    }

    /// The text of entry record `i` as it is stored, appended to `out`.
    pub fn read_body(&self, i: usize, out: &mut Vec<u8>) -> Result<()> {
        self.bodies.read_body(i, out)
    }

    /// The whole text of entry record `i`: as [`Prepared::read_body`] gives it, but with the head
    /// tags, header and footer that were found in the entries and left out.
    pub fn read_whole(&self, i: usize) -> Result<String> {
        let r = self.bodies.ranges[i];
        let mut out = Vec::new();
        self.bodies.read_range(SpillRange { skip: 0, len: r.raw, ..r }, &mut out)?;
        String::from_utf8(out).context("a spilled body is not UTF-8")
    }

    /// Bytes entry record `i` takes in the temporary file: about what its text takes compressed.
    pub fn stored_len(&self, i: usize) -> u64 {
        self.bodies.ranges[i].stored.into()
    }

    /// A record's text once more, as it was before the shared header and footer were left out.
    fn again(&self, (raw, finished): Text) -> String {
        if self.is_json {
            return json::normalize(&raw).unwrap_or(raw);
        }
        if finished {
            return finished_body(raw, self.expand.as_ref());
        }
        let mut b = prepare_body(raw, self.is_html, self.expand.as_ref());
        if self.moved {
            strip_head_tags(&mut b);
        }
        b
    }

    /// The bodies of the entry records `idx`, in that order, for the builder. Takes the temporary file.
    fn take_bodies(&mut self, idx: &[usize]) -> SpillBodies {
        let ranges = std::mem::take(&mut self.bodies.ranges);
        SpillBodies {
            spill: std::mem::replace(&mut self.bodies.spill, SpillFile { path: PathBuf::new(), file: None }),
            ranges: idx.iter().map(|&i| ranges[i]).collect(),
        }
    }
}

/// Reads a source and prepares its records: the first part of a conversion, also for a caller that
/// stores the entries elsewhere. The bodies go to a new file at `spill_path`, which is deleted with
/// the result. Of the options it uses the templates, `expand_compact`, `link_anchors` and the key
/// rules, by which it tells whether `#` in a redirect starts an anchor.
pub fn prepare(src: &dyn Source, opts: &Options, spill_path: &Path, rep: &mut Report, job: &dyn Job) -> Result<Prepared> {
    let n_keys = src.len();
    let given = opts.given_templates.as_ref();

    // Content type, from the header: compact HTML, plain text or HTML.
    let (mut content, mut styles) = source_content(src.header());
    if content == ContentType::HtmlCompact && opts.expand_compact {
        content = ContentType::Html;
    }
    let is_json = opts.json.is_some();
    if is_json {
        content = ContentType::Json;
        styles.clear();
    }
    let style_map = render::styles_from_meta(&styles);
    let is_html = matches!(content, ContentType::Html | ContentType::HtmlCompact);
    let expand = (!styles.is_empty() && opts.expand_compact).then_some(style_map);

    // Read the records once. Each entry is prepared (compact
    // markers, link rewriting) in batches on worker threads and written to the
    // spill file; only the redirects, offsets and template candidates stay in
    // memory. Head tags and the shared prefix and suffix are found here
    // too, and taken out of the bodies only when they are read back.
    let spill = SpillFile { file: Some(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(spill_path).with_context(|| format!("creating {}", spill_path.display()))?), path: spill_path.to_path_buf() };
    let mut links: Vec<Option<Link>> = (0..n_keys).map(|_| None).collect();
    let mut found_anchors = Anchors::new();
    // Redirects whose target may end in an anchor.
    let mut maybe: Vec<usize> = Vec::new();
    // Entry key index → where its body is in the spill file (skip: bytes of movable head tags).
    let mut slots: Vec<SpillRange> = vec![SpillRange::default(); n_keys];
    // Head key → (key index, position, tag) of the first entry, in key order, that has it.
    let mut heads: HashMap<String, (usize, usize, String)> = HashMap::new();
    let mut shared = Shared::default();
    let mut head_moves = 0usize;
    // Reading and decoding (on the source's threads) and preparing a batch (on
    // a worker thread, which spreads it over the rayon pool) overlap: the
    // reader fills the next batch while the worker prepares this one.
    let mut too_big: Option<usize> = None;
    let mut meter = Meter::new(job, Phase::Read, Some(n_keys as u64))?;
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<(usize, Text)>>(1);
        let file = spill.file.as_ref().unwrap();
        let (expand, slots, heads, shared, head_moves, too_big) = (&expand, &mut slots, &mut heads, &mut shared, &mut head_moves, &mut too_big);
        let worker = scope.spawn(move || -> Result<()> {
            let mut w = std::io::BufWriter::with_capacity(1 << 20, file);
            let mut pos = 0u64;
            for batch in rx {
                let prepared: Vec<(usize, String, usize, Vec<String>, Vec<u8>)> = batch
                    .into_par_iter()
                    .map_init(
                        || zstd::bulk::Compressor::new(SPILL_LEVEL).expect("zstd"),
                        |c, (i, (raw, finished))| -> Result<_> {
                            let body = if is_json { prepare_json(raw) } else if finished { finished_body(raw, expand.as_ref()) } else { prepare_body(raw, is_html, expand.as_ref()) };
                            let (tags, consumed) = take_head_tags(&body);
                            let movable = !tags.is_empty() && !tags.iter().any(|t| t.contains("{{"));
                            let stored = c.compress(body.as_bytes()).context("compressing a body for the spill file")?;
                            Ok(if movable { (i, body, consumed, tags, stored) } else { (i, body, 0, Vec::new(), stored) })
                        },
                    )
                    .collect::<Result<_>>()?;
                // The first body starts the shared prefix and suffix; the others are
                // compared with it on worker threads, which also free them.
                if shared.first.is_none() {
                    if let Some((_, body, consumed, _, _)) = prepared.first() {
                        shared.add(&body[*consumed..]);
                    }
                }
                let first = shared.first.as_deref().unwrap_or("");
                let (pre, suf) = (shared.pre, shared.suf);
                let measured: Vec<(usize, usize, usize, Vec<String>, Vec<u8>, (usize, usize, usize))> = prepared
                    .into_par_iter()
                    .map(|(i, body, consumed, tags, stored)| (i, body.len(), consumed, tags, stored, Shared::measure(first, pre, suf, &body[consumed..])))
                    .collect();
                for (i, body_len, consumed, tags, stored, m) in measured {
                    if !tags.is_empty() {
                        *head_moves += 1;
                        for (p, tag) in tags.into_iter().enumerate() {
                            let k = head_key(&tag);
                            match heads.get_mut(&k) {
                                Some(e) if (e.0, e.1) <= (i, p) => {}
                                Some(e) => *e = (i, p, tag),
                                None => {
                                    heads.insert(k, (i, p, tag));
                                }
                            }
                        }
                    }
                    shared.merge(m);
                    if body_len > u32::MAX as usize {
                        *too_big = Some(i);
                        anyhow::bail!("an entry is over 4 GB");
                    }
                    slots[i] = SpillRange { offset: pos, stored: stored.len() as u32, raw: body_len as u32, skip: consumed as u32, len: 0 };
                    w.write_all(&stored)?;
                    pos += stored.len() as u64;
                }
            }
            w.flush()?;
            Ok(())
        });
        let mut batch: Vec<(usize, Text)> = Vec::new();
        let mut batch_bytes = 0usize;
        // A send fails only when the worker has stopped on an error, which join returns.
        let read = src.for_each_record(&mut |i, record| {
            meter.add(1)?;
            rep.mdx_body_bytes += record.text_len() as u64;
            let raw = match record.split() {
                Ok(raw) => raw,
                Err(l) => {
                    if let Link::Record(t) = l.link {
                        anyhow::ensure!(t < n_keys, "{:?} is an alias of record {t}, but there are {n_keys}", src.key(i));
                    }
                    if l.text && matches!(&l.link, Link::Headword(t) if t.contains('#')) {
                        maybe.push(i);
                    }
                    if let Some(a) = l.anchor {
                        found_anchors.insert(i, a);
                    }
                    links[i] = Some(l.link);
                    return Ok(());
                }
            };
            anyhow::ensure!(!raw.1 || given.is_some() || !opts.templates, "{:?} is finished text, so its templates must be given", src.key(i));
            batch_bytes += raw.0.len();
            batch.push((i, raw));
            if batch_bytes >= BATCH_BYTES {
                tx.send(std::mem::take(&mut batch)).map_err(|_| anyhow::anyhow!("the batch worker stopped"))?;
                batch_bytes = 0;
            }
            Ok(())
        });
        if read.is_ok() && !batch.is_empty() {
            let _ = tx.send(batch);
        }
        drop(tx);
        let worked = worker.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        worked.and(read)
    })
    .map_err(|e| match too_big {
        Some(i) => anyhow::anyhow!("entry {:?} is over 4 GB", src.key(i)),
        None => e,
    })?;
    meter.finish();
    if !maybe.is_empty() {
        maybe.sort_unstable();
        let split = anchors::split(&|i| src.key(i), &mut links, &maybe, &key_rules(src, opts), job)?;
        if opts.link_anchors {
            found_anchors.extend(split);
        } else {
            rep.anchors_ignored = split.len();
        }
    }

    // Compact styles get their links rewritten as well.
    if content == ContentType::HtmlCompact {
        for v in styles.values_mut() {
            v[0] = links::rewrite(&v[0]).into_owned();
            v[1] = links::rewrite(&v[1]).into_owned();
        }
    }
    if opts.expand_compact {
        styles.clear();
    }

    // Templates. First, each entry's leading <link>, <script src> and
    // <style> tags move to the page head (one copy of each, by URL). Then the
    // prefix and suffix every entry still shares become the entry header and footer.
    let mut templates = Templates::default();
    let (mut pre, mut suf) = (0usize, 0usize);
    let entries = links.iter().filter(|l| l.is_none()).count();
    let moved = given.is_none() && opts.templates && entries > 1 && is_html;
    if let Some(g) = given {
        // Given templates get the same link rewriting as the entries: style.css → res://style.css.
        templates = crate::templates::map(g, |x| links::rewrite(x).into_owned());
        rep.templates_given = Some(templates.clone());
    }
    if moved {
        let mut tags: Vec<(usize, usize, String)> = heads.into_values().collect();
        tags.sort_unstable_by_key(|x| (x.0, x.1));
        templates.page_head = tags.into_iter().map(|x| x.2).collect::<Vec<_>>().join("");
        rep.head_moved = head_moves;

        let is_compact = content == ContentType::HtmlCompact;
        pre = shared.prefix_len(is_compact);
        suf = if is_compact { 0 } else { shared.suffix_len(shared.min_len - pre) };
        let first = shared.first.as_deref().unwrap_or("");
        let prefix = &first[..pre];
        let suffix = &first[first.len() - suf..];
        if prefix.contains("{{") || suffix.contains("{{") {
            pre = 0;
            suf = 0;
        } else {
            templates.entry_header = prefix.to_owned();
            templates.entry_footer = suffix.to_owned();
        }
    }
    drop(shared);
    rep.page_head = templates.page_head.clone();
    if given.is_none() {
        rep.entry_header_len = templates.entry_header.len();
        rep.entry_footer_len = templates.entry_footer.len();
    }
    rep.content = Some(content);
    rep.styles = styles.len();
    if content == ContentType::HtmlCompact && styles.is_empty() {
        content = ContentType::Html;
    }

    // The parts of each body that are stored.
    let mut ranges = slots;
    for (r, _) in ranges.iter_mut().zip(&links).filter(|(_, l)| l.is_none()) {
        let skip = if moved { r.skip as usize } else { 0 } + pre;
        (r.skip, r.len) = (skip as u32, (r.raw as usize - skip - suf) as u32);
        rep.stored_body_bytes += r.len as u64;
    }
    Ok(Prepared { content, styles, templates, links, anchors: found_anchors, bodies: SpillBodies { spill, ranges }, is_html, is_json, expand, moved })
}

/// Where the redirects of a source lead, by record.
#[derive(Debug, Default)]
pub struct Resolved {
    /// Redirects and the entries they lead to.
    pub targets: Vec<(usize, Vec<usize>)>,
    /// Redirects that lead to nothing.
    pub nowhere: Vec<usize>,
    /// Redirects that only lead to each other.
    pub loops: Vec<usize>,
    /// Redirect, entry and the redirect whose anchor counts there: its own, or that of the first
    /// one on the way that has one.
    pub anchors: Vec<(usize, usize, usize)>,
}

impl Resolved {
    /// The redirect whose anchor counts when redirect `i` leads to entry `t`.
    pub fn anchor_of(&self, i: usize, t: usize) -> Option<usize> {
        self.anchors.binary_search_by(|a| (a.0, a.1).cmp(&(i, t))).ok().map(|n| self.anchors[n].2)
    }
}

/// The records with this key, in a sorted list of keys and records.
fn equal_range<'a, K: std::borrow::Borrow<str>>(v: &'a [(K, u32)], key: &'a str) -> impl Iterator<Item = usize> + 'a {
    let a = v.partition_point(|x| x.0.borrow() < key);
    v[a..].iter().take_while(move |x| x.0.borrow() == key).map(|x| x.1 as usize)
}

/// Follows every redirect in `link` (by record, None for an entry) to its entries. `key` gives the
/// key of a record, and `anchors` those of the redirects. A target is looked for as it is written and then, if there is none, by the key
/// rules lookups use.
pub fn resolve_links<'a>(key: &(dyn Fn(usize) -> &'a str + Sync), link: &[Option<Link>], anchors: &Anchors, norm: &NormProfile, job: &dyn Job) -> Result<Resolved> {
    let n_keys = link.len();
    let mut out = Resolved::default();
    // Key indexes sorted by key and by normalized key (ascending index within
    // equal keys): flat lists rather than maps with a list per key.
    let mut by_key: Vec<(&str, u32)> = (0..n_keys).map(|i| (key(i), i as u32)).collect();
    by_key.par_sort_unstable();
    let mut by_norm: Vec<(Box<str>, u32)> = (0..n_keys).into_par_iter().map(|i| (norm.normalize(key(i)).into_boxed_str(), i as u32)).collect();
    by_norm.par_sort_unstable();
    let candidates = |target: &str, from: usize| -> Vec<usize> {
        let c: Vec<usize> = equal_range(&by_key, target).filter(|&c| c != from).collect();
        if !c.is_empty() {
            return c;
        }
        equal_range(&by_norm, &norm.normalize(target)).filter(|&c| c != from).collect()
    };
    for (i, l) in link.iter().enumerate() {
        if l.is_none() {
            continue;
        }
        job::check(job)?;
        // The entries, and the redirect whose anchor counts there.
        let mut found: Vec<(usize, Option<usize>)> = Vec::new();
        let mut visited: HashSet<usize> = HashSet::from([i]);
        let mut frontier: Vec<(usize, Option<usize>)> = vec![(i, None)];
        let mut looped = false;
        while let Some((from, via)) = frontier.pop() {
            let via = via.or_else(|| anchors.contains_key(&from).then_some(from));
            let c = match &link[from] {
                Some(Link::Headword(t)) => candidates(t, from),
                Some(Link::Record(r)) => vec![*r],
                None => Vec::new(),
            };
            let direct: Vec<usize> = c.iter().copied().filter(|&x| link[x].is_none()).collect();
            if !direct.is_empty() {
                found.extend(direct.into_iter().map(|e| (e, via)));
                continue;
            }
            for x in c {
                if visited.insert(x) {
                    frontier.push((x, via));
                } else {
                    looped = true;
                }
            }
        }
        // Of several ways to one entry, one with an anchor counts.
        found.sort_unstable_by_key(|f| (f.0, f.1.unwrap_or(usize::MAX)));
        found.dedup_by_key(|f| f.0);
        if found.is_empty() {
            if looped {
                out.loops.push(i);
            } else {
                out.nowhere.push(i);
            }
        } else {
            out.anchors.extend(found.iter().filter_map(|&(e, via)| Some((i, e, via?))));
            out.targets.push((i, found.into_iter().map(|f| f.0).collect()));
        }
    }
    Ok(out)
}

/// The key rules the options give a dictionary.
fn key_rules(src: &dyn Source, opts: &Options) -> NormProfile {
    let casefold = if opts.casefold_from_source { source_casefold(src.header()) } else { opts.casefold };
    NormProfile::new(casefold, opts.strip_marks, &opts.strip_chars)
}

/// META `source` for a converted dictionary: where it came from.
pub fn source_note(src: &dyn Source, redirects: usize) -> serde_json::Value {
    let mut header = src.header().clone();
    header.remove("Description");
    serde_json::json!({
        "converter": format!("odix {}", env!("CARGO_PKG_VERSION")),
        "file": src.file_name(),
        "mdx_header": header,
        "mdx_keys": src.len(),
        "redirects": redirects,
    })
}

/// Any [`Source`] → `<out_dir>/<stem>.odix` (and `<stem>.res.zip` when there are resources).
pub fn convert_source(src: &dyn Source, stem: &str, res: &ResourcePlan, out_dir: &Path, opts: &Options) -> Result<Report> {
    convert_source_with(src, stem, res, out_dir, opts, &NoJob)
}

/// [`convert_source`], reporting to `job`. The new files take the place of old ones only at the
/// end, together: when the job fails or is cancelled before that, the old ones stay.
pub fn convert_source_with(src: &dyn Source, stem: &str, res: &ResourcePlan, out_dir: &Path, opts: &Options, job: &dyn Job) -> Result<Report> {
    let mut rep = Report::default();
    let mut t = Instant::now();

    rep.mdx_keys = src.len();
    let n_keys = src.len();
    let stem = stem.to_owned();

    std::fs::create_dir_all(out_dir)?;

    // 1. Read and prepare the records, and find the templates.
    let mut prepared = prepare(src, opts, &out_dir.join(format!("{stem}.bodies.tmp")), &mut rep, job)?;
    let entry_idx = prepared.entries();
    let (link, anchors) = (std::mem::take(&mut prepared.links), std::mem::take(&mut prepared.anchors));
    lap(&mut rep, &mut t, "read MDX and rewrite links");
    job::begin(job, Phase::Keys)?;

    rep.sort = src.sort_check();
    lap(&mut rep, &mut t, "check key order (C++ module)");
    job::check(job)?;

    // 2. Resolve redirects, with the same key rules lookups use.
    let norm = key_rules(src, opts);
    rep.normalization = Some(norm.clone());
    rep.source_strip_key = src.header().get("StripKey").cloned();
    rep.source_key_case_sensitive = src.header().get("KeyCaseSensitive").cloned();
    let resolved = resolve_links(&|i| src.key(i), &link, &anchors, &norm, job)?;
    rep.redirects = resolved.targets.len() + resolved.nowhere.len() + resolved.loops.len();
    // What redirect `i` leads to, for the report.
    let target_name = |i: usize| -> &str {
        match &link[i] {
            Some(Link::Headword(t)) => t,
            Some(Link::Record(r)) => src.key(*r),
            None => "",
        }
    };
    let name = |&i: &usize| match anchors.get(&i) {
        Some(a) => format!("{} → {}#{a}", src.key(i), target_name(i)),
        None => format!("{} → {}", src.key(i), target_name(i)),
    };
    rep.redirect_loops = resolved.loops.iter().map(name).collect();
    rep.dangling_redirects = resolved.nowhere.iter().map(name).collect();
    let (redirect_targets, dangling) = (&resolved.targets, &resolved.nowhere);
    if opts.redirect_hints && !dangling.is_empty() {
        // Diagnostics only: would the target match with MDict's punctuation ignored?
        let legacy = NormProfile::new(norm.casefold, false, LEGACY_MDICT_PUNCTUATION);
        let mut by_legacy: Vec<(Box<str>, u32)> =
            (0..n_keys).into_par_iter().filter(|&i| link[i].is_none()).map(|i| (legacy.normalize(src.key(i)).into_boxed_str(), i as u32)).collect();
        by_legacy.par_sort_unstable();
        for &i in dangling {
            let target = target_name(i);
            let mut keys: Vec<&str> = equal_range(&by_legacy, &legacy.normalize(target)).map(|c| src.key(c)).collect();
            keys.sort_unstable();
            keys.dedup();
            match keys.len() {
                0 => {}
                1 => rep.redirect_hints.push(format!("{} → {}: only {:?} matches with punctuation ignored", src.key(i), target, keys[0])),
                _ => rep.redirect_hints_ambiguous += 1,
            }
        }
    }
    lap(&mut rep, &mut t, "resolve redirects");

    // 3. Build the ODIX file.
    let odix_path = out_dir.join(format!("{stem}.odix"));
    let zip_name = resources::res_zip_name(&stem);
    // Both files are made under other names and moved into place once everything is done.
    let new_odix = TempFile(out_dir.join(format!("{stem}.odix.part")));
    let mut new_zip: Option<TempFile> = None;
    let with_res = opts.resources
        && match res {
            ResourcePlan::BesideMdx(mdx_path) => !resources::mdx_resources(mdx_path).is_empty() || resources::has_loose_files(mdx_path),
            ResourcePlan::Sources(v) => !v.is_empty(),
            ResourcePlan::Keep(v) => !v.is_empty(),
        };
    let uuid = match opts.uuid {
        Some(u) => uuid::Uuid::from_bytes(u),
        None => uuid::Uuid::new_v4(),
    };

    let mut input_index = vec![usize::MAX; n_keys];
    let mut entries = Vec::with_capacity(entry_idx.len());
    for (j, &i) in entry_idx.iter().enumerate() {
        input_index[i] = j;
        entries.push(InputEntry { headword: src.key(i).to_owned(), is_page: false });
    }
    let bodies = prepared.take_bodies(&entry_idx);
    let mut extra_keys = Vec::new();
    // Entry and anchor of the redirects that have one, by redirect; and the first of a key and entry.
    let mut places: Vec<(usize, usize, &str)> = Vec::new();
    let mut first: HashMap<(&str, usize), &str> = HashMap::new();
    for (i, targets) in redirect_targets {
        for t in targets {
            // Under its own headword an entry opens at its start.
            let anchor = resolved.anchor_of(*i, *t).filter(|_| src.key(*i) != src.key(*t) && !src.key(*i).contains('\0')).map(|via| anchors[&via].as_str());
            if let Some(a) = anchor {
                if *first.entry((src.key(*i), *t)).or_insert(a) == a {
                    places.push((*i, *t, a));
                } else {
                    rep.anchors_conflicting.push(name(i));
                }
            }
            extra_keys.push(InputKey { key: src.key(*i).to_owned(), entry: input_index[*t], anchor: anchor.map(str::to_owned) });
        }
    }
    let records = toc::Records { key: &|i| src.key(i), count: n_keys, redirects: &resolved, anchors: &anchors, norm: &norm, input_index: &input_index };
    let mut contents = opts.toc.as_ref().map(|t| toc::resolve(t, &records, job)).transpose()?;
    rep.anchors = places.iter().map(|p| p.0).collect::<HashSet<_>>().len();
    rep.redirect_keys = extra_keys.len();
    rep.entries = entries.len();

    let title = src.header().get("Title").filter(|t| !t.trim().is_empty()).cloned().unwrap_or_else(|| stem.clone());
    let mut source_note = opts.source_note.clone().unwrap_or_else(|| source_note(src, rep.redirects));
    if let serde_json::Value::Object(m) = &mut source_note {
        if opts.given_templates.is_some() {
            m.insert(crate::templates::SOURCE_KEY.into(), crate::templates::SOURCE_GIVEN.into());
        } else {
            m.remove(crate::templates::SOURCE_KEY);
        }
    }
    let meta = Meta {
        title,
        description: src.header().get("Description").cloned().unwrap_or_default(),
        languages: opts.languages.clone(),
        author: opts.author.clone(),
        licence: opts.licence.clone(),
        content: prepared.content,
        compact_styles: std::mem::take(&mut prepared.styles),
        json: opts.json.as_ref().map(|j| j.0.clone()),
        normalization: norm.clone(),
        tokenizer: None,
        resources: match res {
            ResourcePlan::Keep(v) => v.clone(),
            _ if with_res => vec![zip_name.clone()],
            _ => Vec::new(),
        },
        page_count: 0,
        created: opts.created.clone().unwrap_or_else(crate::now_iso8601),
        modified: opts.modified.clone().unwrap_or_default(),
        fts: None,
        source: Some(source_note),
        custom: opts.custom.clone(),
    };
    lap(&mut rep, &mut t, "prepare entries");
    let build = odix_build::build_with(
        BuildInput {
            meta,
            entries,
            bodies: Box::new(bodies),
            extra_keys,
            templates: prepared.templates.clone(),
            uuid: *uuid.as_bytes(),
            resources: with_res,
            user_data: opts.user_data.clone(),
            toc: contents.as_mut().map(|c| std::mem::take(&mut c.trees)).unwrap_or_default(),
            views: opts.json.as_ref().map(|j| j.1.clone()),
        },
        &opts.settings,
        &new_odix.0,
        job,
    )
    .context("building the ODIX file")?;
    if let Some(u) = &opts.user_data {
        rep.user_data = Some(crate::user_data::summary(u)?);
    }
    for (name, secs) in &build.timings {
        rep.timings.push((format!("build: {name}"), *secs));
    }
    t = Instant::now();

    // 4. Resources.
    if with_res && !matches!(res, ResourcePlan::Keep(_)) {
        let zip = new_zip.insert(TempFile(out_dir.join(format!("{zip_name}.part"))));
        let zip_path = &zip.0;
        rep.resources = Some(match res {
            ResourcePlan::BesideMdx(mdx_path) => resources::write_zip(mdx_path, &resources::mdx_resources(mdx_path), zip_path, &uuid.to_string(), job)?,
            ResourcePlan::Sources(v) => resources::pack_with(v, zip_path, Some(&uuid.to_string()), job, |_| {})?,
            ResourcePlan::Keep(_) => unreachable!(),
        });
        lap(&mut rep, &mut t, "write resource ZIP");
    }

    // 5. Check every headword and redirect against the MDX.
    if opts.verify {
        let total = entry_idx.len() + n_keys + redirect_targets.len();
        let mut meter = Meter::new(job, Phase::Verify, Some(total as u64))?;
        let odix = Odix::open(&new_odix.0)?;
        odix.verify()?;
        // Found templates were taken out of the entries, so they go back around each one;
        // given templates were never in them.
        let tm = if opts.given_templates.is_some() { Templates::default() } else { odix.templates()?.clone() };
        let mut v = Verify::default();
        let mut by_id: Vec<(u32, usize)> =
            entry_idx.iter().enumerate().map(|(j, &i)| (build.entry_id_of[j], i)).collect();
        by_id.sort_unstable();
        for &(id, i) in &by_id {
            meter.add(1)?;
            v.checked += 1;
            let key = src.key(i);
            let hits = odix.lookup(key)?;
            if !hits.iter().any(|h| h.entry_id == id) {
                v.lookup_failures += 1;
                if v.examples.len() < 20 {
                    v.examples.push(format!("lookup {key:?} misses entry {id}"));
                }
            }
            if odix.headword(id)? != *key {
                v.headword_mismatches += 1;
            }
        }
        // Bodies: each MDX record prepared again, one at a time, against the stored entry.
        src.for_each_record(&mut |i, record| {
            meter.add(1)?;
            let j = input_index[i];
            if j == usize::MAX {
                return Ok(());
            }
            let Ok(raw) = record.split() else { anyhow::bail!("record {i} of the source changed during the conversion") };
            let id = build.entry_id_of[j];
            let expected = prepared.again(raw);
            let raw = odix.entry_raw(id)?;
            let mut full = String::with_capacity(raw.len() + tm.entry_header.len() + tm.entry_footer.len());
            full.push_str(&tm.entry_header);
            full.push_str(&String::from_utf8_lossy(&raw));
            full.push_str(&tm.entry_footer);
            if full != expected {
                v.body_mismatches += 1;
                if v.examples.len() < 20 {
                    v.examples.push(format!("body of {:?} (entry {id}) differs", src.key(i)));
                }
            }
            Ok(())
        })?;
        for (i, targets) in redirect_targets {
            meter.add(1)?;
            v.redirects_checked += 1;
            let hits = odix.lookup(src.key(*i))?;
            let ok = targets.iter().all(|t| {
                let id = build.entry_id_of[input_index[*t]];
                hits.iter().any(|h| h.entry_id == id)
            });
            if !ok {
                v.redirect_failures += 1;
                if v.examples.len() < 20 {
                    v.examples.push(format!("redirect {:?} misses a target", src.key(*i)));
                }
            }
        }
        meter.finish();
        let found: Vec<(u32, &str)> = places.iter().map(|&(_, t, a)| (build.entry_id_of[input_index[t]], a)).collect();
        let found = anchors::present(&odix, &found, job)?;
        for (n, p) in places.iter().enumerate() {
            let hits = odix.lookup(src.key(p.0))?;
            let id = build.entry_id_of[input_index[p.1]];
            if hits.iter().any(|h| h.entry_id == id) && odix.anchor(src.key(p.0), id)?.as_deref() != Some(p.2) {
                v.redirect_failures += 1;
                if v.examples.len() < 20 {
                    v.examples.push(format!("redirect {:?} misses its anchor {:?}", src.key(p.0), p.2));
                }
            }
            // The targets of a redirect are next to each other: one that has it is enough.
            let last = places.get(n + 1).is_none_or(|q| q.0 != p.0);
            if last && !(0..=n).rev().take_while(|&m| places[m].0 == p.0).any(|m| found[m]) {
                rep.anchors_missing.push(name(&p.0));
            }
        }
        if let Some(c) = &mut contents {
            for x in c.check(&odix, &build.entry_id_of, job)? {
                v.toc_failures += 1;
                if v.examples.len() < 20 {
                    v.examples.push(x);
                }
            }
        }
        rep.verify = Some(v);
        lap(&mut rep, &mut t, "verify");
    }

    rep.toc = contents.map(|c| c.report);

    // 6. Move the new files into place; from here on the job can't be cancelled.
    job::check(job)?;
    move_into_place(&new_odix.0, &odix_path).with_context(|| format!("moving the new file to {}", odix_path.display()))?;
    if let Some(z) = &new_zip {
        let zip_path = out_dir.join(&zip_name);
        move_into_place(&z.0, &zip_path).with_context(|| format!("moving the new file to {}", zip_path.display()))?;
        rep.zip_path = Some(zip_path);
    }

    rep.build = build;
    rep.odix_path = odix_path;
    Ok(rep)
}

fn lap(rep: &mut Report, t: &mut Instant, name: &str) {
    let now = Instant::now();
    rep.timings.push((name.to_owned(), (now - *t).as_secs_f64()));
    odix_core::memtrace::mark(name);
    *t = now;
}
