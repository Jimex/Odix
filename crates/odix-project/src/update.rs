//! Importing into a project that already has entries: a newer version of its source, another
//! dictionary, or edits made in the project's own dictionary. [`look`] helps to say which it is,
//! [`compare`] says what is different and changes nothing, and [`Project::update`] makes the changes
//! chosen, as one step that can be undone.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use odix_core::render::{has_marker, Templates};
use odix_core::{ContentType, NormProfile, Odix};
use odix_tools::anchors::Anchors;
use odix_tools::convert::{self, head_tags, page_head_keys, prepare, resolve_links, HeadTags, Link, Options, Prepared, Report, Source};
use odix_tools::job::{check, Job, Meter, Phase};
use odix_tools::{links, TempFile};
use rayon::prelude::*;
use uuid::Uuid;

use crate::build::rename_patiently;
use crate::db::{line_of, newest_of, Compared, ComparedRedirect, Cut, EntryStatus, Import, ImportFile, ImportInfo, Importing, Move, Ready, Target};
use crate::error::{At, Error, Result};
use crate::import::{cut_of, first_of, laid_out, open_source, stem, Kind, Opened, LINK_ANCHORS};
use crate::manifest::{as_file_name, Resource, ResourceKind};
use crate::layout;
use crate::media::free_name;
use crate::project::Project;
use crate::shared::Cut as SharedCut;
use crate::snapshot;
use crate::text::BodyRules;
use crate::toc;

mod media;
mod patch;

pub use media::Media;

/// Texts held at a time, as they are in the temporary file, and the most records at a time.
const BATCH_BYTES: u64 = 4 << 20;
const BATCH: usize = 10_000;

/// What the source is to the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    /// A newer version of what was imported before: of the import with this number, or of the one
    /// that made the project. If that had newer versions already, it follows the newest.
    Newer(Option<i64>),
    /// Another dictionary. The markup its entries share stays in them, unless `cut_markup`.
    Other { cut_markup: bool },
    /// The project's own dictionary with changes: a patch, or an `.odix` file that was built from
    /// the project. [`is_own`] says when it is this, which is never a choice.
    Own,
}

/// How a record of the source and an entry of the project stand to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Group {
    /// Both can't be right at once, or it isn't known who changed what.
    Conflict,
    ChangedInSource,
    /// No entry has this headword.
    New,
    /// A new record, beside entries it doesn't belong to.
    HeadwordExists,
    /// Only the author changed it.
    ChangedHere,
    /// The author deleted it, or left it out of an earlier import.
    DeletedHere,
    /// The source doesn't have it any more.
    Gone,
    Same,
}

impl Group {
    pub const ALL: [Group; 8] = [Group::Conflict, Group::ChangedInSource, Group::New, Group::HeadwordExists, Group::ChangedHere, Group::DeletedHere, Group::Gone, Group::Same];
}

/// Why something is a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    BothChanged,
    /// What was imported can't be compared with the present texts, because the content type was changed.
    BaseUnknown,
    /// A file built from this project, or a patch that doesn't say what it was made on, can't tell
    /// who changed it.
    NoBase,
    /// The headword has another number of entries than before, so this may be the wrong pair.
    Unsure,
    /// The text lacks the header or footer that the project puts around every entry.
    Markup,
    /// It holds something the project's compact HTML would read as a style marker.
    Marker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Choice {
    /// Leaves the project as it is: a new record is left out, and a deleted entry stays deleted.
    Keep,
    /// Takes what the source has: its text for an entry, also one that was deleted, or a new record.
    Take,
    /// Adds the source's text as another entry of the headword.
    Beside,
    /// Deletes what the source doesn't have any more, or a patch deletes.
    Delete,
}

/// A record of the source, an entry of the project, or both.
#[derive(Clone, Debug)]
pub struct Item {
    pub group: Group,
    pub reason: Option<Reason>,
    /// What is done with it: preselected, and changed with [`Comparison::choose`].
    choice: Choice,
    record: Option<u32>,
    entry: Option<u32>,
}

impl Item {
    pub fn choice(&self) -> Choice {
        self.choice
    }

    /// Whether this can be chosen here.
    pub fn allows(&self, c: Choice) -> bool {
        match (c, self.group) {
            (Choice::Keep, _) => true,
            (_, Group::Same) => false,
            (Choice::Delete, _) => self.record.is_none(),
            (Choice::Take, _) => self.record.is_some(),
            (Choice::Beside, _) => self.record.is_some() && self.entry.is_some(),
        }
    }
}

/// A word a redirect leads to, and the place there.
type Lead = (String, Option<String>);
type LeadRef<'a> = (&'a str, Option<&'a str>);

fn with_anchor(word: &str, anchor: Option<&str>) -> String {
    anchor.map_or_else(|| word.to_owned(), |a| format!("{word}#{a}"))
}

/// A redirect that the project doesn't have like this.
#[derive(Clone, Debug)]
pub struct RedirectItem {
    pub key: String,
    pub target: String,
    /// The place in the entry it leads to.
    pub anchor: Option<String>,
    /// New, deleted here, a conflict, or gone when a patch deletes it with its headword. Changed in
    /// the source: a patch leads it to another place in the same entry, or the project has it from a
    /// time when `word#anchor` was taken for a word.
    pub group: Group,
    /// Keep, take or beside; keep or delete where it `deletes`.
    pub choice: Choice,
    /// A patch takes this redirect away.
    pub deletes: bool,
    /// The project's redirect with this key that taking the source's changes.
    mine: Option<usize>,
    /// That one leads to this target already, and only the place is another.
    same_target: bool,
}

impl RedirectItem {
    /// What it leads to, with the place as in `@@@LINK=` text.
    pub fn leads_to(&self) -> String {
        with_anchor(&self.target, self.anchor.as_deref())
    }

    /// Whether this can be chosen here.
    pub fn allows(&self, c: Choice) -> bool {
        match c {
            Choice::Keep => true,
            Choice::Take => !self.deletes,
            Choice::Beside => !self.deletes && self.mine.is_some(),
            Choice::Delete => self.deletes,
        }
    }
}

/// What importing a source would change, and what is chosen for each difference. It keeps the
/// source's texts in a temporary file in the project's `.work/`.
pub struct Comparison {
    /// In the order of the source, with the entries of one headword together; those the source
    /// doesn't have come last.
    items: Vec<Item>,
    pub redirects: Vec<RedirectItem>,
    /// Redirects of the source that the project has.
    pub same_redirects: usize,
    /// Redirects of the project with keys that the source has nothing for, or has for another target
    /// as well. They stay, and aren't among `redirects`.
    pub other_redirects: usize,
    /// The import this source is a newer version of.
    pub follows: Option<i64>,
    /// The number of an import that read the same files.
    pub imported_before: Option<i64>,
    /// Styles and scripts another dictionary's entries need and the project's page head doesn't load.
    pub unloaded: Vec<String>,
    /// There are media that belong to the source. They are only imported after
    /// [`Comparison::compare_media`].
    pub has_media: bool,
    /// What those media would change, once they were compared.
    pub media: Option<Media>,
    /// Changes of a patch that nothing in the project fits to.
    pub not_found: Vec<String>,
    /// Things worth telling the author.
    pub warnings: Vec<String>,
    entries: Vec<Compared>,
    project_redirects: Vec<ComparedRedirect>,
    source: SourceTexts,
    /// Where each headword's items end in `items`, and whether the source has given up an entry that
    /// the author deleted, which has no item.
    words: Vec<(usize, bool)>,
    /// Records left out are remembered, so that the next version doesn't offer them again.
    remember: bool,
    /// Only a part of the dictionary was taken before.
    partial: bool,
    /// The source is the project's own dictionary.
    own: bool,
    files: Vec<PathBuf>,
    about: About,
    project: Uuid,
    body: BodyRules,
    /// The markup that was moved into the templates.
    moves: Vec<Move>,
}

/// What is noted about the import.
struct About {
    kind: &'static str,
    files: Vec<ImportFile>,
    note: serde_json::Value,
    noted: Cut,
    /// The source's compact styles, when its markers are kept.
    styles: Option<Styles>,
    /// The anchors of its redirects are left out.
    ignored_anchors: bool,
}

/// The source's records with the markup cut off.
struct SourceTexts {
    prepared: Prepared,
    keys: Vec<Box<str>>,
    cut: Cutter,
    /// By record, of the text as it would be stored.
    hashes: Vec<[u8; 8]>,
    /// The same for the text before the later moves of markup, for entries that were imported then:
    /// by the number of moves that are taken off already.
    earlier: Vec<(usize, Vec<[u8; 8]>)>,
}

/// What [`Project::update`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Updated {
    /// The number of the new import; `None` when there was nothing to change.
    pub number: Option<i64>,
    /// Entries added, also beside others.
    pub added: usize,
    /// Entries that have the source's text now.
    pub changed: usize,
    /// Deleted entries that are back, with the source's text.
    pub brought_back: usize,
    pub deleted: usize,
    pub redirects_added: usize,
    pub redirects_changed: usize,
    pub redirects_deleted: usize,
    /// Media files packed into a new ZIP in `packages/`.
    pub media: usize,
}

/// What a source may be to a project, before it is compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// It is the project's own dictionary with changes ([`Relation::Own`]); nothing has to be asked.
    pub own: bool,
    /// The imports it could be a newer version of: of each line of versions the newest one.
    pub imports: Vec<Import>,
    /// The one of them that its name or title suggests.
    pub newer: Option<i64>,
}

/// Says what a source may be, from its files' names and its title.
pub fn look(p: &Project, files: &[PathBuf]) -> Result<Look> {
    let (own, (first, kind)) = (is_own(p, files)?, first_of(files)?);
    let mut look = Look { own, imports: Vec::new(), newer: None };
    if own {
        return Ok(look);
    }
    // Versions often differ by a year or a number only.
    let plain = |name: &str| stem(Path::new(name)).to_lowercase().chars().filter(|c| c.is_alphabetic()).collect::<String>();
    let (all, name) = (p.db().imports()?, plain(&first.file_name().unwrap_or_default().to_string_lossy()));
    look.imports = all.iter().filter(|i| !i.own && newest_of(&all, i.number) == Some(i.number)).cloned().collect();
    let has_name = |i: &Import| line_of(&all, i.number).iter().any(|n| all.iter().any(|i| i.number == *n && i.files.iter().any(|f| plain(f) == name)));
    look.newer = look.imports.iter().rev().find(|i| !name.is_empty() && has_name(i)).map(|i| i.number);
    if look.newer.is_none() {
        let title = match kind {
            Kind::Odix => Odix::open(first).map_err(anyhow::Error::from)?.meta.title.clone(),
            Kind::Mdx => convert::MdxSource::open(first)?.header().get("Title").cloned().unwrap_or_default(),
            Kind::Text | Kind::Patch => String::new(),
        };
        if !title.trim().is_empty() && title.trim() == p.manifest().dictionary.title.trim() {
            look.newer = p.db().made_by()?.and_then(|n| newest_of(&all, n));
        }
    }
    Ok(look)
}

/// What is taken off an entry of the source.
#[derive(Clone, Default)]
struct Cutter {
    header: String,
    footer: String,
    /// The source's entries come without this header and footer already.
    bare: bool,
    /// Put around every text first, for a source whose entries come without their shared markup.
    around: Option<(String, String)>,
    /// Head tags to take off; `None`: all.
    tags: Option<Arc<HashSet<String>>>,
    /// Then the text is laid out, as that of the import before was.
    format: bool,
    /// The markup that was moved into the templates, which goes after all this: from the move with
    /// this number on.
    moves: Arc<Vec<SharedCut>>,
    from: usize,
}

impl Cutter {
    /// The text, and whether it lacks something that the templates have around every entry.
    fn cut(&self, body: String, tags: &HeadTags) -> (String, bool) {
        self.cut_in_steps(body, tags, &mut |_, _| ())
    }

    /// The same; `f` gets the text before each move, with the move's number.
    fn cut_in_steps(&self, body: String, tags: &HeadTags, f: &mut dyn FnMut(usize, &str)) -> (String, bool) {
        let (mut text, mut lacks) = self.cut_import(body, tags);
        if self.format {
            text = layout::format(&text);
        }
        for (n, cut) in self.moves.iter().enumerate().skip(self.from) {
            f(n, &text);
            let (less, l) = cut.take_from(&text);
            text = less.unwrap_or(text);
            lacks |= l;
        }
        (text, lacks)
    }

    /// The text as an import stores it, without the moves and before it is laid out.
    fn cut_import(&self, body: String, tags: &HeadTags) -> (String, bool) {
        let mut kept = String::new();
        let mut taken = false;
        for (key, at) in &tags.tags {
            if self.tags.as_ref().is_none_or(|t| t.contains(key)) {
                taken = true;
            } else {
                kept.push_str(&body[at.clone()]);
            }
        }
        if !taken {
            kept = body[..tags.end].to_owned();
        }
        let rest = &body[tags.end..];
        if self.bare {
            return (kept + rest, false);
        }
        let whole = self.around.as_ref().map(|(header, footer)| format!("{header}{rest}{footer}"));
        let rest = whole.as_deref().unwrap_or(rest);
        // Found one after the other: they may not overlap in a short text.
        let inner = rest.strip_prefix(self.header.as_str()).and_then(|r| r.strip_suffix(self.footer.as_str()));
        (kept + inner.unwrap_or(rest), inner.is_none())
    }
}

/// Whether a source is the project's own dictionary: a patch, or an `.odix` file with its UUID. It is
/// then compared as [`Relation::Own`], and only then.
pub fn is_own(p: &Project, files: &[PathBuf]) -> Result<bool> {
    let (first, kind) = first_of(files)?;
    Ok(match kind {
        Kind::Patch => true,
        Kind::Odix => Odix::open(first).map_err(|e| Error::Invalid(format!("{}: {e}", first.display())))?.header.uuid == *p.manifest().dictionary.uuid.as_bytes(),
        Kind::Mdx | Kind::Text => false,
    })
}

/// Compares a source with a project. Settings and templates of the source aren't looked at, and its
/// media only by [`Comparison::compare_media`]. The project may be open for reading only.
pub fn compare(p: &Project, files: &[PathBuf], relation: Relation, job: &dyn Job) -> Result<Comparison> {
    let own = is_own(p, files)?;
    if own != (relation == Relation::Own) {
        let name = files[0].display();
        return Err(Error::Invalid(if own { format!("{name} holds changes to this project's own dictionary, so it is neither a newer version nor another dictionary") } else { format!("{name} isn't this project's own dictionary; say whether it is a newer version of an import or another dictionary") }));
    }
    if first_of(files)?.1 == Kind::Patch {
        return patch::compare(p, files, job);
    }
    let (db, d) = (p.db(), &p.manifest().dictionary);
    let imports = db.imports()?;
    let follows = match relation {
        Relation::Newer(n) => Some(followed(&imports, n, db.made_by()?)?),
        Relation::Other { .. } | Relation::Own => None,
    };
    let partial = follows.is_some_and(|f| imports.iter().any(|i| i.number == f && i.partial));

    let opened = open_source(files, job)?;
    let (content, styles) = opened.content();
    let Opened { src, kind, files: hashed, given, mut warnings, single, minified, json, .. } = opened;
    let imported_before = db.import_of(&hashed)?;
    // The author may have changed the project's styles since; the markers still mean the same.
    let as_imported = follows.map(|f| db.import_styles(f)).transpose()?.flatten();
    let known = same_styles(&styles, &d.compact_styles) || as_imported.is_some_and(|s| same_styles(&styles, &s));
    let expand_compact = content == ContentType::HtmlCompact && !own && !(d.content == ContentType::HtmlCompact && known);
    let lacking: Vec<&str> = styles.keys().filter(|n| !d.compact_styles.contains_key(*n)).map(String::as_str).collect();
    if content == ContentType::HtmlCompact && !own && !expand_compact && !lacking.is_empty() {
        warnings.push(format!("the project has no compact style {}, which the source has, so new or changed entries that use it lose its formatting", lacking.join(", ")));
    }
    if expand_compact && d.content == ContentType::HtmlCompact && follows.is_some() {
        warnings.push("the source has other compact styles than the project, so its markers are expanded and most entries look changed; to avoid that, change the project's styles first and compare again".into());
    }
    let is_html = |c| matches!(c, ContentType::Html | ContentType::HtmlCompact);
    if content != d.content && !(is_html(content) && is_html(d.content)) {
        return Err(Error::Invalid(format!("the source holds {}, but the project's entries are {}; for source text, <name>.meta.json beside it says what it holds", content_name(content), content_name(d.content))));
    }

    let format = match follows.map(|f| db.import_layout(f)).transpose()?.flatten() {
        Some(l) if l == layout::LAYOUT => true,
        Some(l) => {
            warnings.push(format!("the entries were laid out by rules this version doesn't know ({l}), so most look changed"));
            false
        }
        None => false,
    };
    // A build says that it was minified, but one by other rules can't be told from edits.
    let minified = own && layout::applies_to(d.content) && minified.is_some_and(|l| l == layout::LAYOUT);
    if single > 0 && !own {
        warnings.push(format!("{single} redirects lead to only one of several entries with the same headword in the source; here they lead to all of them"));
    }
    if let (Some((meta, views)), false) = (&json, own) {
        // Nothing of them is taken over, but the new entries may need it.
        if d.json_meta() != Some(meta) || (!views.0.is_empty() && *views != p.views()?) {
            warnings.push("the source has other views, or other lists of what its fields mean, than the project; these stay as they are, so look whether the new entries still fit them".into());
        }
    }
    let was_given = given.is_some();
    // As in the import this follows.
    let ignored = follows.map(|f| db.import_ignored_anchors(f)).transpose()?.unwrap_or(false);
    let o = Options { expand_compact, given_templates: given, json, link_anchors: !ignored, casefold: d.casefold, strip_marks: d.strip_marks, strip_chars: d.strip_chars.clone(), ..Default::default() };
    let prepared = prepare(&*src, &o, &temporary_file(p.folder())?, &mut Report::default(), job)?;
    if let Some(i) = prepared.links.iter().position(|l| matches!(l, Some(Link::Record(_)))) {
        return Err(Error::Invalid(format!("{:?} is an alias, which can't be imported", src.key(i))));
    }
    let keys: Vec<Box<str>> = (0..src.len()).map(|i| src.key(i).into()).collect();
    if let Some(t) = if follows.is_some() && db.toc_counts()?.0 == 0 { toc::of_source(&files[0], first_of(files)?.1).ok().flatten() } else { None } {
        if !t.trees.is_empty() {
            warnings.push("the source has contents trees and the project has none; an update leaves them out, but they can be imported on their own (`odix-cli project toc --set`)".into());
        }
    }
    let note = convert::source_note(&*src, prepared.links.iter().flatten().count());
    // Source text is in memory; from here on only the temporary file is needed.
    drop(src);

    let line = follows.map_or(Vec::new(), |f| line_of(&imports, f));
    let (entries, project_redirects, moves) = db.compared(&line, job)?;
    let templates = links_rewritten(&p.templates()?);
    let loaded = page_head_keys(&templates.page_head);
    let source = SourceTexts { hashes: Vec::new(), earlier: Vec::new(), cut: Cutter::default(), prepared, keys };
    let mut c = Comparison::new(p, files, (entries, project_redirects, moves), source, About { kind, files: hashed, note, noted: Cut::default(), styles: None, ignored_anchors: false });
    (c.follows, c.imported_before, c.warnings, c.own) = (follows, imported_before, warnings, own);
    c.about.ignored_anchors = ignored;
    (c.remember, c.partial) = (follows.is_some() && !partial, partial);
    c.has_media = !own && media::has_any(files)?;
    c.about.styles = (content == ContentType::HtmlCompact && !own && !expand_compact).then_some(styles);

    let words = Words::new(&c.source, &c.entries, own);
    let theirs = &c.source.prepared.templates;
    let (header, footer) = (theirs.entry_header.clone(), theirs.entry_footer.clone());
    let cuts = moved_cuts(&c.moves);
    let mut candidates = match relation {
        // Nothing is ever cut off of JSON, and nothing put around it.
        _ if content == ContentType::Json => vec![Cutter { bare: true, tags: Some(Arc::default()), ..Default::default() }],
        Relation::Newer(_) => cutters(db.import_cut(follows.expect("it is newer"))?, &templates, theirs, was_given, &loaded),
        Relation::Other { cut_markup: true } => vec![Cutter { header, footer, bare: was_given, ..Default::default() }],
        Relation::Other { .. } => vec![Cutter { around: was_given.then_some((header, footer)), ..Default::default() }],
        // The file may have been built before some of the moves; it doesn't say when.
        Relation::Own => (0..=cuts.len()).rev().map(|from| Cutter { header: header.clone(), footer: footer.clone(), bare: true, tags: Some(Arc::default()), moves: cuts.clone(), from, ..Default::default() }).collect(),
    };
    if follows.is_some() && content != ContentType::Json {
        // The markup is taken off as it was in the project: by the first import, then by each move.
        let from = line.last().map_or(Ok(0), |first| db.moves_before(*first, &c.moves))?;
        candidates.iter_mut().for_each(|c| (c.moves, c.from, c.format) = (cuts.clone(), from, format));
    }
    if minified {
        hash_minified(p, &mut c.entries, job)?;
    }
    let facts = c.source.read(candidates, &words, &c.entries, &c.body, d.content == ContentType::HtmlCompact && c.source.prepared.content == ContentType::Html, job)?;
    c.pair(&words, &facts);
    c.compare_redirects(&d.key_rules(), job)?;
    c.about.noted = Cut { header: c.source.cut.header.clone(), footer: c.source.cut.footer.clone(), head_tags: Vec::new() };

    let known: HashSet<&String> = loaded.iter().collect();
    if own {
        // Its markup is the project's.
    } else if follows.is_some() {
        let mut tags: Vec<String> = c.source.cut.tags.iter().flat_map(|t| t.iter().cloned()).collect();
        if was_given {
            // They were never in the entries, but the next version may have them there.
            let more: Vec<String> = page_head_keys(&c.source.prepared.templates.page_head).into_iter().filter(|t| !tags.contains(t)).collect();
            c.unloaded = more.iter().filter(|t| !known.contains(t)).cloned().collect();
            tags.extend(more);
        }
        tags.sort_unstable();
        tags.dedup();
        c.about.noted.head_tags = tags;
        // Only where this version brought them.
        let mut stay = BTreeMap::new();
        for i in c.items.iter().filter(|i| matches!(i.group, Group::ChangedInSource | Group::New | Group::HeadwordExists | Group::Conflict)) {
            if let Some(tag) = i.record.and_then(|r| facts.of[r as usize].tag) {
                *stay.entry(&facts.tags[tag as usize]).or_insert(0) += 1;
            }
        }
        for (tag, n) in stay {
            c.warnings.push(format!("{n} new or changed entries start with a style or script tag that the project's page head doesn't have, so it stays in them: {tag}"));
        }
        let gone = c.count(Group::Gone);
        let before = c.entries.iter().filter(|e| !e.deleted && e.origin.is_some()).count();
        if gone * 2 > before {
            c.warnings.push(format!("{gone} of {before} entries imported before aren't in this source, so it looks like only a part of the dictionary"));
        }
    } else {
        let mut seen = HashSet::new();
        // JSON gets its HTML from the project's views, which need nothing of the source's.
        let theirs = if content == ContentType::Json { Vec::new() } else { page_head_keys(&c.source.prepared.templates.page_head) };
        c.unloaded = theirs.into_iter().chain(facts.tags).filter(|t| !known.contains(t) && seen.insert(t.clone())).collect();
        c.about.noted.head_tags = c.unloaded.clone();
        c.about.noted.head_tags.extend(loaded.iter().filter(|t| !seen.contains(*t)).cloned());
    }
    Ok(c)
}

/// Computes the hashes the entries have in a file built with [`crate::build::BuildOptions::minify`].
fn hash_minified(p: &Project, entries: &mut [Compared], job: &dyn Job) -> Result<()> {
    let changed = || Error::Invalid("the project was changed while it was compared; compare again".into());
    let mut live = entries.iter_mut().filter(|e| !e.deleted);
    p.db().for_each_built_text(&mut |_, text| {
        check(job)?;
        let e = live.next().ok_or_else(changed)?;
        if p.db().rules().hash(&text) != e.hash {
            return Err(changed().into());
        }
        e.in_file = p.db().rules().hash(&layout::minify(&text));
        Ok(())
    })?;
    if live.next().is_some() { Err(changed()) } else { Ok(()) }
}

/// What the moves took out, for texts of a source.
fn moved_cuts(moves: &[Move]) -> Arc<Vec<SharedCut>> {
    Arc::new(moves.iter().map(|m| m.cut.clone().with_links_rewritten()).collect())
}

/// The import a newer version follows.
fn followed(imports: &[Import], n: Option<i64>, made_by: Option<i64>) -> Result<i64> {
    let n = n.or(made_by).ok_or_else(|| Error::Invalid("the project wasn't made by an import; name the import this source is a newer version of, or say that it is another dictionary".into()))?;
    if imports.iter().any(|i| i.number == n && i.own) {
        return Err(Error::Invalid(format!("import {n} brought changes to this project's own dictionary, so nothing can be a newer version of it")));
    }
    newest_of(imports, n).ok_or_else(|| match imports.iter().any(|i| i.number == n) {
        true => Error::Invalid(format!("import {n} was undone")),
        false => Error::Invalid(format!("the project has no import {n}")),
    })
}

fn content_name(c: ContentType) -> &'static str {
    match c {
        ContentType::Html | ContentType::HtmlCompact => "HTML",
        ContentType::Markdown => "Markdown",
        ContentType::Text => "plain text",
        ContentType::Json => "JSON",
    }
}

type Styles = BTreeMap<String, [String; 2]>;

fn same_styles(a: &Styles, b: &Styles) -> bool {
    let same = |(x, y): (&String, &String)| links::rewrite(x) == links::rewrite(y);
    a.len() == b.len() && a.iter().all(|(n, x)| b.get(n).is_some_and(|y| x.iter().zip(y).all(same)))
}

fn links_rewritten(t: &Templates) -> Templates {
    odix_tools::templates::map(t, |x| links::rewrite(x).into_owned())
}

/// A new name in `.work/`, after removing files that a crash left there. One that another
/// comparison still uses keeps its content until that is dropped.
fn temporary_file(folder: &Path) -> Result<PathBuf> {
    let work = folder.join(".work");
    std::fs::create_dir_all(&work).at(&work)?;
    for f in std::fs::read_dir(&work).at(&work)? {
        let f = f.at(&work)?;
        if f.file_name().to_string_lossy().starts_with("compare-") {
            let _ = std::fs::remove_file(f.path());
        }
    }
    Ok(work.join(format!("compare-{}.tmp", Uuid::now_v7().simple())))
}

/// The ways to cut a newer version's entries that are tried; the first of several that fit equally
/// well is used.
fn cutters(noted: Option<Cut>, own: &Templates, theirs: &Templates, was_given: bool, loaded: &[String]) -> Vec<Cutter> {
    let noted_tags: HashSet<String> = noted.iter().flat_map(|n| n.head_tags.iter().cloned()).collect();
    let all: HashSet<String> = noted_tags.iter().chain(loaded).cloned().collect();
    let found = cut_of(theirs);
    let mut tags = vec![Arc::new(all)];
    // Entries whose tags stayed in them at the first import, though the page head has the same.
    for t in [noted_tags, HashSet::new()] {
        if !tags.iter().any(|x| **x == t) {
            tags.push(Arc::new(t));
        }
    }
    let mut around: Vec<(&str, &str)> = Vec::new();
    for m in [noted.as_ref().map(|n| (&n.header, &n.footer)), Some((&own.entry_header, &own.entry_footer)), Some((&found.header, &found.footer))].into_iter().flatten() {
        around.push((m.0, m.1));
    }
    around.push(("", ""));
    let mut seen = HashSet::new();
    around.retain(|a| seen.insert(*a));
    let cutter = |h: &str, f: &str, t: &Arc<HashSet<String>>| {
        // What comes without its markup needs it back for any other cut.
        let bare = was_given && (h, f) == (&found.header, &found.footer);
        let around = (was_given && !bare).then(|| (found.header.clone(), found.footer.clone()));
        Cutter { header: h.into(), footer: f.into(), bare, around, tags: Some(t.clone()), ..Default::default() }
    };
    around.iter().flat_map(|(h, f)| tags.iter().map(|t| cutter(h, f, t))).collect()
}

/// What the comparison needs to know about a record besides its hash.
#[derive(Clone, Copy, Default)]
struct Fact {
    /// It lacks the shared header or footer.
    lacks: bool,
    marker: bool,
    /// The first of its head tags that stay in the entry or, for another dictionary, are taken off.
    tag: Option<u32>,
}

struct Facts {
    /// By record.
    of: Vec<Fact>,
    /// The names of head tags.
    tags: Vec<String>,
}

/// The records and entries of each headword, in the order the source has them.
struct Words {
    /// Word and record, sorted. Redirects aren't in it.
    records: Vec<(u32, u32)>,
    /// Word and entry, likewise: an entry with an origin under the headword it had then, one
    /// without only when the source has its headword. All of them for the project's own dictionary.
    entries: Vec<(u32, u32)>,
    /// By word: whether a live entry has this headword now.
    live: Vec<bool>,
    /// The source is the project's own dictionary.
    own: bool,
}

impl Words {
    fn new(source: &SourceTexts, entries: &[Compared], own: bool) -> Words {
        let mut ids: HashMap<&str, u32> = HashMap::new();
        let mut records = Vec::new();
        for r in source.records() {
            let n = ids.len() as u32;
            records.push((*ids.entry(&source.keys[r as usize]).or_insert(n), r));
        }
        let mut of = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            let n = ids.len() as u32;
            match &e.origin {
                Some(o) => of.push((*ids.entry(&o.headword).or_insert(n), i as u32)),
                None if own => of.push((*ids.entry(&e.headword).or_insert(n), i as u32)),
                None if !e.deleted => of.extend(ids.get(e.headword.as_str()).map(|&w| (w, i as u32))),
                None => {}
            }
        }
        let mut live = vec![false; ids.len()];
        for w in entries.iter().filter(|e| !e.deleted).filter_map(|e| ids.get(e.headword.as_str())) {
            live[*w as usize] = true;
        }
        records.sort_unstable();
        of.sort_unstable();
        Words { records, entries: of, live, own }
    }

    fn of(v: &[(u32, u32)], word: u32) -> &[(u32, u32)] {
        let a = v.partition_point(|x| x.0 < word);
        &v[a..a + v[a..].partition_point(|x| x.0 == word)]
    }
}

impl SourceTexts {
    /// The records that are entries.
    fn records(&self) -> impl Iterator<Item = u32> + '_ {
        self.prepared.links.iter().enumerate().filter(|l| l.1.is_none()).map(|l| l.0 as u32)
    }

    fn text(&self, record: usize) -> Result<String> {
        let body = self.prepared.read_whole(record)?;
        if self.prepared.content == ContentType::Json {
            return Ok(laid_out(body));
        }
        let tags = self.head_tags(&body);
        Ok(self.cut.cut(body, &tags).0)
    }

    fn head_tags(&self, body: &str) -> HeadTags {
        if matches!(self.prepared.content, ContentType::Html | ContentType::HtmlCompact) { head_tags(body) } else { HeadTags::default() }
    }

    /// The hash of a record's text without what the first `stage` moves took, to be compared with one
    /// that was noted then.
    fn hash_at(&self, stage: usize, record: u32) -> [u8; 8] {
        self.earlier.iter().find(|e| e.0 == stage).map_or(&self.hashes, |e| &e.1)[record as usize]
    }

    /// Reads every text, decides how the shared markup is cut off and computes the hashes.
    fn read(&mut self, candidates: Vec<Cutter>, words: &Words, entries: &[Compared], body: &BodyRules, markers: bool, job: &dyn Job) -> Result<Facts> {
        let records: Vec<u32> = self.records().collect();
        let xxh = |t: &str| body.hash(t);
        // The text most entries should have, to find out how the markup was cut off before.
        let mut before: HashSet<(u32, usize, [u8; 8])> = HashSet::new();
        let last = candidates[0].moves.len();
        if candidates.len() > 1 {
            before.extend(words.entries.iter().filter_map(|&(w, e)| {
                let e = &entries[e as usize];
                let then = e.origin.as_ref().and_then(|o| Some((w, o.stage, o.hash?)));
                then.or((!e.deleted && (words.own || e.origin.is_some())).then_some((w, last, e.in_file)))
            }));
        }
        let mut word_of = vec![0u32; self.keys.len()];
        words.records.iter().for_each(|&(w, r)| word_of[r as usize] = w);

        let mut best = 0;
        if candidates.len() > 1 {
            // Some thousands from all over the source are enough to tell the candidates apart.
            let step = (records.len() / SAMPLE).max(1);
            let sample: Vec<u32> = records.iter().copied().step_by(step).filter(|&r| !Words::of(&words.entries, word_of[r as usize]).is_empty()).collect();
            let scores: Vec<AtomicU64> = candidates.iter().map(|_| AtomicU64::new(0)).collect();
            sample.par_iter().try_for_each(|&r| -> Result<()> {
                check(job)?;
                let text = self.prepared.read_whole(r as usize)?;
                let tags = self.head_tags(&text);
                for (c, n) in candidates.iter().zip(&scores) {
                    let (word, mut fits) = (word_of[r as usize], false);
                    let text = c.cut_in_steps(text.clone(), &tags, &mut |stage, t| fits = fits || before.contains(&(word, stage, xxh(t)))).0;
                    if fits || before.contains(&(word, last, xxh(&text))) {
                        n.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(())
            })?;
            let scores: Vec<u64> = scores.into_iter().map(AtomicU64::into_inner).collect();
            best = (0..scores.len()).rev().max_by_key(|&i| scores[i]).unwrap_or(0);
        }
        self.cut = candidates[best].clone();

        let mut facts = Facts { of: vec![Fact::default(); self.keys.len()], tags: Vec::new() };
        let mut tag_ids: HashMap<String, u32> = HashMap::new();
        self.hashes = vec![[0; 8]; self.keys.len()];
        let mut stages: Vec<usize> = entries.iter().filter_map(|e| e.origin.as_ref()).map(|o| o.stage).filter(|s| *s < last).collect();
        stages.sort_unstable();
        stages.dedup();
        self.earlier = stages.iter().map(|&s| (s, self.hashes.clone())).collect();
        let mut meter = Meter::new(job, Phase::Verify, Some(records.len() as u64))?;
        for batch in records.chunks(BATCH) {
            let read: Vec<ReadRecord> = batch
                .par_iter()
                .map(|&r| {
                    check(job)?;
                    let text = self.prepared.read_whole(r as usize)?;
                    let tags = self.head_tags(&text);
                    // Those that stay for a newer version, those that go for another dictionary.
                    let mut told: Vec<String> = tags.tags.iter().filter(|t| self.cut.tags.as_ref().is_none_or(|known| !known.contains(&t.0))).map(|t| t.0.clone()).collect();
                    let mut then = Vec::with_capacity(stages.len());
                    let (text, lacks) = self.cut.cut_in_steps(text, &tags, &mut |stage, t| {
                        if stages.contains(&stage) {
                            then.push(xxh(t));
                        }
                    });
                    if self.cut.from < last && !told.is_empty() {
                        // A move may have taken them after all.
                        let left = self.head_tags(&text).tags;
                        told.retain(|t| left.iter().any(|l| l.0 == *t));
                    }
                    Ok((xxh(&text), then, Fact { lacks, marker: markers && has_marker(&text), tag: None }, told))
                })
                .collect::<Result<_>>()?;
            for (&r, (hash, then, mut fact, told)) in batch.iter().zip(read) {
                self.earlier.iter_mut().zip(then).for_each(|(e, h)| e.1[r as usize] = h);
                for t in told.into_iter().rev() {
                    let id = *tag_ids.entry(t).or_insert_with_key(|t| {
                        facts.tags.push(t.clone());
                        facts.tags.len() as u32 - 1
                    });
                    fact.tag = Some(id);
                }
                self.hashes[r as usize] = hash;
                facts.of[r as usize] = fact;
            }
            meter.add(batch.len() as u64)?;
        }
        meter.finish();
        Ok(facts)
    }
}

/// A record's hash, the earlier ones, what else is known about it, and the head tags to tell of.
type ReadRecord = ([u8; 8], Vec<[u8; 8]>, Fact, Vec<String>);

/// Records looked at to decide how the shared markup is cut off.
const SAMPLE: usize = 20_000;

/// One of the texts an entry has or had, as its hash, and after how many moves of markup it had it;
/// `usize::MAX`: after all of them.
type HashOf<'a> = &'a dyn Fn(&u32) -> Option<(usize, [u8; 8])>;

/// A record and an entry that belong together, as far as there are both, and whether that is unsure.
type Pair = (Option<u32>, Option<u32>, bool);

/// Pairs records with entries of the same text, as `hash` gives it, and removes them from the lists.
fn pair_same(left: &mut Vec<u32>, source: &SourceTexts, ours: &mut Vec<u32>, hash: HashOf, out: &mut Vec<Pair>) {
    // With their places in the list, of which the first counts.
    type Places = VecDeque<(usize, u32)>;
    let mut by_hash: HashMap<(usize, [u8; 8]), Places> = HashMap::new();
    ours.iter().enumerate().filter_map(|(n, e)| Some((hash(e)?, (n, *e)))).for_each(|(h, e)| by_hash.entry(h).or_default().push_back(e));
    if by_hash.is_empty() || left.is_empty() {
        return;
    }
    let mut stages: Vec<usize> = by_hash.keys().map(|k| k.0).collect();
    stages.sort_unstable();
    stages.dedup();
    let mut found = HashSet::new();
    let mut first = |r: u32| {
        let key = stages.iter().map(|&s| (s, source.hash_at(s, r))).filter_map(|k| Some((by_hash.get(&k)?.front()?.0, k))).min()?.1;
        by_hash.get_mut(&key)?.pop_front()
    };
    left.retain(|&r| match first(r) {
        Some((_, e)) => {
            out.push((Some(r), Some(e), false));
            found.insert(e);
            false
        }
        None => true,
    });
    ours.retain(|e| !found.contains(e));
}

/// [`pairs`] for the project's own dictionary, where only the present texts and places are known.
fn own_pairs(records: &[u32], source: &SourceTexts, ours: &[u32], entries: &[Compared]) -> Vec<Pair> {
    let entry = |e: &u32| &entries[*e as usize];
    let (mut deleted, mut live): (Vec<u32>, Vec<u32>) = ours.iter().partition(|e| entry(e).deleted);
    live.sort_by_key(|e| entry(e).seq);
    let (mut left, mut out) = (records.to_vec(), Vec::new());
    pair_same(&mut left, source, &mut live, &|e| Some((usize::MAX, entry(e).in_file)), &mut out);
    pair_same(&mut left, source, &mut deleted, &|e| Some((usize::MAX, entry(e).hash)), &mut out);
    if live.is_empty() {
        // The author changed and then deleted them.
        let n = left.len().min(deleted.len());
        out.extend(left.drain(..n).zip(deleted).map(|(r, e)| (Some(r), Some(e), false)));
        out.extend(left.into_iter().map(|r| (Some(r), None, false)));
    } else {
        let (n, unsure) = (left.len().min(live.len()), left.len() != live.len());
        out.extend(left.iter().zip(&live).map(|(&r, &e)| (Some(r), Some(e), unsure)));
        out.extend(left[n..].iter().map(|&r| (Some(r), None, true)));
        out.extend(live[n..].iter().map(|&e| (None, Some(e), false)));
    }
    out.sort_by_key(|p| (p.0.is_none(), p.0));
    out
}

/// Finds out which records and entries of one headword belong together. `entries` with an origin
/// were imported under this headword.
fn pairs(records: &[u32], source: &SourceTexts, ours: &[u32], entries: &[Compared]) -> Vec<Pair> {
    let entry = |e: &u32| &entries[*e as usize];
    let origin = |e: &u32| entry(e).origin.as_ref();
    // In the order the source had them. An entry that the newest version with changes for this
    // headword didn't have comes after those it had.
    let newest = ours.iter().filter_map(origin).map(|o| o.import).max();
    let is_fresh = |e: &u32| origin(e).is_some_and(|o| Some(o.import) == newest);
    let mut ours = ours.to_vec();
    ours.sort_by_key(|e| (!is_fresh(e), origin(e).map_or((i64::MAX, 0), |o| (o.import, o.record))));

    let mut out: Vec<Pair> = Vec::new();
    let mut left: Vec<u32> = records.to_vec();
    let base = |e: &u32| origin(e).and_then(|o| Some((o.stage, o.hash?)));
    let live = |e: &u32| !entry(e).deleted;
    // The same text: first as it was imported, then as it is now.
    let same: [HashOf; 4] = [
        &|e| base(e).filter(|_| live(e)),
        &|e| base(e).filter(|_| !live(e)),
        &|e| (live(e) && origin(e).is_some()).then(|| (usize::MAX, entry(e).hash)),
        &|e| (live(e) && origin(e).is_none()).then(|| (usize::MAX, entry(e).hash)),
    ];
    for hash in same {
        pair_same(&mut left, source, &mut ours, hash, &mut out);
    }

    // What has another text. An entry without an origin isn't paired by its place.
    ours.retain(|e| origin(e).is_some());
    let fresh = ours.iter().filter(|e| is_fresh(e)).count();
    let unsure = left.len() != fresh;
    let n = if unsure { left.len().min(ours.len()) } else { fresh };
    out.extend(left.iter().zip(&ours).take(n).map(|(&r, &e)| (Some(r), Some(e), unsure)));
    out.extend(left[n..].iter().map(|&r| (Some(r), None, false)));
    out.extend(ours[n..].iter().map(|&e| (None, Some(e), false)));
    out.sort_by_key(|p| (p.0.is_none(), p.0));
    out
}

impl Comparison {
    fn new(p: &Project, files: &[PathBuf], (entries, project_redirects, moves): (Vec<Compared>, Vec<ComparedRedirect>, Vec<Move>), source: SourceTexts, about: About) -> Comparison {
        Comparison {
            items: Vec::new(),
            redirects: Vec::new(),
            same_redirects: 0,
            other_redirects: 0,
            follows: None,
            imported_before: None,
            unloaded: Vec::new(),
            has_media: false,
            media: None,
            not_found: Vec::new(),
            warnings: Vec::new(),
            entries,
            project_redirects,
            source,
            words: Vec::new(),
            remember: false,
            partial: false,
            own: false,
            files: files.to_vec(),
            about,
            project: p.manifest().project_id,
            body: p.db().rules().clone(),
            moves,
        }
    }

    /// Puts every record and every entry that came from this source into its group.
    fn pair(&mut self, words: &Words, facts: &Facts) {
        let newer = self.follows.is_some();
        let mut gone = Vec::new();
        for word in 0..words.live.len() as u32 {
            let records: Vec<u32> = Words::of(&words.records, word).iter().map(|x| x.1).collect();
            let ours: Vec<u32> = Words::of(&words.entries, word).iter().map(|x| x.1).collect();
            let exists = words.live[word as usize] || !ours.is_empty();
            let newest = ours.iter().filter_map(|&e| self.entries[e as usize].origin.as_ref()).map(|o| o.import).max();
            let mut given_up = false;
            let list = if records.is_empty() { &mut gone } else { &mut self.items };
            let pairs = if self.own { own_pairs } else { pairs };
            for (record, entry, unsure) in pairs(&records, &self.source, &ours, &self.entries) {
                let e = entry.map(|e| &self.entries[e as usize]);
                let theirs = record.map(|r| self.source.hashes[r as usize]);
                let bad = record.map(|r| facts.of[r as usize]).and_then(|f| if f.lacks { Some(Reason::Markup) } else { f.marker.then_some(Reason::Marker) });
                let origin = e.and_then(|e| e.origin.as_ref());
                // Whether the source and the author left what was imported as it was.
                let same_source = record.zip(origin).is_some_and(|(r, o)| o.hash == Some(self.source.hash_at(o.stage, r)));
                let untouched = e.and_then(|e| e.is_untouched(&self.moves));
                let conflict = |r| (Group::Conflict, Some(r), Choice::Keep);
                let (group, reason, choice) = match (e, theirs) {
                    (None, _) if unsure => conflict(Reason::Unsure),
                    (None, _) if bad.is_some() => conflict(bad.unwrap_or(Reason::Markup)),
                    (None, _) if exists => (Group::HeadwordExists, None, if newer { Choice::Keep } else { Choice::Take }),
                    (None, _) => (Group::New, None, if self.partial { Choice::Keep } else { Choice::Take }),
                    // The author deleted it, and the source has given it up as well.
                    (Some(e), None) if e.deleted => {
                        given_up |= e.origin.as_ref().map(|o| o.import) == newest;
                        continue;
                    }
                    (Some(_), None) => (Group::Gone, None, Choice::Keep),
                    (Some(e), Some(_)) if e.deleted => if unsure { conflict(Reason::Unsure) } else { (Group::DeletedHere, None, Choice::Keep) },
                    (Some(e), Some(t)) if t == e.in_file => (Group::Same, None, Choice::Keep),
                    (Some(_), _) if same_source => (Group::ChangedHere, None, Choice::Keep),
                    _ if unsure => conflict(Reason::Unsure),
                    (Some(_), _) if untouched == Some(true) => match bad {
                        Some(r) => conflict(r),
                        None => (Group::ChangedInSource, None, Choice::Take),
                    },
                    _ if self.own => conflict(Reason::NoBase),
                    _ => conflict(if untouched.is_none() { Reason::BaseUnknown } else { Reason::BothChanged }),
                };
                list.push(Item { group, reason, choice, record, entry });
            }
            if !records.is_empty() {
                self.words.push((self.items.len(), given_up));
            }
        }
        if !gone.is_empty() {
            self.items.append(&mut gone);
            self.words.push((self.items.len(), false));
        }
        if self.own {
            self.find_renamed();
        }
    }

    /// An entry of the project's own dictionary that the author has given another headword since shows
    /// as one that is gone and one that is new, with the same text.
    fn find_renamed(&mut self) {
        let mut gone: HashMap<[u8; 8], Vec<u32>> = HashMap::new();
        for e in self.items.iter().filter(|i| i.group == Group::Gone).filter_map(|i| i.entry) {
            gone.entry(self.entries[e as usize].in_file).or_default().push(e);
        }
        let mut found = HashSet::new();
        for i in self.items.iter_mut().filter(|i| i.entry.is_none()) {
            if let Some(e) = i.record.and_then(|r| gone.get_mut(&self.source.hashes[r as usize])).and_then(Vec::pop) {
                *i = Item { group: Group::ChangedHere, reason: None, choice: Choice::Keep, entry: Some(e), ..*i };
                found.insert(e);
            }
        }
        self.items.retain(|i| i.group != Group::Gone || i.entry.is_none_or(|e| !found.contains(&e)));
        self.words = vec![(self.items.len(), false)];
    }

    /// The headwords each redirect of the project ends at, and the places there, by the rules a build
    /// uses.
    fn ends(&self, rules: &NormProfile, job: &dyn Job) -> Result<Vec<Vec<LeadRef<'_>>>> {
        // No target is this, so nothing leads through what is deleted.
        const NOTHING: &str = "\0";
        let n = self.entries.len();
        let of: HashMap<Uuid, usize> = self.entries.iter().enumerate().map(|(i, e)| (e.uid, i)).collect();
        let key = |i: usize| match i.checked_sub(n) {
            None if !self.entries[i].deleted => self.entries[i].headword.as_str(),
            Some(r) if !self.project_redirects[r].deleted => &self.project_redirects[r].key,
            _ => NOTHING,
        };
        let link = |r: &ComparedRedirect| match &r.target {
            Target::Headword(h) => Link::Headword(h.clone()),
            Target::Entry(u) => of.get(u).map_or(Link::Headword(NOTHING.into()), |i| Link::Record(*i)),
        };
        let links: Vec<Option<Link>> = std::iter::repeat_with(|| None).take(n).chain(self.project_redirects.iter().map(|r| Some(link(r)))).collect();
        let mut out = vec![Vec::new(); self.project_redirects.len()];
        let anchors: Anchors = self.project_redirects.iter().enumerate().filter_map(|(i, r)| Some((n + i, r.anchor.clone()?))).collect();
        let ends = resolve_links(&key, &links, &anchors, rules, job)?;
        for (r, found) in &ends.targets {
            let place = |e: usize| ends.anchor_of(*r, e).and_then(|via| self.project_redirects[via - n].anchor.as_deref());
            out[r - n] = found.iter().map(|&e| (self.entries[e].headword.as_str(), place(e))).collect();
        }
        Ok(out)
    }

    fn compare_redirects(&mut self, rules: &NormProfile, job: &dyn Job) -> Result<()> {
        let mut uids: HashMap<Uuid, &Compared> = HashMap::new();
        if self.project_redirects.iter().any(|r| matches!(r.target, Target::Entry(_))) {
            uids.extend(self.entries.iter().map(|e| (e.uid, e)));
        }
        // One that the author led to a single entry of the headword still is the source's.
        let targets = |r: &ComparedRedirect| -> Vec<String> {
            match &r.target {
                Target::Headword(h) => vec![h.clone()],
                Target::Entry(u) => uids.get(u).map_or(Vec::new(), |e| std::iter::once(e.headword.clone()).chain(e.origin.as_ref().map(|o| o.headword.clone())).collect()),
            }
        };
        // By key: each redirect with the words it leads to, and the places there.
        let mut here: HashMap<&str, Vec<(usize, Vec<Lead>)>> = HashMap::new();
        // An `.odix` file only has where a redirect ends.
        let ends = if self.about.kind == "odix" { self.ends(rules, job)? } else { Vec::new() };
        for (i, r) in self.project_redirects.iter().enumerate() {
            let mut t: Vec<Lead> = targets(r).into_iter().map(|t| (t, r.anchor.clone())).collect();
            t.extend(ends.get(i).into_iter().flatten().map(|(h, a)| (h.to_string(), a.map(str::to_owned))));
            here.entry(&r.key).or_default().push((i, t));
        }
        let mut theirs: HashMap<&str, Vec<LeadRef>> = HashMap::new();
        let mut order = Vec::new();
        for (i, l) in self.source.prepared.links.iter().enumerate() {
            let Some(Link::Headword(t)) = l else { continue };
            let key = &*self.source.keys[i];
            let list = theirs.entry(key).or_insert_with(|| {
                order.push(key);
                Vec::new()
            });
            let lead = (t.as_str(), self.source.prepared.anchors.get(&i).map(String::as_str));
            if !list.contains(&lead) {
                list.push(lead);
            }
        }
        // Older programs that merged edits into an `.odix` file left the anchors out, so one without
        // an anchor there says nothing.
        let odix = self.about.kind == "odix";
        let is_whole = |whole: &str, word: &str, anchor: &str| whole.strip_suffix(anchor).and_then(|w| w.trim_end().strip_suffix('#')).is_some_and(|w| w.trim_end() == word);
        // A source without the word can't tell that `word#anchor` has an anchor, and gives all of it.
        let source_keys: OnceCell<HashSet<String>> = OnceCell::new();
        let in_source = |word: &str| source_keys.get_or_init(|| self.source.keys.iter().map(|k| rules.normalize(k)).collect()).contains(&rules.normalize(word));
        let is = |mine: &Lead, &(word, anchor): &LeadRef| {
            mine.0 == word && (mine.1.as_deref() == anchor || odix && anchor.is_none())
                || anchor.is_none() && mine.1.as_deref().is_some_and(|a| is_whole(word, &mine.0, a)) && !in_source(word)
        };
        // Before projects knew anchors, `word#anchor` was taken for a word. Nothing has it here.
        let keys: OnceCell<HashSet<String>> = OnceCell::new();
        let is_known = |word: &str| {
            let live = || self.entries.iter().filter(|e| !e.deleted).map(|e| &e.headword).chain(self.project_redirects.iter().filter(|r| !r.deleted).map(|r| &r.key));
            keys.get_or_init(|| live().map(|k| rules.normalize(k)).collect()).contains(&rules.normalize(word))
        };
        let was_whole = |mine: &Lead, (word, anchor): &LeadRef| {
            let ((whole, None), Some(a)) = (mine, anchor) else { return false };
            is_whole(whole, word, a) && !is_known(whole)
        };
        // After a part of a dictionary was taken, a redirect to what was left out leads nowhere.
        let mut words: HashSet<&str> = HashSet::new();
        if self.partial {
            words.extend(self.entries.iter().filter(|e| !e.deleted).map(|e| e.headword.as_str()));
        }
        let (mut out, mut same) = (Vec::new(), HashSet::new());
        for key in order {
            let mine = here.get(key).map_or(&[][..], Vec::as_slice);
            let is_live = |i: usize| !self.project_redirects[i].deleted;
            let list = &theirs[key];
            let mut elsewhere: VecDeque<usize> = mine.iter().filter(|m| is_live(m.0) && !m.1.iter().any(|t| list.iter().any(|l| is(t, l) || was_whole(t, l)))).map(|m| m.0).collect();
            let conflict = !elsewhere.is_empty();
            for lead in list {
                let (target, anchor) = *lead;
                let leads = |m: &&(usize, Vec<Lead>)| m.1.iter().any(|t| is(t, lead));
                let to_target = |i: usize| mine.iter().any(|m| m.0 == i && m.1.iter().any(|t| t.0 == target));
                let whole = mine.iter().find(|m| is_live(m.0) && m.1.iter().any(|t| was_whole(t, lead))).map(|m| m.0);
                let found: Vec<usize> = mine.iter().filter(leads).map(|m| m.0).collect();
                let (group, choice, mine) = if found.iter().any(|&i| is_live(i)) {
                    self.same_redirects += 1;
                    same.extend(found);
                    continue;
                } else if !found.is_empty() {
                    (Group::DeletedHere, Choice::Keep, None)
                } else if whole.is_some() {
                    (Group::ChangedInSource, Choice::Take, whole)
                } else if conflict {
                    // Best one that leads to the same word, but to another place there.
                    let at = elsewhere.iter().position(|&i| to_target(i)).unwrap_or(0);
                    (Group::Conflict, Choice::Keep, elsewhere.remove(at))
                } else {
                    (Group::New, if self.partial && !words.contains(target) { Choice::Keep } else { Choice::Take }, None)
                };
                out.push(RedirectItem { key: key.into(), target: target.into(), anchor: anchor.map(str::to_owned), group, choice, deletes: false, mine, same_target: mine.is_some_and(to_target) });
            }
        }
        same.extend(out.iter().filter_map(|r| r.mine));
        self.other_redirects = self.project_redirects.iter().enumerate().filter(|(i, r)| !r.deleted && !same.contains(i)).count();
        self.redirects = out;
        Ok(())
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn count(&self, g: Group) -> usize {
        self.items.iter().filter(|i| i.group == g).count()
    }

    /// Changes what is done with an item. Not every choice goes with every group.
    pub fn choose(&mut self, item: usize, c: Choice) -> Result<()> {
        let i = &mut self.items[item];
        if !i.allows(c) {
            return Err(Error::Invalid(format!("{c:?} can't be chosen for an entry in the group {:?}", i.group)));
        }
        i.choice = c;
        Ok(())
    }

    /// The headword in the project or, for a record it doesn't have, in the source.
    pub fn headword(&self, i: &Item) -> &str {
        match (i.entry, i.record) {
            (Some(e), _) => &self.entries[e as usize].headword,
            (None, Some(r)) => &self.source.keys[r as usize],
            (None, None) => "",
        }
    }

    /// The project's entry; it may be a deleted one.
    pub fn entry(&self, i: &Item) -> Option<Uuid> {
        i.entry.map(|e| self.entries[e as usize].uid)
    }

    /// The source's text, as it would be stored.
    pub fn text(&self, i: &Item) -> Result<Option<String>> {
        i.record.map(|r| self.source.text(r as usize)).transpose()
    }

    /// The project's redirect that a conflict is about.
    pub fn redirect(&self, i: &RedirectItem) -> Option<&Target> {
        i.mine.map(|m| &self.project_redirects[m].target)
    }

    /// The place in its entry that redirect leads to.
    pub fn redirect_anchor(&self, i: &RedirectItem) -> Option<&str> {
        i.mine.and_then(|m| self.project_redirects[m].anchor.as_deref())
    }

    /// Takes over what was chosen in an earlier comparison with the same source, wherever both see
    /// the same difference. For the project may have been edited since then.
    pub fn choose_as(&mut self, old: &Comparison) {
        if self.about.files != old.about.files || self.follows.is_some() != old.follows.is_some() {
            return;
        }
        let uid = |c: &Comparison, i: &Item| i.entry.map(|e| c.entries[e as usize].uid);
        let before: HashMap<(Option<u32>, Option<Uuid>), (Group, Choice)> = old.items.iter().map(|i| ((i.record, uid(old, i)), (i.group, i.choice))).collect();
        for n in 0..self.items.len() {
            let i = &self.items[n];
            if let Some(&(group, choice)) = before.get(&(i.record, uid(self, i))) {
                if group == i.group && i.allows(choice) {
                    self.items[n].choice = choice;
                }
            }
        }
        let before: HashMap<(&str, String, bool), (Group, Choice)> = old.redirects.iter().map(|r| ((&*r.key, r.leads_to(), r.deletes), (r.group, r.choice))).collect();
        for r in &mut self.redirects {
            if let Some(&(group, choice)) = before.get(&(&*r.key, r.leads_to(), r.deletes)) {
                if group == r.group && r.allows(choice) {
                    r.choice = choice;
                }
            }
        }
    }

    /// What [`Project::update`] will have done with the present choices, but without a number. The
    /// other value is false when there is nothing to write about entries and redirects: choices that
    /// change nothing may still have to be remembered.
    pub fn outcome(&self) -> (Updated, bool) {
        let (p, mut u) = (self.plan(), Updated::default());
        for c in &p.changes {
            match c {
                Change::Add(..) => u.added += 1,
                Change::Take(e, _) if self.entries[*e as usize].deleted => u.brought_back += 1,
                Change::Take(..) => u.changed += 1,
                Change::Delete(_) => u.deleted += 1,
                Change::LeaveOut(_) | Change::Detach(_) | Change::Origin(..) => {}
            }
        }
        for r in p.redirects.iter().filter(|(_, left_out)| !left_out).map(|(n, _)| &self.redirects[*n]) {
            *(if r.deletes { &mut u.redirects_deleted } else if r.mine.is_some() && r.choice == Choice::Take { &mut u.redirects_changed } else { &mut u.redirects_added }) += 1;
        }
        u.media = self.media.as_ref().map_or(0, Media::count);
        (u, !p.changes.is_empty() || !p.redirects.is_empty())
    }

    /// Everything the choices come to, in the order it is done.
    fn plan(&self) -> Plan {
        let mut p = Plan::default();
        let mut from = 0;
        for &(to, given_up) in &self.words {
            self.plan_word(&self.items[from..to], given_up, &mut p);
            from = to;
        }
        for (i, r) in self.redirects.iter().enumerate() {
            match (r.choice, r.group) {
                (Choice::Take | Choice::Delete, _) if r.deletes => p.redirects.push((i, false)),
                _ if r.deletes => {}
                (Choice::Take | Choice::Beside, _) => p.redirects.push((i, false)),
                (_, Group::DeletedHere) => {}
                _ if self.remember => p.redirects.push((i, true)),
                (_, g) => p.left_out |= g != Group::Conflict,
            }
        }
        p
    }

    fn plan_word(&self, items: &[Item], given_up: bool, p: &mut Plan) {
        let (mut origins, mut changes) = (Vec::new(), Vec::new());
        // Whether the origins there are already say all this.
        let mut settled = !given_up;
        let mut last = None;
        for i in items {
            let (record, entry) = match (i.record, i.entry) {
                (None, Some(e)) => {
                    if i.choice == Choice::Delete {
                        changes.push(Change::Delete(e));
                    }
                    continue;
                }
                (Some(r), None) => {
                    match i.choice {
                        Choice::Take | Choice::Beside => changes.push(Change::Add(r, None)),
                        _ if self.remember => changes.push(Change::LeaveOut(r)),
                        _ => {
                            p.left_out |= i.group != Group::Conflict;
                            continue;
                        }
                    }
                    settled = false;
                    continue;
                }
                (Some(r), Some(e)) => (r, e),
                (None, None) => continue,
            };
            let origin = self.entries[entry as usize].origin.as_ref();
            match i.choice {
                Choice::Beside => {
                    // The one added takes over the place in the source.
                    origins.push(Change::Detach(entry));
                    changes.push(Change::Add(record, Some(entry)));
                    settled = false;
                    continue;
                }
                Choice::Take => changes.push(Change::Take(entry, record)),
                _ => {}
            }
            // One the author wrote stays the author's, also when the source has the same.
            let Some(o) = origin.filter(|_| self.follows.is_some()) else { continue };
            settled &= o.hash == Some(self.source.hash_at(o.stage, record)) && last.is_none_or(|(import, before)| o.import == import && o.record > before);
            // It wasn't there as it was imported when markup was moved, so nothing leads from that to
            // the text it gets now.
            settled &= i.choice != Choice::Take || o.stage == self.moves.len();
            last = Some((o.import, o.record));
            origins.push(Change::Origin(entry, record));
        }
        // One the last version had and this one doesn't: the others are noted again, which shows it.
        settled &= !items.iter().filter(|i| i.record.is_none()).filter_map(|i| self.entries[i.entry? as usize].origin.as_ref()).any(|o| last.is_some_and(|l| l.0 == o.import));
        // Only what is different is written, but then for all entries of the headword, so that their
        // order in the source stays known.
        if !settled {
            // First, because an entry is only touched while it is what the comparison saw.
            p.changes.append(&mut origins);
        }
        p.changes.append(&mut changes);
    }

    /// The most disk space writing takes, besides a snapshot: the new texts, and the old ones in the
    /// history, first in the log and then in the database.
    fn space(&self, p: &Plan) -> u64 {
        let stored = |r: u32| self.source.prepared.stored_len(r as usize);
        let changes: u64 = p.changes.iter().map(|c| match c {
            Change::Add(r, _) => stored(*r) + 600,
            Change::Take(_, r) => stored(*r) * 2 + 400,
            _ => 400,
        }).sum();
        2 * (changes + 400 * p.redirects.len() as u64) + (16 << 20)
    }

    fn write(&self, plan: &Plan, i: &mut Importing, review: bool, job: &dyn Job) -> Result<Updated> {
        let mut done = Updated::default();
        let mut meter = Meter::new(job, Phase::Write, Some((plan.changes.len() + plan.redirects.len()) as u64))?;
        let status = if review { EntryStatus::NeedsReview } else { EntryStatus::None };
        let entry = |e: u32| &self.entries[e as usize];
        let mut rest = &plan.changes[..];
        while !rest.is_empty() {
            // As many as fit into memory; their texts are made ready together.
            let (mut n, mut bytes) = (0, 0);
            while n < rest.len().min(BATCH) && (n == 0 || bytes < BATCH_BYTES) {
                bytes += rest[n].record_with_text().map_or(0, |r| self.source.prepared.stored_len(r as usize));
                n += 1;
            }
            let ready: Vec<Option<Ready>> = rest[..n].par_iter().map(|c| c.record_with_text().map(|r| Ok(Ready::new(&self.source.text(r as usize)?, &self.body))).transpose()).collect::<Result<_>>()?;
            for (c, text) in rest[..n].iter().zip(ready) {
                meter.add(1)?;
                match (*c, text) {
                    (Change::Add(r, beside), Some(t)) => {
                        let key = &self.source.keys[r as usize];
                        i.add(beside.map_or(key, |e| &entry(e).headword), t, status, r as usize, key)?;
                        done.added += 1;
                    }
                    (Change::Take(e, _), Some(t)) => {
                        i.take(entry(e), t, review)?;
                        *(if entry(e).deleted { &mut done.brought_back } else { &mut done.changed }) += 1;
                    }
                    (Change::LeaveOut(r), _) => i.leave_out(&self.source.keys[r as usize], &self.source.hashes[r as usize], r as usize)?,
                    (Change::Delete(e), _) => {
                        i.delete(entry(e))?;
                        done.deleted += 1;
                    }
                    (Change::Detach(e), _) => i.detach(entry(e))?,
                    (Change::Origin(e, r), _) => i.origin(entry(e), r as usize, &self.source.keys[r as usize], &self.source.hashes[r as usize])?,
                    (Change::Add(..) | Change::Take(..), None) => unreachable!("its text was made ready"),
                }
            }
            rest = &rest[n..];
        }
        for &(n, left_out) in &plan.redirects {
            meter.add(1)?;
            let r = &self.redirects[n];
            if let Some(mine) = r.mine.filter(|_| r.deletes) {
                i.delete_redirect(&self.project_redirects[mine])?;
                done.redirects_deleted += 1;
                continue;
            }
            match r.mine.filter(|_| r.choice == Choice::Take) {
                Some(mine) => {
                    i.take_redirect(&self.project_redirects[mine], &r.target, r.anchor.as_deref(), r.same_target)?;
                    done.redirects_changed += 1;
                }
                None => {
                    i.add_redirect(&r.key, &r.target, r.anchor.as_deref(), left_out)?;
                    done.redirects_added += usize::from(!left_out);
                }
            }
        }
        meter.finish();
        Ok(done)
    }
}

/// Entries by their place in `Comparison::entries`, and records.
#[derive(Clone, Copy)]
enum Change {
    /// As the last of its headword, or of that of an entry of the project.
    Add(u32, Option<u32>),
    LeaveOut(u32),
    Take(u32, u32),
    Delete(u32),
    Detach(u32),
    /// The entry's text is still the author's, but its record is this one.
    Origin(u32, u32),
}

impl Change {
    fn record_with_text(&self) -> Option<u32> {
        match self {
            Change::Add(r, _) | Change::Take(_, r) => Some(*r),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Plan {
    changes: Vec<Change>,
    /// The redirects to add or change, and whether one is only remembered as left out.
    redirects: Vec<(usize, bool)>,
    /// Records or redirects are left out without being remembered.
    left_out: bool,
}

impl Project {
    /// Makes the changes chosen in a comparison, as one step that can be undone. A snapshot is made
    /// first. If the project isn't what the comparison saw any more ([`Error::Outdated`]), or this
    /// is cancelled, nothing changes. With `review`, all entries that get a text from the source
    /// need review.
    pub fn update(&mut self, c: &Comparison, review: bool, job: &dyn Job) -> Result<Updated> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        if c.project != self.manifest().project_id {
            return Err(Error::Invalid("the comparison was made with another project".into()));
        }
        if c.body != *self.db().rules() {
            return Err(Error::Outdated("the content type is another one now".into()));
        }
        let imports = self.db().imports()?;
        if !self.db().moves()?.iter().map(|m| (m.set, &m.cut)).eq(c.moves.iter().map(|m| (m.set, &m.cut))) {
            return Err(Error::Outdated("markup was moved into the templates, or back".into()));
        }
        if c.follows.is_some_and(|f| newest_of(&imports, f) != Some(f)) {
            return Err(Error::Outdated("there is a newer import, or the last one was undone".into()));
        }
        let plan = c.plan();
        let media = c.media.as_ref().filter(|m| m.has_new());
        if plan.changes.is_empty() && plan.redirects.is_empty() && media.is_none() {
            return Ok(Updated::default());
        }
        if media.is_some() && !self.is_manifest_current()? {
            return Err(Error::ChangedOnDisk(self.manifest_path().into()));
        }
        check(job)?;
        let (needed, free) = (self.db().size()? + c.space(&plan) + media.map_or(0, |m| m.size), free_space(self.folder())?);
        if needed > free {
            return Err(Error::DiskSpace(self.folder().into(), needed, free));
        }
        // The ZIP is whole before anything else is done, and gets its place at the very end.
        let packed = media.map(|m| -> Result<_> {
            let (dir, tmp) = (self.folder().join("packages"), TempFile(self.folder().join(".work").join("import-media.zip")));
            let work = self.folder().join(".work");
            std::fs::create_dir_all(&work).at(&work)?;
            let files = m.pack(&tmp.0, &self.manifest().dictionary.uuid.to_string(), job)?;
            Ok((free_name(&dir, &as_file_name(&stem(&c.files[0]))), dir, tmp, files))
        }).transpose()?;
        snapshot::take(self.manifest_path(), false)?;

        let mut options = serde_json::Map::new();
        if c.own {
            options.insert("own".into(), true.into());
        } else if plan.left_out {
            options.insert("partial".into(), true.into());
        }
        if c.source.cut.format {
            options.insert(layout::OPTION.into(), layout::LAYOUT.into());
        }
        if c.about.ignored_anchors {
            options.insert(LINK_ANCHORS.into(), false.into());
        }
        if let Some(s) = &c.about.styles {
            options.insert("compact_styles".into(), serde_json::json!(s));
        }
        if let Some((name, ..)) = &packed {
            options.insert("package".into(), format!("packages/{name}").into());
        }
        let label = format!("Import {}", c.about.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", "));
        let info = ImportInfo { kind: c.about.kind, options, source_note: &c.about.note, files: &c.about.files, follows: c.follows, cut: &c.about.noted };
        let mut done = Updated::default();
        let number = self.db_mut().import(&label, &info, |i| {
            done = c.write(&plan, i, review, job)?;
            Ok(())
        })?;
        if let (Some((name, dir, tmp, files)), Some(m)) = (packed, media) {
            std::fs::create_dir_all(&dir).at(&dir)?;
            rename_patiently(&tmp.0, &dir.join(&name))?;
            let mut manifest = self.manifest().clone();
            let at = m.place(&manifest);
            manifest.resources.insert(at, Resource::new(ResourceKind::Zip, &format!("packages/{name}")));
            self.save_manifest(manifest, job)?;
            done.media = files;
        }
        Ok(Updated { number: Some(number), ..done })
    }
}

/// Free bytes on the disk a folder is on, for this user.
#[cfg(windows)]
pub(crate) fn free_space(folder: &Path) -> Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends in a zero, and the other pointers may be null.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok == 0 { Err(std::io::Error::last_os_error()).at(folder) } else { Ok(free) }
}

#[cfg(unix)]
pub(crate) fn free_space(folder: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).map_err(std::io::Error::from).at(folder)?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: the path ends in a zero, and `s` is only read when it was filled.
    unsafe {
        if libc::statvfs(path.as_ptr(), s.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error()).at(folder);
        }
        let s = s.assume_init();
        // Their types differ from system to system.
        #[allow(clippy::unnecessary_cast)]
        Ok(s.f_bavail as u64 * s.f_frsize as u64)
    }
}
