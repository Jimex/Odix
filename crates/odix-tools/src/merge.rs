//! Changes applied to an existing ODIX file, which is rebuilt with them.
//!
//! The file is loaded as a list of records: one per entry, and one redirect, with its anchor, per
//! variant key. Patches change that list in the order given, and the result goes through
//! the converter like any other [`Source`], keeping the file's UUID, settings and
//! resource ZIPs. Two patch formats:
//!
//! - **MDict source text** (`.txt`, see [`crate::source_text`]): the entries of a headword
//!   replace the file's entries and redirects of that headword; a new headword is added.
//!   A text of `@@@DELETE` removes the headword.
//! - **JSON Lines** (`.jsonl` or `.json`), one change per line, as [`Change`] describes:
//!   the app's edit export. A change with `base_hash` is skipped as a conflict when the
//!   entry no longer matches it (see [`entry_hash`]).
//!
//! Headwords are matched as spelled; when nothing is spelled the same, by the file's key
//! rules (so `Apple` finds `apple` when the keys ignore case).
//!
//! Source text holds the dictionary's own content type; the changes of JSON Lines hold HTML:
//!
//! - **HTML** takes them as they are.
//! - **Compact HTML** too, but a change with something that reads as a style marker is a conflict.
//! - **Markdown** may hold HTML. Notes become blocks of their own, and a change that Markdown
//!   would show as something else is a conflict (see [`html_in_markdown`]).
//! - **Plain text** would show the tags, so one change with HTML stops the merge.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use odix_build::job::{self, Job, NoJob, Phase};
use odix_core::render::{has_marker, html_in_markdown, markdown_to_html, Templates};
use odix_core::{ContentType, Odix};

use crate::convert::{convert_source_with, Link, Options, Record, Report, ResourcePlan, Source};
use crate::export::SourceMeta;
use crate::source_text::TextSource;

/// The hash a change's `base_hash` is checked against: XXH3-64 of the entry's HTML as
/// [`Odix::entry_html`] gives it, as 16 lowercase hex digits.
pub fn entry_hash(odix: &Odix, id: u32) -> Result<String> {
    let html = odix.entry_html(id)?;
    Ok(format!("{:016x}", xxhash_rust::xxh3::xxh3_64(html.as_bytes())))
}

/// One change of a JSON Lines patch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Change {
    /// The entries of `headword` (or only the `index`-th, counting from 0) get `html`.
    Replace {
        headword: String,
        html: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_hash: Option<String>,
    },
    /// A new entry, even when the headword is already there.
    Add { headword: String, html: String },
    /// Removes the entries of `headword` (or the `index`-th) and its redirects.
    #[serde(alias = "hide")]
    Delete {
        headword: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_hash: Option<String>,
    },
    /// HTML put before the entry's own text.
    NoteBefore {
        headword: String,
        html: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_hash: Option<String>,
    },
    /// HTML put after the entry's own text.
    NoteAfter {
        headword: String,
        html: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_hash: Option<String>,
    },
    /// `key` leads to the entries of `target`, and there to the element with the id `anchor`.
    Redirect {
        key: String,
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
    },
    /// `key` no longer leads anywhere (its redirects are removed; entries are kept).
    Unlink { key: String },
}

impl Change {
    /// The headword and the HTML of a change that has some.
    fn html(&self) -> Option<(&str, &str)> {
        match self {
            Change::Replace { headword, html, .. } | Change::Add { headword, html } | Change::NoteBefore { headword, html, .. } | Change::NoteAfter { headword, html, .. } => Some((headword, html)),
            Change::Delete { .. } | Change::Redirect { .. } | Change::Unlink { .. } => None,
        }
    }
}

/// Refuses an anchor that source text can't hold.
pub fn check_anchor(a: &str) -> Result<()> {
    if a.trim().is_empty() || a.trim() != a || a.contains(char::is_control) {
        bail!("the anchor {a:?} is empty, has spaces around it or holds a line break or another control character");
    }
    Ok(())
}

/// Whether a patch file holds JSON Lines, by its name.
pub fn is_json_patch(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl") || e.eq_ignore_ascii_case("json"))
}

/// The changes of a JSON Lines patch, in order.
pub fn read_changes(path: &Path) -> Result<Vec<Change>> {
    let text = crate::source_text::read_text(path)?;
    // DictTango's other export of edits is one JSON object over many lines.
    if text.trim_start().starts_with('{') && serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| v["format"] == "dicttango-entry-edits") {
        bail!("{} is DictTango's JSON export, which can't be matched with entries; export the edits as an ODIX patch (.jsonl) instead", path.display());
    }
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with("//") {
            out.push(serde_json::from_str(line).with_context(|| format!("{} line {}", path.display(), n + 1))?);
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
enum Body {
    /// An entry of the file, by id.
    Base(u32),
    Text(String),
    /// The headword it leads to, and the anchor there.
    Link(String, Option<String>),
    /// `@@@LINK=` text of a patch, in which `#` may start an anchor.
    LinkText(String),
}

impl Body {
    fn is_link(&self) -> bool {
        matches!(self, Body::Link(..) | Body::LinkText(_))
    }
}

/// Two parts of a Markdown entry, the second in a block of its own.
fn join_blocks(a: &str, b: &str) -> String {
    let between = if a.is_empty() || b.is_empty() { "" } else { "\n\n" };
    format!("{a}{between}{b}")
}

/// Whether two parts of a Markdown entry show together as they do apart. They don't when the first
/// leaves something open, such as a code block, or one defines a link that the other uses.
fn blocks_apart(a: &str, b: &str) -> bool {
    let html = |s: &str| markdown_to_html(&format!("{s}\n"));
    a.is_empty() || b.is_empty() || html(&join_blocks(a, b)) == html(a) + &html(b)
}

#[derive(Clone, Debug)]
struct Rec {
    key: String,
    body: Body,
    before: String,
    after: String,
    live: bool,
    /// For a link that leads to one entry only, though others have the same headword: its
    /// record. The other links lead to every entry of their headword, also to ones added later.
    only: Option<usize>,
}

#[derive(Debug, Default, Serialize)]
pub struct MergeReport {
    pub replaced: usize,
    pub added: usize,
    pub deleted: usize,
    pub noted: usize,
    pub redirects_added: usize,
    pub redirects_removed: usize,
    /// Changes whose headword isn't in the dictionary.
    pub not_found: Vec<String>,
    /// Changes skipped because the entry no longer matches their `base_hash`, or because their
    /// HTML would show as something else in a dictionary of this content type.
    pub conflicts: Vec<String>,
    pub entries_before: u32,
    pub entries_after: usize,
    #[serde(skip)]
    pub build: Option<Report>,
    pub odix_path: Option<PathBuf>,
    pub zip_path: Option<PathBuf>,
    pub backup_path: Option<PathBuf>,
    pub seconds: f64,
}

/// The file's records and the changes made to them so far.
pub struct Model<'a> {
    odix: &'a Odix,
    recs: Vec<Rec>,
    by_key: HashMap<String, Vec<usize>>,
    by_norm: HashMap<String, Vec<usize>>,
    /// Record → the links that lead to it alone ([`Rec::only`]).
    only_links: HashMap<usize, Vec<usize>>,
    /// Apply changes that are conflicts too.
    pub force: bool,
    pub report: MergeReport,
}

impl<'a> Model<'a> {
    pub fn load(odix: &'a Odix) -> Result<Model<'a>> {
        let mut m = Model {
            odix,
            recs: Vec::new(),
            by_key: HashMap::new(),
            by_norm: HashMap::new(),
            only_links: HashMap::new(),
            force: false,
            report: MergeReport { entries_before: odix.entry_count(), ..Default::default() },
        };
        let n = odix.entry_count();
        let mut headwords = Vec::with_capacity(n as usize);
        for id in 0..n {
            let hw = odix.headword(id)?;
            headwords.push(hw.clone());
            m.push(hw, Body::Base(id));
        }
        let variants = odix.redirects()?;
        // How many entries each headword has, and how many of them each variant leads to.
        let mut homographs: HashMap<&str, usize> = HashMap::new();
        for hw in &headwords {
            *homographs.entry(hw).or_default() += 1;
        }
        // With each the first anchor, and whether others differ: then every entry has its own.
        let mut reached: HashMap<(&str, &str), (usize, &Option<String>, bool)> = HashMap::new();
        for (k, id, anchor) in &variants {
            let r = reached.entry((k, &headwords[*id as usize])).or_insert((0, anchor, false));
            *r = (r.0 + 1, r.1, r.2 || r.1 != anchor);
        }
        for (k, id, anchor) in &variants {
            let target = &headwords[*id as usize];
            if k != target {
                m.push(k.clone(), Body::Link(target.clone(), anchor.clone()));
                let (n, _, differ) = reached[&(k.as_str(), target.as_str())];
                if n < homographs[target.as_str()] || differ {
                    // Entry ids are the numbers of their records: they were added first.
                    let l = m.recs.len() - 1;
                    m.recs[l].only = Some(*id as usize);
                    m.only_links.entry(*id as usize).or_default().push(l);
                }
            }
        }
        Ok(m)
    }

    fn push(&mut self, key: String, body: Body) {
        let i = self.recs.len();
        self.by_key.entry(key.clone()).or_default().push(i);
        self.by_norm.entry(self.odix.normalize(&key)).or_default().push(i);
        self.recs.push(Rec { key, body, before: String::new(), after: String::new(), live: true, only: None });
    }

    /// Live records of `key` as spelled or, when there are none, by the key rules;
    /// entries (`links` false) or redirects (`links` true).
    fn find(&self, key: &str, links: bool) -> Vec<usize> {
        let pick = |v: Option<&Vec<usize>>| -> Vec<usize> {
            v.map(|v| v.iter().copied().filter(|&i| self.recs[i].live && self.recs[i].body.is_link() == links).collect()).unwrap_or_default()
        };
        let exact = pick(self.by_key.get(key));
        if !exact.is_empty() {
            return exact;
        }
        pick(self.by_norm.get(&self.odix.normalize(key)))
    }

    /// The entries a change acts on: all of `headword`'s, or the `index`-th.
    fn targets(&mut self, what: &str, headword: &str, index: Option<usize>, base_hash: Option<&str>) -> Result<Option<Vec<usize>>> {
        let all = self.find(headword, false);
        let picked = match index {
            None => all,
            Some(n) => all.get(n).map(|&i| vec![i]).unwrap_or_default(),
        };
        if picked.is_empty() {
            let at = index.map(|n| format!(" #{n}")).unwrap_or_default();
            self.report.not_found.push(format!("{what} {headword:?}{at}"));
            return Ok(None);
        }
        if let (Some(h), false) = (base_hash, self.force) {
            for &i in &picked {
                let ok = match &self.recs[i].body {
                    Body::Base(id) if self.recs[i].before.is_empty() && self.recs[i].after.is_empty() => entry_hash(self.odix, *id)?.eq_ignore_ascii_case(h),
                    _ => false,
                };
                if !ok {
                    self.report.conflicts.push(format!("{what} {headword:?}: the entry changed since the edit was made"));
                    return Ok(None);
                }
            }
        }
        Ok(Some(picked))
    }

    /// Whether a change is a conflict because its HTML would show as something else here.
    fn misread(&mut self, what: &str, headword: &str, html: &str) -> bool {
        let why = match self.odix.meta.content {
            _ if self.force => return false,
            ContentType::HtmlCompact if has_marker(html) => "its HTML has something that reads as a compact style marker; write the backticks as &#96;",
            ContentType::Markdown if !html_in_markdown(html) => "Markdown would change its HTML; a <div> around it and no blank lines in it prevent that",
            _ => return false,
        };
        self.report.conflicts.push(format!("{what} {headword:?}: {why}"));
        true
    }

    /// The text of an entry as it is now, without its notes.
    fn text_of(&self, i: usize) -> Result<String> {
        Ok(match &self.recs[i].body {
            Body::Base(id) => String::from_utf8_lossy(&self.odix.entry_raw(*id)?).into_owned(),
            Body::Text(t) => t.clone(),
            Body::Link(..) | Body::LinkText(_) => String::new(),
        })
    }

    /// Puts a note into Markdown entries, in a block of its own.
    fn note_markdown(&mut self, headword: &str, entries: Vec<usize>, note: &str, before: bool) -> Result<()> {
        for &i in entries.iter().filter(|_| !self.force) {
            let r = &self.recs[i];
            let whole = join_blocks(&join_blocks(&r.before, &self.text_of(i)?), &r.after);
            if !(if before { blocks_apart(note, &whole) } else { blocks_apart(&whole, note) }) {
                self.report.conflicts.push(format!("note {headword:?}: the note and the entry's Markdown would change each other"));
                return Ok(());
            }
        }
        for i in entries {
            let r = &mut self.recs[i];
            if before {
                r.before = join_blocks(note, &r.before);
            } else {
                r.after = join_blocks(&r.after, note);
            }
            self.report.noted += 1;
        }
        Ok(())
    }

    /// Makes one change. HTML for a dictionary of plain text is an error.
    pub fn apply(&mut self, c: &Change) -> Result<()> {
        let markdown = self.odix.meta.content == ContentType::Markdown;
        if let (ContentType::Text, Some((headword, _))) = (self.odix.meta.content, c.html()) {
            bail!("the patch has HTML for {headword:?}, but the dictionary's entries are plain text, which would show the tags; nothing written. Use a patch in MDict source text (.txt) instead");
        }
        // Markdown entries are stored as they are, while the converter tidies HTML.
        let stored = |html: &str| if markdown { crate::links::rewrite(html.trim()).into_owned() } else { html.to_owned() };
        match c {
            Change::Replace { headword, html, index, base_hash } => {
                if let Some(t) = self.targets("replace", headword, *index, base_hash.as_deref())? {
                    if self.misread("replace", headword, html) {
                        return Ok(());
                    }
                    for i in t {
                        let r = &mut self.recs[i];
                        r.body = Body::Text(stored(html));
                        r.before.clear();
                        r.after.clear();
                        self.report.replaced += 1;
                    }
                }
            }
            Change::Add { headword, html } => {
                if !self.misread("add", headword, html) {
                    self.push(headword.clone(), Body::Text(stored(html)));
                    self.report.added += 1;
                }
            }
            Change::Delete { headword, index, base_hash } => {
                if let Some(t) = self.targets("delete", headword, *index, base_hash.as_deref())? {
                    for i in t {
                        self.recs[i].live = false;
                        self.report.deleted += 1;
                        // Links to this entry alone go with it, not over to its homographs.
                        for l in self.only_links.remove(&i).unwrap_or_default() {
                            if std::mem::replace(&mut self.recs[l].live, false) {
                                self.report.redirects_removed += 1;
                            }
                        }
                    }
                    if index.is_none() {
                        for i in self.find(headword, true) {
                            self.recs[i].live = false;
                            self.report.redirects_removed += 1;
                        }
                    }
                }
            }
            Change::NoteBefore { headword, html, index, base_hash } | Change::NoteAfter { headword, html, index, base_hash } => {
                let before = matches!(c, Change::NoteBefore { .. });
                if let Some(t) = self.targets("note", headword, *index, base_hash.as_deref())? {
                    if self.misread("note", headword, html) {
                        return Ok(());
                    }
                    if markdown {
                        return self.note_markdown(headword, t, &stored(html), before);
                    }
                    for i in t {
                        let r = &mut self.recs[i];
                        if before {
                            r.before = format!("{html}{}", r.before);
                        } else {
                            r.after.push_str(html);
                        }
                        self.report.noted += 1;
                    }
                }
            }
            Change::Redirect { key, target, anchor } => {
                if let Some(a) = anchor {
                    check_anchor(a)?;
                }
                if self.find(target, false).is_empty() {
                    self.report.not_found.push(format!("redirect {key:?} → {target:?}"));
                } else {
                    // One that leads there already gets the place; a second one beside it wouldn't count.
                    let same: Vec<usize> = self.by_key.get(key).into_iter().flatten().copied().filter(|&i| self.recs[i].live && matches!(&self.recs[i].body, Body::Link(t, _) if t == target)).collect();
                    if anchor.is_some() && !same.is_empty() {
                        for i in same {
                            self.recs[i].body = Body::Link(target.clone(), anchor.clone());
                        }
                    } else {
                        self.push(key.clone(), Body::Link(target.clone(), anchor.clone()));
                    }
                    self.report.redirects_added += 1;
                }
            }
            Change::Unlink { key } => {
                let v = self.find(key, true);
                if v.is_empty() {
                    self.report.not_found.push(format!("unlink {key:?}"));
                }
                for i in v {
                    self.recs[i].live = false;
                    self.report.redirects_removed += 1;
                }
            }
        }
        Ok(())
    }

    /// A patch in MDict source text: each headword's entries and redirects replace the
    /// file's (or are added); a text of `@@@DELETE` removes the headword.
    pub fn apply_text(&mut self, path: &Path) -> Result<Vec<String>> {
        let src = TextSource::open(&[path.to_path_buf()], BTreeMap::new())?;
        // Group by headword, in the order headwords first appear.
        let mut order: Vec<&str> = Vec::new();
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for i in 0..src.len() {
            let k = src.key(i);
            groups.entry(k).or_insert_with(|| {
                order.push(k);
                Vec::new()
            });
            groups.get_mut(k).unwrap().push(i);
        }
        for k in order {
            let recs = &groups[k];
            let delete = recs.iter().any(|&i| src.body(i).trim() == "@@@DELETE");
            let old_entries = self.find(k, false);
            let old_links = self.find(k, true);
            if delete {
                if old_entries.is_empty() && old_links.is_empty() {
                    self.report.not_found.push(format!("delete {k:?}"));
                    continue;
                }
                self.report.deleted += old_entries.len();
                self.report.redirects_removed += old_links.len();
            } else {
                for &i in recs {
                    let body = src.body(i);
                    match body.trim_start().strip_prefix("@@@LINK=") {
                        Some(t) => {
                            self.push(k.to_owned(), Body::LinkText(t.lines().next().unwrap_or("").trim().to_owned()));
                            self.report.redirects_added += 1;
                        }
                        None => self.push(k.to_owned(), Body::Text(body.to_owned())),
                    }
                }
                let new_entries = recs.iter().filter(|&&i| !src.body(i).trim_start().starts_with("@@@LINK=")).count();
                let replaced = new_entries.min(old_entries.len());
                self.report.replaced += replaced;
                self.report.added += new_entries - replaced;
                self.report.deleted += old_entries.len() - replaced;
                self.report.redirects_removed += old_links.len();
            }
            for i in old_entries.into_iter().chain(old_links) {
                self.recs[i].live = false;
            }
        }
        Ok(src.warnings)
    }

    /// A patch file: JSON Lines (`.jsonl`, `.json`) or MDict source text (anything else).
    /// Returns warnings about the file.
    pub fn apply_file(&mut self, path: &Path) -> Result<Vec<String>> {
        if !is_json_patch(path) {
            return self.apply_text(path);
        }
        read_changes(path)?.iter().try_for_each(|c| self.apply(c))?;
        Ok(Vec::new())
    }

    /// The records as a converter source, with the file's settings as its header.
    pub fn into_source(self) -> Result<(MergeSource<'a>, MergeReport)> {
        let meta = SourceMeta::from_odix(self.odix, false);
        // Found templates go back around the entries so the converter finds them again;
        // given templates stay as they are (see the merge options).
        let given = crate::templates::is_given(self.odix);
        let tm = if given { Templates::default() } else { self.odix.templates()?.clone() };
        let mut report = self.report;
        // Record numbers once the dead ones are left out. A link to one entry whose record was
        // replaced leads to its headword again.
        let mut number: Vec<Option<usize>> = vec![None; self.recs.len()];
        for (n, (i, _)) in self.recs.iter().enumerate().filter(|(_, r)| r.live).enumerate() {
            number[i] = Some(n);
        }
        let mut recs: Vec<Rec> = self.recs.into_iter().filter(|r| r.live).collect();
        for r in &mut recs {
            r.only = r.only.and_then(|i| number[i]);
        }
        report.entries_after = recs.iter().filter(|r| !r.body.is_link()).count();
        Ok((MergeSource { odix: self.odix, recs, header: meta.to_header(), given, tm, markdown: self.odix.meta.content == ContentType::Markdown, name: "merge".into() }, report))
    }
}

/// The merged records, read by the converter.
pub struct MergeSource<'a> {
    odix: &'a Odix,
    recs: Vec<Rec>,
    header: BTreeMap<String, String>,
    /// The file has given templates.
    given: bool,
    tm: Templates,
    /// Notes are blocks of their own.
    markdown: bool,
    name: String,
}

impl Source for MergeSource<'_> {
    fn len(&self) -> usize {
        self.recs.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.recs[i].key
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.header
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> Result<()>) -> Result<()> {
        for (i, r) in self.recs.iter().enumerate() {
            if let Some(n) = r.only {
                f(i, match &r.body {
                    Body::Link(_, Some(a)) => Record::Anchored(Link::Record(n), a.clone()),
                    _ => Record::Alias(n),
                })?;
                continue;
            }
            let gap = |note: &str| if self.markdown && !note.is_empty() { "\n\n" } else { "" };
            let text = match &r.body {
                Body::Link(t, anchor) => {
                    let to = t.trim().to_owned();
                    f(i, match anchor {
                        Some(a) => Record::Anchored(Link::Headword(to), a.clone()),
                        None => Record::Redirect(to),
                    })?;
                    continue;
                }
                // Stored text again: preparing it a second time would drop a space at its end that
                // stood before a shared footer, and with it change the entry's hash.
                Body::Base(id) if self.given && r.before.is_empty() && r.after.is_empty() => {
                    f(i, Record::Finished(String::from_utf8_lossy(&self.odix.entry_raw(*id)?).into_owned()))?;
                    continue;
                }
                // The page head goes back in front, so the converter finds it again; notes
                // go after it, so they don't hide it.
                Body::Base(id) => {
                    let raw = String::from_utf8_lossy(&self.odix.entry_raw(*id)?).into_owned();
                    format!("{}{}{}{}{raw}{}{}{}", self.tm.page_head, r.before, gap(&r.before), self.tm.entry_header, self.tm.entry_footer, gap(&r.after), r.after)
                }
                Body::Text(t) => format!("{}{}{t}{}{}", r.before, gap(&r.before), gap(&r.after), r.after),
                Body::LinkText(t) => format!("@@@LINK={t}"),
            };
            f(i, Record::MDict(text))?;
        }
        Ok(())
    }
    fn file_name(&self) -> String {
        self.name.clone()
    }
}

/// How many merges META `source.merges` remembers.
pub const MAX_MERGES: usize = 50;

#[derive(Clone, Debug)]
pub struct MergeOptions {
    /// Build settings; the key rules, content type and full-text index follow the file.
    pub convert: Options,
    /// Write here instead of replacing the file.
    pub out: Option<PathBuf>,
    /// Keep the replaced file as `<name>.odix.bak` (and `<name>.res.zip.bak` when the ZIP is rewritten).
    pub backup: bool,
    /// Apply changes that are conflicts: whose `base_hash` doesn't match, or whose HTML would show as
    /// something else. HTML for a dictionary of plain text is refused all the same.
    pub force: bool,
    /// Only report what would change.
    pub dry_run: bool,
    /// Fail, writing nothing, when a change is not found or conflicts.
    pub strict: bool,
    /// Resource sources added to the resource ZIP (they win over files already in it).
    pub resources_add: Vec<PathBuf>,
}

impl Default for MergeOptions {
    fn default() -> Self {
        MergeOptions { convert: Options::default(), out: None, backup: true, force: false, dry_run: false, strict: false, resources_add: Vec::new() }
    }
}

/// The resource ZIPs `odix` at `path` uses: those META lists, or `<name>.res.zip` (or the older
/// `<name>.zip`) beside it.
pub fn resource_zips(path: &Path, odix: &Odix) -> Vec<PathBuf> {
    if odix.meta.resources.is_empty() {
        return crate::resources::default_res_zip(path).into_iter().collect();
    }
    odix.meta.resources.iter().map(|r| path.with_file_name(r)).filter(|p| p.is_file()).collect()
}

fn replace_file(new: &Path, target: &Path, backup: bool) -> Result<Option<PathBuf>> {
    let mut bak = None;
    if target.exists() {
        if backup {
            let b = PathBuf::from(format!("{}.bak", target.display()));
            if b.exists() {
                std::fs::remove_file(&b)?;
            }
            std::fs::rename(target, &b).with_context(|| format!("moving {} aside", target.display()))?;
            bak = Some(b);
        } else {
            std::fs::remove_file(target).with_context(|| format!("removing {}", target.display()))?;
        }
    }
    std::fs::rename(new, target).with_context(|| format!("moving the merged file to {}", target.display()))?;
    Ok(bak)
}

/// Applies `patches` to the ODIX file `base` and rebuilds it (see the module notes).
/// Nothing is written when the check of the result fails, or in `strict` mode when a
/// change is not found or conflicts.
pub fn merge(base: &Path, patches: &[PathBuf], opts: &MergeOptions, warn: &mut dyn FnMut(&str)) -> Result<MergeReport> {
    merge_with(base, patches, opts, warn, &NoJob)
}

/// [`merge`], reporting to `job`. A cancelled merge replaces nothing.
pub fn merge_with(base: &Path, patches: &[PathBuf], opts: &MergeOptions, warn: &mut dyn FnMut(&str), job: &dyn Job) -> Result<MergeReport> {
    job::begin(job, Phase::Read)?;
    let start = std::time::Instant::now();
    let target = opts.out.clone().unwrap_or_else(|| base.to_path_buf());
    let stem = target.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let work = dir.join(format!(".odix-merge-{stem}"));

    let built = {
        let odix = Odix::open(base).with_context(|| format!("opening {}", base.display()))?;
        let mut model = Model::load(&odix)?;
        model.force = opts.force;
        for p in patches {
            for w in model.apply_file(p)? {
                warn(&format!("{}: {w}", p.display()));
            }
        }
        if opts.strict && (!model.report.not_found.is_empty() || !model.report.conflicts.is_empty()) {
            bail!("{} changes not found and {} conflicts; nothing written (--strict)", model.report.not_found.len(), model.report.conflicts.len());
        }
        let (src, mut report) = model.into_source()?;
        if opts.dry_run {
            report.seconds = start.elapsed().as_secs_f64();
            return Ok(report);
        }
        if report.entries_after == 0 {
            bail!("every entry would be removed; nothing written");
        }

        let meta = SourceMeta::from_odix(&odix, false);
        let mut o = opts.convert.clone();
        if crate::templates::is_given(&odix) {
            o.given_templates = Some(odix.templates()?.clone());
        }
        o.casefold = meta.casefold;
        o.strip_marks = meta.strip_marks;
        o.strip_chars = meta.strip_chars.clone();
        o.settings.fts = o.settings.fts && meta.fts;
        o.languages = meta.languages.clone();
        o.author = meta.author.clone();
        o.licence = meta.licence.clone();
        o.custom = meta.custom;
        o.user_data = odix.user_section().map(|s| s.to_vec());
        o.uuid = Some(odix.header.uuid);
        // Where the dictionary came from and when it was made stay; the merge is dated and
        // noted in source.merges (the last MAX_MERGES).
        let now = crate::now_iso8601();
        if !odix.meta.created.is_empty() {
            o.created = Some(odix.meta.created.clone());
        }
        o.modified = Some(now.clone());
        let mut source = match odix.meta.source.clone() {
            Some(serde_json::Value::Object(m)) => m,
            Some(other) => serde_json::Map::from_iter([("original".to_owned(), other)]),
            None => serde_json::Map::new(),
        };
        let mut merges = match source.remove("merges") {
            Some(serde_json::Value::Array(a)) => a,
            _ => Vec::new(),
        };
        merges.push(serde_json::json!({
            "at": now,
            "tool": format!("odix {}", env!("CARGO_PKG_VERSION")),
            "patches": patches.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect::<Vec<_>>(),
            "replaced": report.replaced, "added": report.added, "deleted": report.deleted, "notes": report.noted,
            "redirects_added": report.redirects_added, "redirects_removed": report.redirects_removed,
        }));
        if merges.len() > MAX_MERGES {
            merges.drain(..merges.len() - MAX_MERGES);
        }
        source.insert("merges".into(), serde_json::Value::Array(merges));
        o.source_note = Some(serde_json::Value::Object(source));
        o.expand_compact = false;

        let zips = resource_zips(base, &odix);
        // The existing ZIPs can stay as they are only when the result keeps the file's place and name.
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let same_place = opts.out.is_none() || canon(&target.with_extension("")) == canon(&base.with_extension(""))
            || (canon(&dir) == canon(base.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))) && stem == base.file_stem().unwrap_or_default().to_string_lossy());
        let plan = if !opts.resources_add.is_empty() || (!same_place && !zips.is_empty()) {
            let mut v = opts.resources_add.clone();
            v.extend(zips.iter().cloned());
            ResourcePlan::Sources(v)
        } else {
            ResourcePlan::Keep(zips.iter().map(|z| z.file_name().unwrap().to_string_lossy().into_owned()).collect())
        };

        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work)?;
        let r = convert_source_with(&src, &stem, &plan, &work, &o, job);
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&work);
                return Err(e);
            }
        };
        if let Some(v) = &r.verify {
            if v.lookup_failures + v.body_mismatches + v.redirect_failures > 0 {
                let _ = std::fs::remove_dir_all(&work);
                bail!("the merged file failed its check ({} lookup failures, {} body mismatches, {} redirect failures); nothing replaced: {:?}", v.lookup_failures, v.body_mismatches, v.redirect_failures, v.examples);
            }
        }
        report.build = Some(r);
        report
        // The base file is closed here, so it can be moved on every system.
    };
    let mut report = built;
    let r = report.build.as_ref().unwrap();
    let new_odix = r.odix_path.clone();
    let new_zip = r.zip_path.clone();
    report.backup_path = replace_file(&new_odix, &target, opts.backup && target.exists())?;
    report.odix_path = Some(target.clone());
    if let Some(z) = new_zip {
        let zt = dir.join(z.file_name().unwrap());
        replace_file(&z, &zt, opts.backup)?;
        report.zip_path = Some(zt);
    }
    let _ = std::fs::remove_dir_all(&work);
    report.seconds = start.elapsed().as_secs_f64();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_parse() {
        let c: Change = serde_json::from_str(r#"{"op":"replace","headword":"a","html":"<b>a</b>","base_hash":"00ff"}"#).unwrap();
        assert_eq!(c, Change::Replace { headword: "a".into(), html: "<b>a</b>".into(), index: None, base_hash: Some("00ff".into()) });
        let c: Change = serde_json::from_str(r#"{"op":"hide","headword":"a","index":1}"#).unwrap();
        assert_eq!(c, Change::Delete { headword: "a".into(), index: Some(1), base_hash: None });
        let c: Change = serde_json::from_str(r#"{"op":"note-after","headword":"a","html":"x"}"#).unwrap();
        assert!(matches!(c, Change::NoteAfter { .. }));
        assert!(serde_json::from_str::<Change>(r#"{"op":"rename","headword":"a"}"#).is_err());
    }
}
