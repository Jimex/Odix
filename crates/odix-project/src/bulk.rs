//! Changing many entries at once: finding and replacing, and renaming headwords together with the
//! links and redirects that lead to them. Each is one step for undo.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use odix_core::view::{json, Fields, Views};
use odix_core::NormProfile;
use odix_tools::job::Job;
use odix_tools::{links, templates};
use regex::{Captures, Regex, RegexBuilder};
use uuid::Uuid;

use crate::db::{Changes, Edit, Target};
use crate::error::{Error, Result};
use crate::project::Project;
use crate::text::BodyRules;

/// What to look for, and what to put in its place.
pub struct Replacer {
    find: Regex,
    with: Vec<Part>,
}

/// A piece of a replacement.
enum Part {
    Text(String),
    Group(usize),
}

impl Replacer {
    /// With `regex`, `find` is a regular expression in which `^` and `$` fit at every line. `with`
    /// may then have `$1` or `${name}` for a group, `$0` for all that was found, `$$` for a dollar
    /// sign, and `\n`, `\t` and `\\`. Otherwise both are taken literally.
    pub fn new(find: &str, with: &str, regex: bool, match_case: bool) -> Result<Replacer> {
        if find.is_empty() {
            return Err(Error::Invalid("there is nothing to look for".into()));
        }
        let pattern = if regex { Cow::Borrowed(find) } else { Cow::Owned(regex::escape(find)) };
        // The error shows the pattern again over several lines; its last one says what is wrong.
        let wrong = |e: regex::Error| Error::Invalid(e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ").to_owned());
        let find = RegexBuilder::new(&pattern).case_insensitive(!match_case).multi_line(true).crlf(true).build().map_err(wrong)?;
        let with = if regex { parts(with, &find)? } else { vec![Part::Text(with.into())] };
        Ok(Replacer { find, with })
    }

    /// The text with everything replaced, and how often; `None` when that changes nothing.
    pub fn apply(&self, text: &str) -> Option<(String, usize)> {
        let mut n = 0;
        let new = self.find.replace_all(text, |c: &Captures| {
            n += 1;
            let mut s = String::new();
            for p in &self.with {
                match p {
                    Part::Text(t) => s.push_str(t),
                    Part::Group(g) => s.push_str(c.get(*g).map_or("", |m| m.as_str())),
                }
            }
            s
        });
        match new {
            Cow::Owned(new) if new != text => Some((new, n)),
            _ => None,
        }
    }
}

/// Reads a replacement. The `regex` crate's own rules would read `$1a` as a group named `1a` and put
/// nothing there, without a word.
fn parts(with: &str, find: &Regex) -> Result<Vec<Part>> {
    let groups = find.captures_len();
    let (mut out, mut text, mut rest) = (Vec::new(), String::new(), with);
    while let Some(at) = rest.find(['$', '\\']) {
        text.push_str(&rest[..at]);
        let (sign, after) = rest[at..].split_at(1);
        rest = after;
        if sign == "\\" {
            let c = rest.chars().next();
            text.push(match c {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('\\') => '\\',
                Some('$') => '$',
                // Anything else is only a backslash.
                _ => {
                    text.push('\\');
                    continue;
                }
            });
            rest = &rest[1..];
            continue;
        }
        if let Some(r) = rest.strip_prefix('$') {
            text.push('$');
            rest = r;
            continue;
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let (group, used) = if let Some((name, _)) = rest.strip_prefix('{').and_then(|r| r.split_once('}')) {
            let g = name.parse().ok().or_else(|| find.capture_names().position(|n| n == Some(name)));
            (g.filter(|g| *g < groups).ok_or_else(|| Error::Invalid(format!("the expression has no group {name:?}")))?, name.len() + 2)
        } else if digits > 0 {
            // As many digits as make the number of a group: `$10` is group 1 and a 0 when there is no tenth.
            let n = (1..=digits.min(3)).rev().find(|&n| rest[..n].parse::<usize>().is_ok_and(|g| g < groups));
            let n = n.ok_or_else(|| Error::Invalid(format!("the expression has no group {}", &rest[..digits])))?;
            (rest[..n].parse().expect("these are digits"), n)
        } else {
            text.push('$');
            continue;
        };
        out.push(Part::Text(std::mem::take(&mut text)));
        out.push(Part::Group(group));
        rest = &rest[used..];
    }
    text.push_str(rest);
    out.push(Part::Text(text));
    Ok(out)
}

/// An entry in which something was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub uid: Uuid,
    pub headword: String,
    /// How often.
    pub times: usize,
    /// The text that was searched, for [`Project::replace`].
    pub hash: [u8; 8],
}

/// A headword in which something was found, and what it would become.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundHeadword {
    pub uid: Uuid,
    pub headword: String,
    pub new: String,
}

/// Whether an entry may become this text: one in JSON has to stay JSON. One that isn't right as it is
/// may become anything, so that replacing can also repair.
fn fits(rules: &BodyRules, old: &str, new: &str) -> bool {
    !rules.is_json() || json::parse(new).is_ok() || json::parse(old).is_err()
}

/// The entries whose text replacing would change, in list order, and how many more there are in
/// JSON that wouldn't be JSON any more. `only` limits the search to some.
pub fn find_texts(p: &Project, r: &Replacer, only: Option<&HashSet<Uuid>>, job: &dyn Job) -> Result<(Vec<Found>, usize)> {
    let (rules, body) = (p.db().key_rules(), p.db().rules());
    let of = |u| only.is_none_or(|o| o.contains(&u));
    let unfit = AtomicUsize::new(0);
    let mut found = p.db().scan_texts(&of, &|row, text| {
        let (new, times) = r.apply(text)?;
        if !fits(body, text, &new) {
            unfit.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let order = (rules.normalize(row.headword()), row.headword().to_owned(), row.seq());
        Some((order, Found { uid: row.uid, headword: row.headword().into(), times, hash: row.hash() }))
    }, job)?;
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((found.into_iter().map(|f| f.1).collect(), unfit.into_inner()))
}

/// The entries whose headword replacing would change, in list order, and how many more there are
/// whose new headword couldn't be one: it would be empty or have a control character.
pub fn find_headwords(p: &Project, r: &Replacer, only: Option<&HashSet<Uuid>>) -> Result<(Vec<FoundHeadword>, usize)> {
    let (mut out, mut unfit) = (Vec::new(), 0);
    p.db().for_each_entry(&mut |e| {
        if only.is_some_and(|o| !o.contains(&e.uid)) {
            return Ok(());
        }
        match r.apply(&e.headword) {
            Some((new, _)) if new.trim().is_empty() || new.contains(char::is_control) => unfit += 1,
            Some((new, _)) => out.push(FoundHeadword { uid: e.uid, headword: e.headword, new }),
            None => {}
        }
        Ok(())
    })?;
    Ok((out, unfit))
}

/// What becomes of the links and redirects to a headword that is renamed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Links {
    /// They stay.
    Keep,
    /// They follow.
    Follow,
    /// They follow, unless another entry or a redirect had the old headword too and still has it.
    FollowIfFree,
}

/// What renaming did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Renamed {
    pub entries: usize,
    /// Links that lead to the new headword now, and the entries they are in.
    pub links: usize,
    pub linking: usize,
    pub redirects: usize,
    /// Redirects that were deleted, because their key is the new headword itself.
    pub redirects_dropped: usize,
    /// Old headwords whose links stayed, because something else has them too.
    pub shared: usize,
    /// Templates and views with links to an old headword. They are files and weren't changed.
    pub templates: Vec<String>,
}

/// What leads to a headword.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinksTo {
    pub links: usize,
    /// The entries these are in.
    pub linking: usize,
    /// The headwords of the first of them.
    pub first: Vec<String>,
    pub redirects: usize,
    pub templates: Vec<String>,
    /// How many entries have it by the key rules, however they spell it.
    pub entries: usize,
    /// Whether it is the key of a redirect too.
    pub is_redirect: bool,
}

/// Counts what leads to `word` by the key rules. Links are those a reader follows: `entry://` and
/// `bword://` in attributes and in Markdown. Scripts may make others, which nobody can find.
pub fn links_to(p: &Project, word: &str, job: &dyn Job) -> Result<LinksTo> {
    const FIRST: usize = 20;
    let db = p.db();
    let key = db.key_rules().normalize(word);
    let (entries, is_redirect) = db.holders(&key)?;
    let mut out = LinksTo { entries: entries.len(), is_redirect, ..Default::default() };
    if key.is_empty() {
        return Ok(out);
    }
    let leads = Leads::new([(word.to_owned(), word.to_owned())], db.key_rules(), db.all_keys()?, fields(p)?);
    let mut found = db.scan_texts(&|_| true, &|row, text| Some((leads.count(text)?, leads.rules.normalize(row.headword()), row.headword().to_owned())), job)?;
    found.sort_by(|a, b| (&a.1, &a.2).cmp(&(&b.1, &b.2)));
    (out.linking, out.links) = (found.len(), found.iter().map(|f| f.0).sum());
    out.first = found.into_iter().take(FIRST).map(|f| f.2).collect();
    db.for_each_redirect(&mut |r| {
        out.redirects += usize::from(matches!(&r.target, Target::Headword(h) if leads.to(h).is_some()));
        Ok(())
    })?;
    out.templates = leads.templates(p)?;
    Ok(out)
}

impl Project {
    /// Replaces what `r` finds in these entries, as one step. If one hasn't the text any more in
    /// which it was found, this fails with [`Error::Outdated`] and changes nothing. Returns how many
    /// entries were changed, and how often.
    pub fn replace(&mut self, label: &str, r: &Replacer, found: &[Found], job: &dyn Job) -> Result<(usize, usize)> {
        let these: Vec<_> = found.iter().map(|f| (f.uid, f.hash)).collect();
        let rules = self.db().rules().clone();
        Ok(self.db_mut().bulk(label, |c| c.change_these_texts(&these, &|t| r.apply(t).filter(|n| fits(&rules, t, &n.0)), job))?.0)
    }

    /// Gives entries other headwords, each going last under its new one, and changes what leads to
    /// the old ones. All of it is one step.
    pub fn rename(&mut self, label: &str, renames: &[(Uuid, String)], links: Links, job: &dyn Job) -> Result<Renamed> {
        let (rules, fields) = (self.db().key_rules().clone(), fields(self)?);
        let ((mut out, leads), _) = self.db_mut().bulk(label, |c| {
            let mut out = Renamed::default();
            // What links meant before anything was renamed.
            let known = if links == Links::Keep { HashSet::new() } else { c.all_keys()? };
            let (mut moved, mut had) = (Vec::new(), HashMap::new());
            for (uid, new) in renames {
                odix_tools::job::check(job)?;
                let (old, _) = c.entry(*uid)?.ok_or(Error::NotFound(*uid))?;
                if old == *new {
                    continue;
                }
                c.edit(&Edit::Rename { uid: *uid, headword: new.clone() })?;
                out.entries += 1;
                // Without a key no lookup ever found it, and with the same key links still do.
                let key = rules.normalize(&old);
                had.insert(*uid, key.clone());
                if links != Links::Keep && !key.is_empty() && key != rules.normalize(new) {
                    moved.push((old, new.clone()));
                }
            }
            if links == Links::FollowIfFree {
                let mut shared = HashMap::new();
                for key in moved.iter().map(|(old, _)| rules.normalize(old)).collect::<HashSet<_>>() {
                    let (entries, redirect) = c.holders(&key)?;
                    let still = redirect || entries.iter().any(|e| had.get(e).is_none_or(|k| *k == key));
                    shared.insert(key, still);
                }
                out.shared = shared.values().filter(|s| **s).count();
                moved.retain(|(old, _)| !shared[&rules.normalize(old)]);
            }
            let leads = Leads::new(moved, &rules, known, fields);
            leads.follow(c, &mut out, job)?;
            Ok((out, leads))
        })?;
        out.templates = leads.templates(self)?;
        Ok(out)
    }

    /// Leads the links and redirects to `from` to `to`, for an entry that was renamed before.
    pub fn relink(&mut self, label: &str, from: &str, to: &str, job: &dyn Job) -> Result<Renamed> {
        let (rules, fields) = (self.db().key_rules().clone(), fields(self)?);
        if rules.normalize(from).is_empty() || rules.normalize(to).is_empty() {
            return Err(Error::Invalid("nothing can lead to an empty headword".into()));
        }
        let ((mut out, leads), _) = self.db_mut().bulk(label, |c| {
            let mut out = Renamed::default();
            let moved = if rules.normalize(from) == rules.normalize(to) { None } else { Some((from.to_owned(), to.to_owned())) };
            let leads = Leads::new(moved, &rules, c.all_keys()?, fields);
            leads.follow(c, &mut out, job)?;
            Ok((out, leads))
        })?;
        out.templates = leads.templates(self)?;
        Ok(out)
    }
}

/// What the strings of a project's entries are, when these are JSON.
fn fields(p: &Project) -> Result<Option<Fields>> {
    Ok(p.manifest().dictionary.json_meta().map(|j| j.fields()).transpose().map_err(anyhow::Error::from)?)
}

/// Where links lead from now on.
struct Leads {
    rules: NormProfile,
    /// By old key: the headwords that had it, and their new ones.
    moved: HashMap<String, Vec<(String, String)>>,
    /// Every key there was.
    known: HashSet<String>,
    /// For entries in JSON.
    fields: Option<Fields>,
}

impl Leads {
    fn new(moved: impl IntoIterator<Item = (String, String)>, rules: &NormProfile, known: HashSet<String>, fields: Option<Fields>) -> Leads {
        let mut by_key: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (old, new) in moved {
            by_key.entry(rules.normalize(&old)).or_default().push((old, new));
        }
        Leads { rules: rules.clone(), moved: by_key, known, fields }
    }

    /// The new headword for `word`. When entries with one key went to different ones, the one that
    /// was spelled the same decides, or else the first.
    fn to(&self, word: &str) -> Option<&str> {
        let to = self.moved.get(&self.rules.normalize(word))?;
        Some(&to.iter().find(|t| t.0 == word).unwrap_or(&to[0]).1)
    }

    fn follow(&self, c: &mut Changes, out: &mut Renamed, job: &dyn Job) -> Result<()> {
        if self.moved.is_empty() {
            return Ok(());
        }
        (out.linking, out.links) = c.change_all_texts(&|t| self.change(t), job)?;
        for r in c.redirects()? {
            odix_tools::job::check(job)?;
            let new = match &r.target {
                Target::Headword(h) => self.to(h).map(str::to_owned),
                Target::Entry(_) => None,
            };
            let Some(new) = new else { continue };
            // `bee → ant`, and now ant is called bee.
            if self.rules.normalize(&new) == self.rules.normalize(&r.key) {
                c.edit(&Edit::DeleteRedirect { uid: r.uid })?;
                out.redirects_dropped += 1;
            } else {
                c.edit(&Edit::SetRedirect { uid: r.uid, key: r.key, target: Target::Headword(new) })?;
                out.redirects += 1;
            }
        }
        Ok(())
    }

    /// An entry with all links that have to lead elsewhere, and how many there were. In JSON these are
    /// the strings that name an entry, and the links in those that are HTML.
    fn change(&self, text: &str) -> Option<(String, usize)> {
        let Some(fields) = &self.fields else { return self.change_html(text) };
        let mut n = 0;
        let new = fields.map_strings(text, &mut |s, u| {
            let (new, times) = if u.word {
                (self.word(s)?, 1)
            } else if u.markup {
                self.change_html(s)?
            } else {
                return None;
            };
            n += times;
            Some(new)
        });
        // What isn't JSON has nothing to follow.
        Some((new.ok()??, n))
    }

    /// What takes the place of a string that names an entry, perhaps with `#anchor`, if that was
    /// renamed. Nothing in it is encoded.
    fn word(&self, s: &str) -> Option<String> {
        let ends = std::iter::once(s.len()).chain(s.rmatch_indices('#').map(|(at, _)| at));
        let end = ends.into_iter().find(|&e| self.known.contains(&self.rules.normalize(&s[..e])) || self.to(&s[..e]).is_some())?;
        Some(format!("{}{}", self.to(&s[..end])?, &s[end..]))
    }

    /// The same for HTML, Markdown, and the templates.
    fn change_html(&self, text: &str) -> Option<(String, usize)> {
        if !has_links(text) {
            return None;
        }
        let n = AtomicUsize::new(0);
        let new = map_links(text, &|url, place| {
            let new = self.url(url, place)?;
            n.fetch_add(1, Ordering::Relaxed);
            Some(new)
        });
        let n = n.into_inner();
        (n > 0).then_some((new, n))
    }

    fn count(&self, text: &str) -> Option<usize> {
        self.change(text).map(|c| c.1)
    }

    fn templates(&self, p: &Project) -> Result<Vec<String>> {
        if self.moved.is_empty() {
            return Ok(Vec::new());
        }
        let (shared, views) = (p.templates()?, if self.fields.is_some() { p.views()? } else { Views::default() });
        let parts = templates::PARTS.into_iter().map(|t| (t, templates::part(&shared, t).as_str())).chain(views.0.iter().map(|(n, t)| (n.as_str(), t.as_str())));
        Ok(parts.filter(|(_, text)| self.change_html(text).is_some()).map(|(name, _)| name.to_owned()).collect())
    }

    /// The link that takes the place of `url`, if it is one to a headword that was renamed. It
    /// keeps its scheme, its fragment and its way of writing special characters.
    fn url(&self, url: &str, place: Place) -> Option<String> {
        let t = url.trim();
        let (scheme, rest) = (t.get(..8)?, t.get(8..)?);
        if !scheme.eq_ignore_ascii_case("entry://") && !scheme.eq_ignore_ascii_case("bword://") {
            return None;
        }
        let rest = if place == Place::Attribute { unescape(rest) } else { Cow::Borrowed(rest) };
        // The first word that anything has is the one the link leads to.
        let (word, end) = link_words(&rest).into_iter().find(|w| self.known.contains(&self.rules.normalize(&w.0)) || self.to(&w.0).is_some())?;
        // A plain sign, because the new word may have an encoded one of its own.
        let fragment = rest[end..].strip_prefix("%23").map_or(Cow::Borrowed(&rest[end..]), |f| Cow::Owned(format!("#{f}")));
        let new = format!("{scheme}{}{fragment}", encode(self.to(&word)?, word != rest[..end], place));
        Some(if place == Place::Attribute { escape(&new) } else { new })
    }
}

/// Where a link is written, which decides what has to be escaped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// An HTML attribute.
    Attribute,
    /// `[text](url)` and the like in Markdown.
    Markdown,
}

/// The words a link may mean, from what follows `entry://`, in the order to try them: all of it,
/// without the fragment, and without a slash at the end. Each comes with where it ends in the link.
pub fn link_words(link: &str) -> Vec<(Cow<'_, str>, usize)> {
    let sign = link.find('#').unwrap_or(link.len());
    // Some links have the fragment's sign encoded with the rest.
    let encoded = link.find("%23").map_or(sign, |e| e.min(sign));
    let mut ends = Vec::new();
    for end in [link.len(), sign, link[..sign].trim_end_matches('/').len(), encoded, link[..encoded].trim_end_matches('/').len()] {
        if end > 0 && !ends.contains(&end) {
            ends.push(end);
        }
    }
    ends.into_iter().map(|end| (decode(&link[..end]), end)).collect()
}

fn has_links(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("(?i)(?:entry|bword)://").unwrap()).is_match(text)
}

/// What follows `entry://` in each link to a word, without HTML's escapes.
pub(crate) fn entry_links(text: &str) -> Vec<String> {
    let found = Mutex::new(Vec::new());
    if has_links(text) {
        map_links(text, &|url, place| {
            let t = url.trim();
            if t.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("entry://") || s.eq_ignore_ascii_case("bword://")) {
                let link = if place == Place::Attribute { unescape(&t[8..]) } else { Cow::Borrowed(&t[8..]) };
                found.lock().unwrap_or_else(|e| e.into_inner()).push(link.into_owned());
            }
            None
        });
    }
    found.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Replaces the links that `f` gives another one for.
fn map_links(text: &str, f: &(dyn Fn(&str, Place) -> Option<String> + Sync)) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    // `](url)`, `](<url>)`, `[name]: url` and `<url>`.
    let re = RE.get_or_init(|| Regex::new(r"(?i)((?:\]\([ \t]*|\]:[ \t]*)?<)((?:entry|bword)://[^<>\r\n]*)(>)|(\]\([ \t]*|\]:[ \t]*)((?:entry|bword)://(?:[^\s()<>]|\([^\s()<>]*\))*)").unwrap());
    let html = links::map_urls(text, &mut |u| f(u, Place::Attribute));
    let new = re.replace_all(&html, |c: &Captures| {
        let get = |i| c.get(i).map_or("", |m| m.as_str());
        let (before, url, after) = if c.get(2).is_some() { (get(1), get(2), get(3)) } else { (get(4), get(5), "") };
        f(url, Place::Markdown).map_or_else(|| c[0].to_owned(), |new| format!("{before}{new}{after}"))
    });
    new.into_owned()
}

fn decode(s: &str) -> Cow<'_, str> {
    if !s.contains('%') {
        return Cow::Borrowed(s);
    }
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        let hex = |n: usize| b.get(i + n).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(1), hex(2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

/// `word` as part of a link. With `all`, everything that isn't a plain letter or digit is encoded,
/// or else only what would be read as something else.
fn encode(word: &str, all: bool, place: Place) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.chars() {
        let plain = match c {
            '%' | '#' => false,
            _ if all => c.is_ascii_alphanumeric() || "-._~".contains(c),
            ' ' | '(' | ')' | '<' | '>' | '\\' => place != Place::Markdown,
            _ => true,
        };
        if plain {
            out.push(c);
        } else {
            c.encode_utf8(&mut [0; 4]).bytes().for_each(|b| out.push_str(&format!("%{b:02X}")));
        }
    }
    out
}

/// What an attribute's value means, for the characters that links have escaped.
fn unescape(s: &str) -> Cow<'_, str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let re = RE.get_or_init(|| Regex::new(r"&(?:(amp|lt|gt|quot|apos|nbsp)|#([0-9]{1,7})|#[xX]([0-9A-Fa-f]{1,6}));").unwrap());
    re.replace_all(s, |c: &Captures| {
        let number = c.get(2).map(|n| n.as_str().parse()).or_else(|| c.get(3).map(|n| u32::from_str_radix(n.as_str(), 16)));
        let known = match c.get(1).map(|n| n.as_str()) {
            Some("amp") => Some('&'),
            Some("lt") => Some('<'),
            Some("gt") => Some('>'),
            Some("quot") => Some('"'),
            Some("apos") => Some('\''),
            Some(_) => Some('\u{a0}'),
            None => number.and_then(|n| char::from_u32(n.ok()?)),
        };
        known.map_or_else(|| c[0].to_owned(), String::from)
    })
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('\'', "&#39;").replace('<', "&lt;").replace('>', "&gt;")
}
