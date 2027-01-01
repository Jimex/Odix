//! JSON Lines patches, which DictTango exports, for entries in HTML or JSON: the changes are made to a list of the project's
//! entries, as `odix-cli merge` makes them to a built file, and the result is compared.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use odix_core::render::{expand_compact, has_marker, styles_from_meta, Styles, Templates};
use odix_core::view::{json, Views};
use odix_core::{ContentType, NormProfile};
use odix_tools::convert::{head_tags, page_head_keys, prepare, Options, Record, Report, Source};
use odix_tools::job::{check, Job};
use odix_tools::links;
use odix_tools::merge::{check_anchor, read_changes, Change, Text};

use super::{content_name, line_of, links_rewritten, moved_cuts, newest_of, temporary_file, About, Choice, Comparison, Cutter, Group, Item, Reason, RedirectItem, SourceTexts};
use crate::db::{Compared, ComparedRedirect, Cut, Move, Target};
use crate::error::{Error, Result};
use crate::import::hash_file;
use crate::layout;
use crate::project::Project;

/// An entry a change is about: one of the project, or one the patch adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum At {
    Entry(u32),
    Added(usize),
}

/// What the changes so far have made of an entry.
struct State {
    /// The project's, or the new entry's.
    key: String,
    /// The new text; `None`: still the project's.
    text: Option<String>,
    before: String,
    after: String,
    deleted: bool,
    /// Why a change may be wrong here.
    doubt: Option<Reason>,
    marker: bool,
}

impl State {
    fn new(key: &str, text: Option<String>) -> State {
        State { key: key.into(), text, before: String::new(), after: String::new(), deleted: false, doubt: None, marker: false }
    }

    /// Its text, as `merge` puts it together.
    fn finish(&self, mine: impl FnOnce() -> Result<String>) -> Result<String> {
        let text = self.text.clone().map_or_else(mine, Ok)?;
        if self.before.is_empty() && self.after.is_empty() {
            return Ok(text);
        }
        let mut t = format!("{}{text}{}", self.before, self.after);
        t.truncate(t.trim_end().len());
        Ok(t)
    }
}

/// The project's entries and redirects, with the changes.
struct Model<'a> {
    p: &'a Project,
    /// These files were imported before.
    again: bool,
    rules: NormProfile,
    entries: &'a [Compared],
    redirects: &'a [ComparedRedirect],
    by_key: HashMap<&'a str, Vec<usize>>,
    key_by_norm: OnceCell<HashMap<String, Vec<usize>>>,
    /// Live entries by headword, in their order; and by its key.
    live: HashMap<&'a str, Vec<u32>>,
    by_norm: OnceCell<HashMap<String, Vec<u32>>>,
    deleted: HashMap<&'a str, Vec<u32>>,
    states: HashMap<At, State>,
    /// New entries by headword, and by its key; and how many there are.
    added: HashMap<String, Vec<At>>,
    added_by_norm: HashMap<String, Vec<At>>,
    adds: usize,
    /// What has a state, in the order the patch names it.
    order: Vec<At>,
    /// New texts for entries that the author has deleted.
    brought: Vec<(u32, String)>,
    items: Vec<RedirectItem>,
    same_redirects: usize,
    not_found: Vec<String>,
    moves: &'a [Move],
    /// To take the project's shared markup off, which edits of an MDX file have, or of a file that
    /// was built before some of it was moved into the templates.
    cuts: Vec<Cutter>,
    /// For compact HTML.
    styles: Option<Styles>,
}

/// What a change acts on.
enum Found {
    At(Vec<Hit>),
    /// One that the author deleted.
    Deleted(u32),
}

struct Hit {
    at: At,
    /// Why this may be the wrong entry.
    doubt: Option<Reason>,
    /// The project's entry has the change already.
    done: bool,
}

/// What a change wants of an entry.
#[derive(Clone, Copy)]
enum Want<'a> {
    /// This text, as the patch has it.
    Text(&'a str),
    Before(&'a str),
    After(&'a str),
    Gone,
}

impl<'a> Model<'a> {
    fn new(p: &'a Project, again: bool, entries: &'a [Compared], redirects: &'a [ComparedRedirect], moves: &'a [Move], cuts: Vec<Cutter>) -> Model<'a> {
        let d = &p.manifest().dictionary;
        let mut live: HashMap<&str, Vec<u32>> = HashMap::new();
        let mut deleted: HashMap<&str, Vec<u32>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            if e.deleted { &mut deleted } else { &mut live }.entry(&e.headword).or_default().push(i as u32);
        }
        live.values_mut().for_each(|v| v.sort_by_key(|&e| entries[e as usize].seq));
        let styles = (d.content == ContentType::HtmlCompact).then(|| {
            styles_from_meta(&d.compact_styles.iter().map(|(n, x)| (n.clone(), x.each_ref().map(|s| links::rewrite(s).into_owned()))).collect())
        });
        let mut by_key: HashMap<&str, Vec<usize>> = HashMap::new();
        redirects.iter().enumerate().for_each(|(i, r)| by_key.entry(&r.key).or_default().push(i));
        Model { p, again, rules: d.key_rules(), entries, redirects, by_key, key_by_norm: OnceCell::new(), live, by_norm: OnceCell::new(), deleted, states: HashMap::new(), added: HashMap::new(), added_by_norm: HashMap::new(), adds: 0, order: Vec::new(), brought: Vec::new(), items: Vec::new(), same_redirects: 0, not_found: Vec::new(), moves, cuts, styles }
    }

    fn mine(&self, e: u32) -> Result<String> {
        let e = &self.entries[e as usize];
        self.p.db().text(e.uid)?.ok_or_else(|| Error::Corrupt(format!("the entry {:?} has no text", e.headword)))
    }

    /// The entry's `base_hash` as DictTango knows it, in hex.
    fn base_hash(&self, e: u32) -> Result<String> {
        let hash = match &self.styles {
            None => self.entries[e as usize].hash,
            Some(s) => xxhash_rust::xxh3::xxh3_64(expand_compact(&links::rewrite(&self.mine(e)?), s).as_bytes()).to_be_bytes(),
        };
        Ok(format!("{:016x}", u64::from_be_bytes(hash)))
    }

    /// Whether this `base_hash` is of the entry's text, as it is or as it was before markup was moved
    /// out of it.
    fn fits(&self, e: u32, base: &str) -> Result<bool> {
        if self.base_hash(e)?.eq_ignore_ascii_case(base) || self.is_minified(e, base)? {
            return Ok(true);
        }
        // In a compact dictionary the noted hashes are of another text than DictTango's.
        let was = |h| self.entries[e as usize].was(h, self.moves).is_some();
        Ok(self.styles.is_none() && parse_hash(base).is_some_and(was))
    }

    /// Whether this `base_hash` is of the entry's text in a file that was built without white space and
    /// comments that don't show. The text of a deleted entry is gone.
    fn is_minified(&self, e: u32, base: &str) -> Result<bool> {
        if self.styles.is_some() || self.is_json() || self.entries[e as usize].deleted {
            return Ok(false);
        }
        let rules = self.p.db().rules();
        Ok(parse_hash(base) == Some(rules.hash(&layout::minify(&rules.built_text(&self.mine(e)?)))))
    }

    fn is_json(&self) -> bool {
        self.p.db().rules().is_json()
    }

    fn is_live(&self, at: At) -> bool {
        self.states.get(&at).is_none_or(|s| !s.deleted)
    }

    /// The entries of a headword as spelled or, when there are none, by the key rules.
    fn find(&self, headword: &str) -> Vec<At> {
        let all = |entries: Option<&Vec<u32>>, added: Option<&Vec<At>>| entries.into_iter().flatten().map(|&e| At::Entry(e)).chain(added.into_iter().flatten().copied()).filter(|&a| self.is_live(a)).collect::<Vec<_>>();
        let exact = all(self.live.get(headword), self.added.get(headword));
        if !exact.is_empty() {
            return exact;
        }
        let by_norm = self.by_norm.get_or_init(|| {
            let mut words: Vec<&&str> = self.live.keys().collect();
            words.sort_unstable();
            let mut out: HashMap<String, Vec<u32>> = HashMap::new();
            for w in words {
                out.entry(self.rules.normalize(w)).or_default().extend(&self.live[*w]);
            }
            out
        });
        let norm = self.rules.normalize(headword);
        all(by_norm.get(&norm), self.added_by_norm.get(&norm))
    }

    /// Whether the project's entry is already as a change wants it.
    fn is_done(&self, at: At, want: Want, base: Option<&str>) -> Result<bool> {
        let At::Entry(e) = at else { return Ok(false) };
        Ok(!self.states.contains_key(&at) && match want {
            Want::Text(t) => self.entries[e as usize].hash == self.p.db().rules().hash(&self.text_for(at, t, base)?.0),
            Want::Before(note) => links::rewrite(&self.mine(e)?).starts_with(note),
            Want::After(note) => links::rewrite(&self.mine(e)?).ends_with(note.trim_end()),
            Want::Gone => false,
        })
    }

    /// The entries a change is about: with a hash, those that have the text the change was made
    /// to, or one that has the change already, from an earlier import.
    fn targets(&mut self, what: &str, headword: &str, index: Option<usize>, base: Option<&str>, want: Want) -> Result<Option<Found>> {
        let all = self.find(headword);
        let sure = |v: Vec<At>, done| Ok(Some(Found::At(v.into_iter().map(|at| Hit { at, doubt: None, done }).collect())));
        if let Some(h) = base {
            let mut fits = Vec::new();
            for &a in &all {
                // The hash is of a text no change has touched.
                if let At::Entry(e) = a {
                    if !self.states.contains_key(&a) && self.fits(e, h)? {
                        fits.push(a);
                    }
                }
            }
            let mut deleted = None;
            for &e in self.deleted.get(headword).into_iter().flatten() {
                // A deleted entry of a compact dictionary can't be told: its text is gone.
                if deleted.is_none() && self.styles.is_none() && self.fits(e, h)? {
                    deleted = Some(e);
                }
            }
            let done = |m: &Self| -> Result<Option<At>> {
                for &a in &all {
                    if m.is_done(a, want, base)? {
                        return Ok(Some(a));
                    }
                }
                Ok(None)
            };
            // Of entries with the same text, the first import may have changed another one.
            if let (true, Some(_), Some(a)) = (self.again, index, done(self)?) {
                return sure(vec![a], true);
            }
            // In a compact dictionary that one can't be told, so another is only deleted when asked.
            if self.again && self.styles.is_some() && matches!(want, Want::Gone) && index.is_some() && self.deleted.contains_key(headword) {
                if let Some(&at) = fits.first() {
                    return Ok(Some(Found::At(vec![Hit { at, doubt: Some(Reason::BothChanged), done: false }])));
                }
            }
            match index {
                None if !fits.is_empty() => return sure(fits, false),
                // Of two entries with the same text, the one the patch means is gone already.
                Some(_) if matches!(want, Want::Gone) && deleted.is_some() => return Ok(deleted.map(Found::Deleted)),
                Some(n) if all.get(n).is_some_and(|a| fits.contains(a)) => return sure(vec![all[n]], false),
                _ => {}
            }
            if let Some(a) = done(self)? {
                return sure(vec![a], true);
            }
            if let Some(&a) = fits.first() {
                return sure(vec![a], false);
            }
            if deleted.is_some() {
                return Ok(deleted.map(Found::Deleted));
            }
        }
        let picked = match index {
            None => all,
            Some(n) => all.get(n).map(|&a| vec![a]).unwrap_or_default(),
        };
        if picked.is_empty() {
            let at = index.map(|n| format!(" #{n}")).unwrap_or_default();
            self.not_found.push(format!("{what} {headword:?}{at}"));
            return Ok(None);
        }
        let doubt = |a: &At| match (base, self.states.get(a)) {
            (Some(_), _) => Some(Reason::BothChanged),
            // One that this patch has changed already is what the patch thinks it is.
            (None, Some(s)) => s.doubt,
            (None, None) => Some(Reason::NoBase),
        };
        let hits = picked.into_iter().map(|at| {
            let done = self.is_done(at, want, base)?;
            Ok(Hit { at, done, doubt: doubt(&at).filter(|_| !done) })
        });
        Ok(Some(Found::At(hits.collect::<Result<_>>()?)))
    }

    fn state(&mut self, at: At) -> &mut State {
        let entries = self.entries;
        self.states.entry(at).or_insert_with(|| {
            self.order.push(at);
            State::new(match at {
                At::Entry(e) => &entries[e as usize].headword,
                At::Added(_) => "",
            }, None)
        })
    }

    /// A whole text as it is stored: links rewritten, and without the project's shared markup.
    fn text(&self, html: &str) -> String {
        // The last cut takes nothing, so there is one.
        self.all_fits(html, 0).swap_remove(0)
    }

    /// The texts it may be meant as, the most likely one first, if it was made after at least so many
    /// moves.
    fn all_fits(&self, html: &str, moves: usize) -> Vec<String> {
        if self.is_json() {
            return vec![html.to_owned()];
        }
        let body = links::rewrite(html.trim_end()).into_owned();
        let tags = head_tags(&body);
        self.cuts.iter().filter(|c| c.from >= moves).map(|c| c.cut(body.clone(), &tags)).filter(|c| !c.1).map(|c| c.0).collect()
    }

    /// The same for the text a change gives an entry, whose hash says what it was made on; and whether
    /// it lacks markup that is around every entry now.
    fn text_for(&self, at: At, html: &str, base: Option<&str>) -> Result<(String, bool)> {
        if let (At::Entry(e), Some(h), None, false) = (at, base.and_then(parse_hash), &self.styles, self.is_json()) {
            match self.entries[e as usize].stages_of(h, self.moves) {
                Some((least, most)) if most == self.moves.len() => return Ok((self.all_fits(html, least).swap_remove(0), false)),
                Some((least, most)) => {
                    let body = links::rewrite(html.trim_end()).into_owned();
                    let tags = head_tags(&body);
                    let cut = |from| Cutter { header: String::new(), footer: String::new(), from, ..self.cuts[0].clone() }.cut(body.clone(), &tags);
                    return Ok((least..most).map(cut).find(|c| !c.1).unwrap_or_else(|| cut(most)));
                }
                None if self.is_minified(e, base.unwrap_or_default())? => return Ok((self.all_fits(html, self.moves.len()).swap_remove(0), false)),
                None => {}
            }
        }
        let mut texts = self.all_fits(html, 0);
        // An earlier import of the patch knew better what it was made on.
        let done = match at {
            At::Entry(e) => texts.iter().position(|t| self.p.db().rules().hash(t) == self.entries[e as usize].hash),
            At::Added(_) => None,
        };
        Ok((texts.swap_remove(done.unwrap_or(0)), false))
    }

    fn marks(&self, html: &str) -> bool {
        self.styles.is_some() && has_marker(html)
    }

    fn add(&mut self, headword: &str, text: String) {
        let at = At::Added(self.adds);
        self.adds += 1;
        self.added.entry(headword.into()).or_default().push(at);
        self.added_by_norm.entry(self.rules.normalize(headword)).or_default().push(at);
        let marker = self.marks(&text);
        self.states.insert(at, State { marker, ..State::new(headword, Some(text)) });
        self.order.push(at);
    }

    fn apply(&mut self, c: &Change) -> Result<()> {
        match c {
            Change::Replace { headword, text: Text::Json(_), .. } | Change::Add { headword, text: Text::Json(_) } if !self.is_json() => {
                return Err(Error::Invalid(format!("the patch has JSON for {headword:?}, but the project's entries are HTML")));
            }
            Change::Replace { headword, text: Text::Html(_), .. } | Change::Add { headword, text: Text::Html(_) } | Change::NoteBefore { headword, .. } | Change::NoteAfter { headword, .. } if self.is_json() => {
                return Err(Error::Invalid(format!("the patch has HTML for {headword:?}, but the project's entries are JSON")));
            }
            Change::Replace { headword, text: Text::Json(j), .. } | Change::Add { headword, text: Text::Json(j) } if json::parse(j).is_err() => {
                let why = json::parse(j).map_or_else(|e| e.to_string(), |_| String::new());
                return Err(Error::Invalid(format!("the patch has an entry {headword:?} that isn't right: {why}")));
            }
            Change::Replace { headword, text: Text::Html(html) | Text::Json(html), index, base_hash } => {
                let (base, marker) = (base_hash.as_deref(), self.marks(html));
                match self.targets("replace", headword, *index, base, Want::Text(html))? {
                    Some(Found::At(v)) => for Hit { at, doubt, .. } in v {
                        let (text, lacks) = self.text_for(at, html, base)?;
                        let s = self.state(at);
                        *s = State { doubt: doubt.or(lacks.then_some(Reason::Markup)), marker, ..State::new(&s.key, Some(text)) };
                    },
                    Some(Found::Deleted(e)) => {
                        let text = self.text_for(At::Entry(e), html, base)?.0;
                        self.brought.push((e, text));
                    }
                    None => {}
                }
            }
            Change::Add { headword, text: Text::Html(html) | Text::Json(html) } => {
                let text = self.text(html);
                self.add(headword, text);
            }
            Change::Delete { headword, index, base_hash } => {
                let Some(Found::At(v)) = self.targets("delete", headword, *index, base_hash.as_deref(), Want::Gone)? else { return Ok(()) };
                let sure = v.iter().all(|x| x.doubt.is_none());
                for Hit { at, doubt, .. } in v {
                    let s = self.state(at);
                    (s.deleted, s.doubt) = (true, doubt);
                }
                if index.is_none() {
                    self.unlink(headword, sure);
                }
            }
            Change::NoteBefore { headword, html, index, base_hash } | Change::NoteAfter { headword, html, index, base_hash } => {
                let first = matches!(c, Change::NoteBefore { .. });
                let (note, marker) = (links::rewrite(html).into_owned(), self.marks(html));
                // A note loses nothing the author wrote, so it only is in doubt when the text was
                // another one than the patch says.
                let Some(Found::At(v)) = self.targets("note", headword, *index, base_hash.as_deref(), if first { Want::Before(&note) } else { Want::After(&note) })? else { return Ok(()) };
                for Hit { at, doubt, done } in v {
                    let s = self.state(at);
                    if done {
                        continue;
                    }
                    s.doubt = s.doubt.or(doubt.filter(|r| *r != Reason::NoBase));
                    s.marker |= marker;
                    if first {
                        s.before.insert_str(0, &note);
                    } else {
                        s.after.push_str(&note);
                    }
                }
            }
            Change::Redirect { key, target, anchor } => {
                if let Some(a) = anchor {
                    check_anchor(a)?;
                }
                if self.find(target).is_empty() {
                    self.not_found.push(format!("redirect {key:?} → {target:?}"));
                } else {
                    self.redirect(key, target, anchor.as_deref());
                }
            }
            Change::Unlink { key } => {
                if !self.unlink(key, false) {
                    self.not_found.push(format!("unlink {key:?}"));
                }
            }
        }
        Ok(())
    }

    fn redirect(&mut self, key: &str, target: &str, anchor: Option<&str>) {
        let leads = |r: &&ComparedRedirect| match &r.target {
            Target::Headword(h) => h == target,
            Target::Entry(u) => self.live.get(target).into_iter().flatten().any(|e| self.entries[*e as usize].uid == *u),
        };
        // A change that names no place is content with any.
        let there = |r: &&ComparedRedirect| anchor.is_none() || r.anchor.as_deref() == anchor;
        let all = || self.by_key.get(key).into_iter().flatten().map(|&i| &self.redirects[i]).filter(leads);
        let before: Vec<bool> = all().filter(there).map(|r| r.deleted).collect();
        let elsewhere = self.by_key.get(key).into_iter().flatten().copied().find(|&i| Some(&self.redirects[i]).filter(leads).is_some_and(|r| !r.deleted));
        if let Some(i) = self.items.iter_mut().find(|i| !i.deletes && i.key == key && i.target == target) {
            if anchor.is_some() {
                i.anchor = anchor.map(str::to_owned);
            }
            return;
        }
        if before.contains(&false) {
            // Also when the patch took it away before.
            self.items.retain(|i| !(i.deletes && i.key == key && i.target == target));
            self.same_redirects += 1;
            return;
        }
        // The patch may have taken it away before.
        self.items.retain(|i| !(i.deletes && i.mine.is_some() && i.mine == elsewhere));
        let (group, choice, mine) = match elsewhere {
            Some(_) => (Group::ChangedInSource, Choice::Take, elsewhere),
            None if before.is_empty() => (Group::New, Choice::Take, None),
            None => (Group::DeletedHere, Choice::Keep, None),
        };
        self.items.push(RedirectItem { key: key.into(), target: target.into(), anchor: anchor.map(str::to_owned), group, choice, deletes: false, mine, same_target: mine.is_some() });
    }

    /// Takes the redirects with this key away; false when there never were any. `sure`: with the
    /// headword's entries, which are what the patch says.
    fn unlink(&mut self, key: &str, sure: bool) -> bool {
        let mut found = self.by_key.get(key).cloned().unwrap_or_default();
        if found.is_empty() {
            let by_norm = self.key_by_norm.get_or_init(|| {
                let mut out: HashMap<String, Vec<usize>> = HashMap::new();
                self.redirects.iter().enumerate().for_each(|(i, r)| out.entry(self.rules.normalize(&r.key)).or_default().push(i));
                out
            });
            found = by_norm.get(&self.rules.normalize(key)).cloned().unwrap_or_default();
        }
        let known = !found.is_empty() || self.items.iter().any(|i| i.key == key);
        self.items.retain(|i| i.deletes || i.key != key);
        for i in found.into_iter().filter(|i| !self.redirects[*i].deleted) {
            if self.items.iter().any(|x| x.mine == Some(i)) {
                continue;
            }
            let r = &self.redirects[i];
            let target = match &r.target {
                Target::Headword(h) => h.clone(),
                Target::Entry(u) => self.entries.iter().find(|e| e.uid == *u).map_or(String::new(), |e| e.headword.clone()),
            };
            let (group, choice) = if sure { (Group::Gone, Choice::Delete) } else { (Group::Conflict, Choice::Keep) };
            self.items.push(RedirectItem { key: r.key.clone(), target, anchor: r.anchor.clone(), group, choice, deletes: true, mine: Some(i), same_target: true });
        }
        known
    }
}

/// The new texts of a patch, for [`prepare`].
struct Texts {
    of: Vec<(String, String)>,
    header: BTreeMap<String, String>,
}

impl Source for Texts {
    fn len(&self) -> usize {
        self.of.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.of[i].0
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.header
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> anyhow::Result<()>) -> anyhow::Result<()> {
        self.of.iter().enumerate().try_for_each(|(i, t)| f(i, Record::Finished(t.1.clone())))
    }
    fn file_name(&self) -> String {
        String::new()
    }
}

/// A `base_hash` as the database has it.
fn parse_hash(hex: &str) -> Option<[u8; 8]> {
    (hex.len() == 16).then(|| u64::from_str_radix(hex, 16).ok()).flatten().map(u64::to_be_bytes)
}

/// The ways the project's shared markup is taken off a text that has it: as its templates are, and
/// as the newest version of its source had it, with what was moved into the templates since. A text
/// may also come from a file that was built between two moves.
fn cuts(p: &Project, moves: &[Move]) -> Result<Vec<Cutter>> {
    let t: Templates = links_rewritten(&p.templates()?);
    let db = p.db();
    let imports = db.imports()?;
    let newest = db.made_by()?.and_then(|n| newest_of(&imports, n));
    let first = newest.and_then(|n| line_of(&imports, n).pop()).map_or(Ok(0), |i| db.moves_before(i, moves))?;
    let noted = newest.map(|n| db.import_cut(n)).transpose()?.flatten().unwrap_or_default();
    let tags = Arc::new(page_head_keys(&t.page_head).into_iter().chain(noted.head_tags).collect());
    let (moved, all) = (moved_cuts(moves), moves.len());
    let own = [(t.entry_header, t.entry_footer, all)];
    let was = (first..=all).map(|from| (noted.header.clone(), noted.footer.clone(), from));
    // The one that takes nothing always fits, so it comes last.
    let around = own.into_iter().chain(was).filter(|(h, f, _)| !(h.is_empty() && f.is_empty())).chain((0..=all).map(|from| (String::new(), String::new(), from)));
    Ok(around.map(|(header, footer, from)| Cutter { header, footer, tags: Some(Arc::clone(&tags)), moves: moved.clone(), from, ..Default::default() }).collect())
}

pub(super) fn compare(p: &Project, files: &[PathBuf], job: &dyn Job) -> Result<Comparison> {
    let (db, d) = (p.db(), &p.manifest().dictionary);
    if !matches!(d.content, ContentType::Html | ContentType::HtmlCompact | ContentType::Json) {
        return Err(Error::Invalid(format!("a patch holds HTML or JSON, but the project's entries are {}", content_name(d.content))));
    }
    let hashed = files.iter().map(|f| hash_file(f, job)).collect::<Result<Vec<_>>>()?;
    let imported_before = db.import_of(&hashed)?;
    let (entries, redirects, moves) = db.compared(&[], job)?;

    let mut m = Model::new(p, imported_before.is_some(), &entries, &redirects, &moves, cuts(p, &moves)?);
    for f in files {
        for c in read_changes(f)? {
            check(job)?;
            m.apply(&c)?;
        }
    }

    // The new texts become records, so that the rest is as for any other source.
    let mut texts = Texts { of: Vec::new(), header: BTreeMap::new() };
    let mut found: Vec<(Item, bool)> = Vec::new();
    for at in &m.order {
        check(job)?;
        let s = &m.states[at];
        let entry = match at {
            At::Entry(e) => Some(*e),
            At::Added(_) => None,
        };
        let mut item = Item { group: Group::Conflict, reason: s.doubt, choice: Choice::Keep, record: None, entry };
        if !s.deleted {
            item.record = Some(texts.of.len() as u32);
            let text = s.finish(|| m.mine(entry.expect("a new entry has a text")))?;
            texts.of.push((s.key.clone(), text));
        } else if entry.is_none() {
            continue;
        }
        found.push((item, s.marker));
    }
    for (e, text) in &m.brought {
        found.push((Item { group: Group::DeletedHere, reason: None, choice: Choice::Keep, record: Some(texts.of.len() as u32), entry: Some(*e) }, false));
        texts.of.push((entries[*e as usize].headword.clone(), text.clone()));
    }
    let (items, same_redirects, not_found) = (std::mem::take(&mut m.items), m.same_redirects, std::mem::take(&mut m.not_found));
    let words: HashMap<String, (Vec<u32>, Vec<u32>)> = texts.of.iter().map(|(k, _)| (k.clone(), (m.live.get(k.as_str()).cloned().unwrap_or_default(), m.deleted.get(k.as_str()).cloned().unwrap_or_default()))).collect();
    drop(m);

    let o = Options { given_templates: Some(Templates::default()), json: d.json_meta().map(|j| (j.clone(), Views::default())), ..Default::default() };
    let prepared = prepare(&texts, &o, &temporary_file(p.folder())?, &mut Report::default(), job)?;
    let note = serde_json::json!({ "files": hashed.iter().map(|f| &f.name).collect::<Vec<_>>() });
    let source = SourceTexts { earlier: Vec::new(), hashes: texts.of.iter().map(|(_, t)| db.rules().hash(t)).collect(), cut: Cutter { bare: true, tags: Some(Default::default()), ..Default::default() }, prepared, keys: texts.of.iter().map(|(k, _)| k.as_str().into()).collect() };
    let mut c = Comparison::new(p, files, (entries, redirects, moves), source, About { kind: "patch", files: hashed, note, noted: Cut::default(), styles: None, ignored_anchors: false });
    (c.own, c.imported_before, c.redirects, c.same_redirects, c.not_found) = (true, imported_before, items, same_redirects, not_found);

    // Entries that a new one can't be: those the patch is known to change, which leaves out what it
    // added when it was imported before, and those a new one was found to be.
    let mut taken: HashSet<u32> = found.iter().filter(|(i, _)| i.reason.is_none()).filter_map(|(i, _)| i.entry).collect();
    for (mut i, marker) in found {
        let theirs = i.record.map(|r| c.source.hashes[r as usize]);
        let hash = |e: u32| Some(c.entries[e as usize].hash);
        if i.entry.is_none() {
            let (live, deleted) = &words[&*c.source.keys[i.record.expect("a new entry has a text") as usize]];
            let same = |v: &Vec<u32>| v.iter().copied().find(|&e| hash(e) == theirs && !taken.contains(&e));
            i.entry = same(live).or_else(|| same(deleted));
            taken.extend(i.entry);
            if i.entry.is_none() {
                (i.group, i.choice) = (if live.is_empty() { Group::New } else { Group::HeadwordExists }, Choice::Take);
            }
        }
        match i.entry {
            Some(e) if c.entries[e as usize].deleted => (i.group, i.reason) = (Group::DeletedHere, None),
            Some(e) if hash(e) == theirs => (i.group, i.reason) = (Group::Same, None),
            Some(_) if i.reason.is_none() => (i.group, i.choice) = if theirs.is_some() { (Group::ChangedInSource, Choice::Take) } else { (Group::Gone, Choice::Delete) },
            _ => {}
        }
        if marker && matches!(i.group, Group::New | Group::HeadwordExists | Group::ChangedInSource) {
            (i.group, i.reason, i.choice) = (Group::Conflict, Some(Reason::Marker), Choice::Keep);
        }
        c.items.push(i);
    }
    c.words = vec![(c.items.len(), false)];
    Ok(c)
}
