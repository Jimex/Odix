//! Bindings of the ODIX reader and converter for apps: JNI functions for the
//! Android app (the Kotlin side is `cn.jimex.dict.engine.odix.OdixNative` in
//! libDictEngine), and a C API in [`capi`] (`include/odix.h`) for everything
//! else, such as the Windows app through P/Invoke.
//!
//! A dictionary handle is a pointer to a boxed [`Dict`], returned as a `long`.
//! Results that hold many rows come back as one string, with fields separated
//! by U+001F and rows by U+001E, so a keystroke costs one JNI call and one
//! string copy instead of an object per row.

use std::fs::File;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use jni::objects::{JClass, JIntArray, JLongArray, JString};
use jni::sys::{jboolean, jbyteArray, jint, jintArray, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;

use odix_core::format::sec;
use odix_core::resource::{self, CaseMatch};
use odix_core::toc::{Node, Toc};
use odix_core::{render, CaseFold, EntryRef, Found, HostPage, Odix, PageEntry, Part};

pub struct Dict {
    pub odix: Odix,
    pub path: PathBuf,
}

fn host_page(json: Option<&str>) -> anyhow::Result<HostPage> {
    match json {
        None => Ok(HostPage::default()),
        Some(j) => HostPage::from_json(j).map_err(|e| anyhow::anyhow!("host page: {e}")),
    }
}

/// `odix:entries` for these ids: a `<script>` for the page that waits for the document, or
/// JavaScript that dispatches it at once.
pub fn entries_event(ids: &[u32], script: bool) -> String {
    if script {
        render::entries_event_script(ids)
    } else {
        render::entries_event_js(ids)
    }
}

/// [`resource::find_ignoring_case`] over names separated by [`ROW`]; several matches are an error.
pub fn find_resource_ignoring_case<'a>(path: &str, names: &'a str) -> anyhow::Result<Option<&'a str>> {
    match resource::find_ignoring_case(path, names.split(ROW).filter(|n| !n.is_empty())) {
        CaseMatch::None => Ok(None),
        CaseMatch::One(n) => Ok(Some(n)),
        CaseMatch::Ambiguous(v) => anyhow::bail!("resource {path:?} is ambiguous without regard to case: {}", v.join(", ")),
    }
}

/// The row of [`Dict::entry_ref`] read again.
fn entry_ref_row(row: &str) -> anyhow::Result<EntryRef> {
    let f: Vec<&str> = row.strip_suffix(ROW).unwrap_or(row).split(FIELD).collect();
    let number = |s: &str| s.parse::<u32>().ok();
    match f[..] {
        [headword, hash, occurrence, hint] => number(occurrence).zip(number(hint)).map(|(occurrence, hint)| EntryRef { headword: headword.into(), hash: hash.into(), occurrence, hint }),
        _ => None,
    }
    .ok_or_else(|| anyhow::anyhow!("not an entry reference: {row:?}"))
}

/// An entry in JSON laid out for an editor (see [`odix_core::view::json::format`]).
pub fn format_json(text: &str, indent: i32) -> anyhow::Result<String> {
    Ok(odix_core::view::json::format(text, indent.max(0) as usize)?)
}

pub const FIELD: char = '\u{1f}';
pub const ROW: char = '\u{1e}';

impl Dict {
    pub fn open(path: &Path) -> anyhow::Result<Dict> {
        Ok(Dict { odix: Odix::open(path)?, path: path.to_owned() })
    }

    /// Prefix (or exact) matches as rows of `display, entry id`, prefixed by
    /// `dict` and a field separator when given. Entries reached through their
    /// own headword show it; entries reached through a variant or redirect key
    /// show the key, which is what was typed. `limit` counts entries (rows), as
    /// the MDX reader's maximumWordLookupResults does.
    pub fn match_rows(&self, query: &str, limit: usize, exact: bool, dict: Option<usize>, out: &mut String) -> anyhow::Result<()> {
        for (name, id) in &self.odix.match_rows(query, limit, exact)? {
            if let Some(d) = dict {
                out.push_str(&d.to_string());
                out.push(FIELD);
            }
            out.push_str(name);
            out.push(FIELD);
            out.push_str(&id.to_string());
            out.push(ROW);
        }
        Ok(())
    }

    /// Byte ranges of the sections a keystroke reads: KEYS, MULT, HWRD and VARS.
    pub fn lookup_ranges(&self) -> Vec<(u64, u64)> {
        self.odix
            .sections
            .iter()
            .filter(|s| s.kind == sec::KEYS || s.kind == sec::MULT || s.kind == sec::HWRD || s.kind == sec::VARS)
            .map(|s| (s.offset, s.length))
            .collect()
    }

    /// Entries as one HTML string: the page head (shared CSS and scripts the
    /// converter moved out of the entries), then each entry with its header
    /// and footer.
    pub fn entries_html(&self, ids: &[u32]) -> anyhow::Result<String> {
        self.with_page_head(self.odix.entries_fragment(ids)?)
    }

    /// What [`Dict::entries_html`] gives for entry `id` if its text were `source`, in the
    /// dictionary's own content type: a user's edit. `headword` is the entry's own when None.
    pub fn entries_html_with(&self, id: u32, headword: Option<&str>, source: &str) -> anyhow::Result<String> {
        let headword = match headword {
            Some(h) => h.to_owned(),
            None => self.odix.headword(id)?,
        };
        let html = self.odix.source_html(&headword, source.to_owned())?.into();
        let mut page = self.odix.page_content(&[])?;
        page.entries.push(PageEntry { id, headword: headword.into(), html });
        self.with_page_head(page.entries_fragment(&HostPage::default()))
    }

    fn with_page_head(&self, entries: String) -> anyhow::Result<String> {
        let t = self.odix.templates()?;
        let mut out = String::new();
        if !t.page_head.is_empty() {
            odix_core::render::fill(&t.page_head, None, &self.odix.meta.title, &mut out);
            out.push('\n');
        }
        out.push_str(&entries);
        Ok(out)
    }

    /// Which entry `id` is, to find it again in a later build ([`Dict::find_entry`]): one row of
    /// headword, `base_hash`, occurrence and hint, see [`EntryRef`].
    pub fn entry_ref(&self, id: u32) -> anyhow::Result<String> {
        let r = self.odix.entry_ref(id)?;
        Ok(format!("{}{FIELD}{}{FIELD}{}{FIELD}{}{ROW}", r.headword, r.hash, r.occurrence, r.hint))
    }

    /// The entry that a row of [`Dict::entry_ref`] means here: 0 and its id when it is found, 1 and
    /// the id of the one in its place when its text changed, 2 when its headword is gone.
    pub fn find_entry(&self, row: &str) -> anyhow::Result<(i32, Option<u32>)> {
        Ok(match self.odix.find_entry(&entry_ref_row(row)?)? {
            Found::Found(id) => (0, Some(id)),
            Found::Changed(id) => (1, Some(id)),
            Found::Gone => (2, None),
        })
    }

    /// What is wrong with `source` as an entry of this dictionary; None when a merge would take it.
    pub fn check_source(&self, headword: &str, source: &str) -> anyhow::Result<Option<String>> {
        match self.odix.check_source(headword, source) {
            Ok(_) => Ok(None),
            Err(e) if e.is_of_entry() => Ok(Some(e.to_string())),
            Err(e) => Err(e.into()),
        }
    }

    /// A whole page with the application's additions, `host` (a [`HostPage`] as JSON). With
    /// `entries_html`, a finished entries fragment, the entries are not read: it goes in as it is,
    /// and `ids` are only what `odix:entries` reports.
    pub fn page(&self, ids: &[u32], entries_html: Option<&str>, host: Option<&str>) -> anyhow::Result<String> {
        let host = host_page(host)?;
        Ok(match entries_html {
            Some(f) => self.odix.page_content(&[])?.assemble_around(f, Some(ids), &host),
            None => self.odix.page_content(ids)?.assemble(&host),
        })
    }

    /// The entries in their headers and footers with links mapped, without the page head.
    pub fn entries_fragment(&self, ids: &[u32], host: Option<&str>) -> anyhow::Result<String> {
        Ok(self.odix.page_content(ids)?.entries_fragment(&host_page(host)?))
    }

    /// One of the dictionary's page parts, by its name in TMPL.
    pub fn page_part(&self, part: &str, host: Option<&str>) -> anyhow::Result<String> {
        let p = Part::from_name(part).ok_or_else(|| anyhow::anyhow!("no page part {part:?}: page_head, body_header or body_footer"))?;
        Ok(self.odix.page_content(&[])?.part(p, &host_page(host)?))
    }

    /// The contents trees as rows of root node and name; "" when the file has none. The name is ""
    /// when the author gave none.
    pub fn toc_trees(&self) -> anyhow::Result<String> {
        let mut out = String::new();
        if let Some(t) = self.odix.toc()? {
            for tree in t.trees() {
                let tree = tree?;
                toc_row(&mut out, &[&tree.root.to_string(), tree.name]);
            }
        }
        Ok(out)
    }

    fn contents(&self) -> anyhow::Result<Toc<'_>> {
        self.odix.toc()?.ok_or_else(|| anyhow::anyhow!("the dictionary has no contents trees"))
    }

    /// The nodes directly below `node`, each as a row of [`toc_node_row`].
    pub fn toc_children(&self, node: u32) -> anyhow::Result<String> {
        let mut out = String::new();
        for n in self.contents()?.children(node) {
            toc_node_row(&mut out, &n?);
        }
        Ok(out)
    }

    /// The way to `node`, likewise: the root of its tree first, itself last.
    pub fn toc_path(&self, node: u32) -> anyhow::Result<String> {
        let mut out = String::new();
        self.contents()?.path(node)?.iter().for_each(|n| toc_node_row(&mut out, n));
        Ok(out)
    }

    /// The nodes that open this entry, in the order of the trees.
    pub fn toc_nodes_of_entry(&self, id: u32) -> anyhow::Result<Vec<u32>> {
        let Some(t) = self.odix.toc()? else { return Ok(Vec::new()) };
        Ok(t.by_entry(id).map(|n| n.map(|n| n.number)).collect::<Result<_, _>>()?)
    }

    /// The node that a link `toc://slug` opens. `link` is the link or only its slug.
    pub fn toc_node_of_slug(&self, link: &str) -> anyhow::Result<Option<u32>> {
        let slug = match link.get(..6) {
            Some(s) if s.eq_ignore_ascii_case("toc://") => link[6..].trim_end_matches('/'),
            _ => link,
        };
        let Some(t) = self.odix.toc()? else { return Ok(None) };
        Ok(t.by_slug(slug)?.map(|n| n.number))
    }

    /// Entry ids in `from..from + count` whose headword or content matches
    /// `re`. Content is the entry as HTML, or its text when `strip_html`.
    pub fn scan(&self, from: u32, count: u32, re: &regex::Regex, in_word: bool, in_content: bool, strip_html: bool) -> anyhow::Result<Vec<u32>> {
        let end = from.saturating_add(count).min(self.odix.entry_count());
        let mut found = Vec::new();
        for id in from..end {
            if in_word && re.is_match(&self.odix.headword(id)?) {
                found.push(id);
                continue;
            }
            if in_content {
                let hit = if strip_html { re.is_match(&self.odix.entry_text(id)?) } else { re.is_match(&self.odix.entry_html(id)?) };
                if hit {
                    found.push(id);
                }
            }
        }
        Ok(found)
    }

    /// Entry ids reached through a variant or redirect key that matches `re`,
    /// sorted, without repeats: the word part of a full-text search, beyond the
    /// headwords [`Dict::scan`] checks.
    pub fn scan_variants(&self, re: &regex::Regex) -> anyhow::Result<Vec<u32>> {
        let mut ids = Vec::new();
        self.odix.for_each_variant(|s, id| {
            if re.is_match(s) {
                ids.push(id);
            }
        })?;
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    /// Rows of (variant or redirect key as spelled, entry id) for the keys that match `re`, in key
    /// order, `limit` rows at most.
    pub fn match_variants(&self, re: &regex::Regex, limit: usize) -> anyhow::Result<String> {
        let mut out = String::new();
        let mut rows = 0;
        if limit == 0 {
            return Ok(out);
        }
        self.odix.for_variants_while(|s, id| {
            if re.is_match(s) {
                out.push_str(s);
                out.push(FIELD);
                out.push_str(&id.to_string());
                out.push(ROW);
                rows += 1;
            }
            rows < limit
        })?;
        Ok(out)
    }

    /// Headwords of entries `from..from + count`, separated by ROW.
    pub fn headwords(&self, from: u32, count: u32) -> anyhow::Result<String> {
        let end = from.saturating_add(count).min(self.odix.entry_count());
        let mut out = String::new();
        for id in from..end {
            out.push_str(&self.odix.headword(id)?);
            out.push(ROW);
        }
        Ok(out)
    }
}

/// A row whose fields can't be mistaken for more fields or rows, whatever the author wrote.
fn toc_row(out: &mut String, fields: &[&str]) {
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(FIELD);
        }
        out.extend(f.chars().map(|c| if c == FIELD || c == ROW { ' ' } else { c }));
    }
    out.push(ROW);
}

/// A node as a row of number, entry id ("" for a heading), title, anchor ("" for the entry's start)
/// and flags: 1 when it has nodes below it, 2 when it is open at the start.
fn toc_node_row(out: &mut String, n: &Node) {
    let flags = n.first_child.is_some() as u32 | (n.expanded as u32) << 1;
    toc_row(out, &[&n.number.to_string(), &n.entry.map_or(String::new(), |e| e.to_string()), n.title, n.anchor.unwrap_or_default(), &flags.to_string()]);
}

// ----- background prefetch ---------------------------------------------------

/// Reads the lookup sections of queued files into the page cache, one file at
/// a time on one thread. On the Pixel 6a this took the first keystroke over
/// 100 dictionaries from 73–150 ms to about 2 ms once the reads were done;
/// madvise(WILLNEED) did nothing there, so it reads with pread.
fn prefetcher() -> &'static Mutex<Sender<(PathBuf, Vec<(u64, u64)>)>> {
    static TX: OnceLock<Mutex<Sender<(PathBuf, Vec<(u64, u64)>)>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<(PathBuf, Vec<(u64, u64)>)>();
        std::thread::Builder::new()
            .name("odix-prefetch".into())
            .spawn(move || {
                let mut buf = vec![0u8; 1 << 20];
                while let Ok((path, ranges)) = rx.recv() {
                    let Ok(f) = File::open(&path) else { continue };
                    for (off, len) in ranges {
                        read_range(&f, off, len, &mut buf);
                    }
                }
            })
            .expect("spawn odix-prefetch");
        Mutex::new(tx)
    })
}

#[cfg(unix)]
fn read_range(f: &File, off: u64, len: u64, buf: &mut [u8]) {
    use std::os::unix::fs::FileExt;
    let mut done = 0u64;
    while done < len {
        let n = (len - done).min(buf.len() as u64) as usize;
        match f.read_at(&mut buf[..n], off + done) {
            Ok(0) | Err(_) => break,
            Ok(r) => done += r as u64,
        }
    }
}

#[cfg(windows)]
fn read_range(f: &File, off: u64, len: u64, buf: &mut [u8]) {
    use std::os::windows::fs::FileExt;
    let mut done = 0u64;
    while done < len {
        let n = (len - done).min(buf.len() as u64) as usize;
        match f.seek_read(&mut buf[..n], off + done) {
            Ok(0) | Err(_) => break,
            Ok(r) => done += r as u64,
        }
    }
}

pub fn queue_prefetch(d: &Dict) {
    let _ = prefetcher().lock().unwrap().send((d.path.clone(), d.lookup_ranges()));
}

// ----- conversion --------------------------------------------------------------

/// Converts an MDX file for the app: zstd at `level` (the app uses 9) with 16 KB blocks and a
/// trained ZDIC and no verify pass. Keys ignore exactly the characters in `strip_chars` (none when
/// empty; the MDX's StripKey is not used). `case_mode`: -1 follows the MDX's KeyCaseSensitive,
/// 0 folds case, 1 keeps it. Accents stay. The rules are the ones `odix-cli convert` applies, through the
/// same code. `fts` adds the full-text index;
/// `resources` packs the MDD files (or `<stem>.res.zip` files) and loose files next to the MDX into
/// `<out_dir>/<stem>.res.zip` (otherwise resources stay in the MDD). A contents file that the apps would
/// show for the MDX becomes contents trees ([`odix_tools::toc::find`]). Writes `<out_dir>/<mdx stem>.odix` and returns a JSON report.
#[allow(clippy::too_many_arguments)]
pub fn convert_for_app(mdx: &Path, out_dir: &Path, strip_chars: &str, case_mode: i32, level: i32, fts: bool, resources: bool) -> anyhow::Result<String> {
    let t = Instant::now();
    let mut o = odix_tools::convert::Options::default();
    o.settings.level = level;
    o.settings.block_size = 16 * 1024;
    o.settings.dict_size = 112 * 1024;
    o.settings.fts = fts;
    o.resources = resources;
    o.verify = false;
    o.strip_chars = strip_chars.to_owned();
    o.strip_marks = false;
    o.casefold_from_source = case_mode < 0;
    o.casefold = if case_mode > 0 { CaseFold::None } else { CaseFold::Full };
    o.toc = odix_tools::toc::find(mdx);
    let r = odix_tools::convert::convert(mdx, out_dir, &o)?;
    let size = std::fs::metadata(&r.odix_path).map(|m| m.len()).unwrap_or(0);
    Ok(serde_json::json!({
        "odix_path": r.odix_path.to_string_lossy(),
        "zip_path": r.zip_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "fts": fts,
        "mdx_keys": r.mdx_keys,
        "entries": r.entries,
        "redirects": r.redirects,
        "dangling_redirects": r.dangling_redirects.len(),
        "redirect_hints": r.redirect_hints.len(),
        "anchors": r.anchors,
        "toc": r.toc,
        "key_count": r.build.key_count,
        "empty_key_fallbacks": r.build.empty_key_fallbacks,
        "strip_chars": r.normalization.as_ref().map(|n| n.strip_chars.chars().map(String::from).collect::<Vec<_>>()),
        "casefold": r.normalization.as_ref().map(|n| n.casefold),
        "source_strip_key": r.source_strip_key,
        "odix_bytes": size,
        "level": level,
        "block_size": o.settings.block_size,
        "dict_size": o.settings.dict_size,
        "seconds": t.elapsed().as_secs_f64(),
        "timings": r.timings,
    })
    .to_string())
}

/// Merge into ODIX for the app: `patches` (JSON Lines or MDict source text files) applied
/// to the file at `odix`, which is rebuilt in place. The report is JSON (see
/// [`odix_tools::merge::MergeReport`]). With `strict`, nothing is written when a change is
/// not found or conflicts.
pub fn merge_for_app(odix: &Path, patches: &[PathBuf], resources_add: &[PathBuf], level: i32, backup: bool, force: bool, strict: bool) -> anyhow::Result<String> {
    let mut o = odix_tools::merge::MergeOptions::default();
    o.convert.settings.level = level;
    o.convert.settings.block_size = 16 * 1024;
    o.convert.settings.dict_size = 112 * 1024;
    o.convert.settings.fts = true;
    o.convert.verify = true;
    o.backup = backup;
    o.force = force;
    o.strict = strict;
    o.resources_add = resources_add.to_vec();
    let mut warnings = Vec::new();
    let r = odix_tools::merge::merge(odix, patches, &o, &mut |w| warnings.push(w.to_owned()))?;
    let mut v = serde_json::to_value(&r)?;
    v["warnings"] = serde_json::json!(warnings);
    v["dangling_redirects"] = serde_json::json!(r.build.as_ref().map(|b| b.dangling_redirects.clone()).unwrap_or_default());
    Ok(v.to_string())
}

/// A pattern for [`Dict::scan`], [`Dict::scan_variants`] and [`Dict::match_variants`]: Rust regex syntax, dot matching newlines.
pub fn scan_pattern(pattern: &str, ignore_case: bool) -> anyhow::Result<regex::Regex> {
    Ok(regex::RegexBuilder::new(pattern).case_insensitive(ignore_case).dot_matches_new_line(true).size_limit(32 << 20).build()?)
}

pub mod capi;

// ----- JNI -----------------------------------------------------------------------

fn throw(env: &mut JNIEnv, msg: &str) {
    let _ = env.throw_new("java/lang/RuntimeException", msg);
}

/// Runs `f`, turning errors and panics into a Java RuntimeException.
fn guard<R>(env: &mut JNIEnv, fallback: R, f: impl FnOnce(&mut JNIEnv) -> anyhow::Result<R>) -> R {
    match catch_unwind(AssertUnwindSafe(|| f(env))) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw(env, &format!("ODIX: {e:#}"));
            fallback
        }
        Err(p) => {
            let m = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            throw(env, &format!("ODIX panic: {m}"));
            fallback
        }
    }
}

fn dict<'a>(h: jlong) -> anyhow::Result<&'a Dict> {
    if h == 0 {
        anyhow::bail!("closed dictionary");
    }
    // SAFETY: handles come from `open` and are freed only by `close`; the
    // Kotlin wrapper never calls with a closed handle.
    Ok(unsafe { &*(h as *const Dict) })
}

fn jstr(env: &mut JNIEnv, s: &JString) -> anyhow::Result<String> {
    Ok(env.get_string(s)?.into())
}

/// A string that may be null.
fn jstr_opt(env: &mut JNIEnv, s: &JString) -> anyhow::Result<Option<String>> {
    if s.is_null() {
        return Ok(None);
    }
    jstr(env, s).map(Some)
}

fn ids_arg(env: &mut JNIEnv, ids: &JIntArray) -> anyhow::Result<Vec<u32>> {
    let mut v = vec![0i32; env.get_array_length(ids)? as usize];
    env.get_int_array_region(ids, 0, &mut v)?;
    Ok(v.into_iter().map(|x| x as u32).collect())
}

fn out_str(env: &mut JNIEnv, s: &str) -> anyhow::Result<jstring> {
    Ok(env.new_string(s)?.into_raw())
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_open(mut env: JNIEnv, _c: JClass, path: JString) -> jlong {
    guard(&mut env, 0, |env| {
        let p = jstr(env, &path)?;
        let d = Dict::open(Path::new(&p))?;
        Ok(Box::into_raw(Box::new(d)) as jlong)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_close(_env: JNIEnv, _c: JClass, h: jlong) {
    if h != 0 {
        // SAFETY: see `dict`.
        drop(unsafe { Box::from_raw(h as *mut Dict) });
    }
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entryCount(mut env: JNIEnv, _c: JClass, h: jlong) -> jint {
    guard(&mut env, 0, |_| Ok(dict(h)?.odix.entry_count() as jint))
}

/// The META section as JSON, with the UUID, key count and file format ("ODIX 1.0") added.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_metaJson(mut env: JNIEnv, _c: JClass, h: jlong) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let d = dict(h)?;
        let mut v = serde_json::to_value(&d.odix.meta)?;
        v["uuid"] = d.odix.uuid().into();
        v["key_count"] = d.odix.key_count().into();
        v["format"] = d.odix.header.format_name().into();
        out_str(env, &v.to_string())
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_lookup(mut env: JNIEnv, _c: JClass, h: jlong, q: JString) -> jintArray {
    let r: anyhow::Result<jintArray> = (|| {
        let d = dict(h)?;
        let q = jstr(&mut env, &q)?;
        let ids: Vec<jint> = d.odix.lookup(&q)?.iter().map(|h| h.entry_id as jint).collect();
        let a = env.new_int_array(ids.len() as i32)?;
        env.set_int_array_region(&a, 0, &ids)?;
        Ok(a.into_raw())
    })();
    match r {
        Ok(a) => a,
        Err(e) => {
            throw(&mut env, &format!("ODIX: {e:#}"));
            std::ptr::null_mut()
        }
    }
}

/// Rows of `display, id` for one dictionary.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_matchKeyword(
    mut env: JNIEnv,
    _c: JClass,
    h: jlong,
    q: JString,
    limit: jint,
    exact: jboolean,
) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let d = dict(h)?;
        let q = jstr(env, &q)?;
        let mut out = String::new();
        d.match_rows(&q, limit.max(0) as usize, exact == JNI_TRUE, None, &mut out)?;
        out_str(env, &out)
    })
}

/// Rows of `dictionary index, display, id` for every dictionary in `handles`,
/// in one call: each dictionary gets its own `limit`, as in the MDX search.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_groupMatchKeyword(
    mut env: JNIEnv,
    _c: JClass,
    handles: JLongArray,
    q: JString,
    limit: jint,
    exact: jboolean,
) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let n = env.get_array_length(&handles)? as usize;
        let mut hs = vec![0i64; n];
        env.get_long_array_region(&handles, 0, &mut hs)?;
        let q = jstr(env, &q)?;
        let mut out = String::new();
        for (i, &h) in hs.iter().enumerate() {
            dict(h)?.match_rows(&q, limit.max(0) as usize, exact == JNI_TRUE, Some(i), &mut out)?;
        }
        out_str(env, &out)
    })
}

/// The place in entry `id` that `query` leads to, or "" (see [`odix_core::Odix::anchor`]).
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_anchor(mut env: JNIEnv, _c: JClass, h: jlong, query: JString, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let q = jstr(env, &query)?;
        let s = dict(h)?.odix.anchor(&q, id as u32)?.unwrap_or_default();
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_headword(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.odix.headword(id as u32)?;
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entriesHtml(mut env: JNIEnv, _c: JClass, h: jlong, ids: JIntArray) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let ids = ids_arg(env, &ids)?;
        let s = dict(h)?.entries_html(&ids)?;
        out_str(env, &s)
    })
}

// Pages with the application's additions (docs/page-assembly.md). In Kotlin:
//   external fun page(handle: Long, ids: IntArray, entriesHtml: String?, hostJson: String?): String
//   external fun entriesFragment(handle: Long, ids: IntArray, hostJson: String?): String
//   external fun pagePart(handle: Long, part: String, hostJson: String?): String
//   external fun entriesEvent(ids: IntArray, script: Boolean): String
//   external fun resourcePath(link: String): String?
//   external fun findResourceIgnoringCase(path: String, names: String): String?

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_page(mut env: JNIEnv, _c: JClass, h: jlong, ids: JIntArray, entries_html: JString, host_json: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let (ids, entries, host) = (ids_arg(env, &ids)?, jstr_opt(env, &entries_html)?, jstr_opt(env, &host_json)?);
        let s = dict(h)?.page(&ids, entries.as_deref(), host.as_deref())?;
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entriesFragment(mut env: JNIEnv, _c: JClass, h: jlong, ids: JIntArray, host_json: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let (ids, host) = (ids_arg(env, &ids)?, jstr_opt(env, &host_json)?);
        let s = dict(h)?.entries_fragment(&ids, host.as_deref())?;
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_pagePart(mut env: JNIEnv, _c: JClass, h: jlong, part: JString, host_json: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let (part, host) = (jstr(env, &part)?, jstr_opt(env, &host_json)?);
        let s = dict(h)?.page_part(&part, host.as_deref())?;
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entriesEvent(mut env: JNIEnv, _c: JClass, ids: JIntArray, script: jboolean) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let ids = ids_arg(env, &ids)?;
        out_str(env, &entries_event(&ids, script == JNI_TRUE))
    })
}

/// Null when the link is not to a resource.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_resourcePath(mut env: JNIEnv, _c: JClass, link: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let link = jstr(env, &link)?;
        resource::resource_path(&link).map_or(Ok(std::ptr::null_mut()), |p| out_str(env, &p))
    })
}

/// Null when no name matches; throws when several do.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_findResourceIgnoringCase(mut env: JNIEnv, _c: JClass, path: JString, names: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let (path, names) = (jstr(env, &path)?, jstr(env, &names)?);
        find_resource_ignoring_case(&path, &names)?.map_or(Ok(std::ptr::null_mut()), |n| out_str(env, n))
    })
}

/// Rows of (root node, name); "" when the file has no contents trees.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_tocTrees(mut env: JNIEnv, _c: JClass, h: jlong) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.toc_trees()?;
        out_str(env, &s)
    })
}

/// Rows of (node, entry id, title, anchor, flags): see [`toc_node_row`].
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_tocChildren(mut env: JNIEnv, _c: JClass, h: jlong, node: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.toc_children(node as u32)?;
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_tocPath(mut env: JNIEnv, _c: JClass, h: jlong, node: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.toc_path(node as u32)?;
        out_str(env, &s)
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_tocNodesOfEntry(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jintArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let nodes = dict(h)?.toc_nodes_of_entry(id as u32)?;
        int_array(env, &nodes)
    })
}

/// -1 when no node has the slug.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_tocNodeOfSlug(mut env: JNIEnv, _c: JClass, h: jlong, link: JString) -> jint {
    guard(&mut env, -1, |env| {
        let link = jstr(env, &link)?;
        Ok(dict(h)?.toc_node_of_slug(&link)?.map_or(-1, |n| n as jint))
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_prefetch(mut env: JNIEnv, _c: JClass, h: jlong) {
    guard(&mut env, (), |_| {
        queue_prefetch(dict(h)?);
        Ok(())
    })
}

#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_convert(
    mut env: JNIEnv,
    _c: JClass,
    mdx: JString,
    out_dir: JString,
    strip_chars: JString,
    case_mode: jint,
    level: jint,
    fts: jboolean,
    resources: jboolean,
) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let mdx = jstr(env, &mdx)?;
        let out_dir = jstr(env, &out_dir)?;
        let strip = jstr(env, &strip_chars)?;
        let rep = convert_for_app(
            Path::new(&mdx),
            Path::new(&out_dir),
            &strip,
            case_mode,
            level,
            fts == JNI_TRUE,
            resources == JNI_TRUE,
        )?;
        out_str(env, &rep)
    })
}

fn paths(s: &str) -> Vec<PathBuf> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

/// Merge into ODIX (see [`merge_for_app`]). `patches` and `resourcesAdd` hold one path per
/// line. Close the dictionary's handles after this returns and open the file again.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_merge(
    mut env: JNIEnv,
    _c: JClass,
    odix: JString,
    patches: JString,
    resources_add: JString,
    level: jint,
    backup: jboolean,
    force: jboolean,
    strict: jboolean,
) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let odix = jstr(env, &odix)?;
        let patches = paths(&jstr(env, &patches)?);
        let res = paths(&jstr(env, &resources_add)?);
        let rep = merge_for_app(Path::new(&odix), &patches, &res, level, backup == JNI_TRUE, force == JNI_TRUE, strict == JNI_TRUE)?;
        out_str(env, &rep)
    })
}

/// The items of the author's own data (USER) as a JSON array of `{"name", "size", "stored"}`.
pub fn user_items_json(o: &Odix) -> anyhow::Result<String> {
    let v: Vec<_> = o.user_items()?.iter().map(|i| serde_json::json!({"name": i.name, "size": i.size, "stored": i.stored_len})).collect();
    Ok(serde_json::to_string(&v)?)
}

/// The author's own data (USER): its items as JSON, see [`user_items_json`].
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_userItemsJson(mut env: JNIEnv, _c: JClass, h: jlong) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = user_items_json(&dict(h)?.odix)?;
        out_str(env, &s)
    })
}

/// One item of the author's own data, or null when there is no item of that name.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_userItem(mut env: JNIEnv, _c: JClass, h: jlong, name: JString) -> jbyteArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let n = jstr(env, &name)?;
        match dict(h)?.odix.user_item(&n)? {
            None => Ok(std::ptr::null_mut()),
            Some(b) => Ok(env.byte_array_from_slice(&b)?.into_raw()),
        }
    })
}

/// The `base_hash` of an entry, for an edit's JSON Lines change.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entryHash(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = odix_tools::merge::entry_hash(&dict(h)?.odix, id as u32)?;
        out_str(env, &s)
    })
}

fn int_array(env: &mut JNIEnv, ids: &[u32]) -> anyhow::Result<jintArray> {
    let v: Vec<jint> = ids.iter().map(|&x| x as jint).collect();
    let a = env.new_int_array(v.len() as i32)?;
    env.set_int_array_region(&a, 0, &v)?;
    Ok(a.into_raw())
}

/// A word folded by the dictionary's key normalization, as its keys are.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_normalize(mut env: JNIEnv, _c: JClass, h: jlong, s: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = jstr(env, &s)?;
        let n = dict(h)?.odix.normalize(&s);
        out_str(env, &n)
    })
}

/// The entry body as HTML, without the page head.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entryHtml(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.odix.entry_html(id as u32)?;
        out_str(env, &s)
    })
}

/// Which entry this is, to find it again in a later build: one row (see [`Dict::entry_ref`]).
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entryRef(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.entry_ref(id as u32)?;
        out_str(env, &s)
    })
}

/// What became of the entry of an `entryRef` row, and an entry id (see [`Dict::find_entry`]); the id
/// is -1 when the entry is gone.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_findEntry(mut env: JNIEnv, _c: JClass, h: jlong, row: JString) -> jintArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let row = jstr(env, &row)?;
        let (state, id) = dict(h)?.find_entry(&row)?;
        int_array(env, &[state as u32, id.unwrap_or(u32::MAX)])
    })
}

/// The entry as it is stored, in the dictionary's own content type.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entrySource(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.odix.entry_source(id as u32)?;
        out_str(env, &s)
    })
}

/// The entry's text, as search sees it.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entryText(mut env: JNIEnv, _c: JClass, h: jlong, id: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.odix.entry_text(id as u32)?;
        out_str(env, &s)
    })
}

/// `entriesHtml` of one entry with another text (see [`Dict::entries_html_with`]). `headword` may be null.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_entriesHtmlWith(mut env: JNIEnv, _c: JClass, h: jlong, id: jint, headword: JString, source: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let (headword, source) = (jstr_opt(env, &headword)?, jstr(env, &source)?);
        let s = dict(h)?.entries_html_with(id as u32, headword.as_deref(), &source)?;
        out_str(env, &s)
    })
}

/// Null when `source` can be an entry of the dictionary, else what is wrong with it.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_checkSource(mut env: JNIEnv, _c: JClass, h: jlong, headword: JString, source: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let (headword, source) = (jstr(env, &headword)?, jstr(env, &source)?);
        dict(h)?.check_source(&headword, &source)?.map_or(Ok(std::ptr::null_mut()), |e| out_str(env, &e))
    })
}

/// An entry in JSON laid out for an editor; throws when it isn't one.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_formatJson(mut env: JNIEnv, _c: JClass, text: JString, indent: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let text = jstr(env, &text)?;
        out_str(env, &format_json(&text, indent)?)
    })
}

/// Full-text search through the file's index: entry ids, best first. Empty
/// when the file has no full-text index.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_search(mut env: JNIEnv, _c: JClass, h: jlong, q: JString, limit: jint) -> jintArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let q = jstr(env, &q)?;
        let ids: Vec<u32> = dict(h)?.odix.search(&q, limit.max(0) as usize)?.into_iter().map(|(id, _)| id).collect();
        int_array(env, &ids)
    })
}

/// Entry ids in `from..from + count` matching the regular expression
/// `pattern` (Rust regex syntax) in the headword (`inWord`) or the content
/// (`inContent`, as text when `stripHtml`). The caller walks the dictionary in
/// chunks so it can show progress and stop.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_scan(
    mut env: JNIEnv,
    _c: JClass,
    h: jlong,
    from: jint,
    count: jint,
    pattern: JString,
    ignore_case: jboolean,
    in_word: jboolean,
    in_content: jboolean,
    strip_html: jboolean,
) -> jintArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let p = jstr(env, &pattern)?;
        let re = scan_pattern(&p, ignore_case == JNI_TRUE)?;
        let ids = dict(h)?.scan(from.max(0) as u32, count.max(0) as u32, &re, in_word == JNI_TRUE, in_content == JNI_TRUE, strip_html == JNI_TRUE)?;
        int_array(env, &ids)
    })
}

/// Entry ids reached through a variant or redirect key matching `pattern`
/// (see `scan`), sorted. Redirect keys of the source are variant keys in ODIX.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_scanVariants(
    mut env: JNIEnv,
    _c: JClass,
    h: jlong,
    pattern: JString,
    ignore_case: jboolean,
) -> jintArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let p = jstr(env, &pattern)?;
        let re = scan_pattern(&p, ignore_case == JNI_TRUE)?;
        let ids = dict(h)?.scan_variants(&re)?;
        int_array(env, &ids)
    })
}

/// Checks that `pattern` compiles as a Rust regex: null if it does, else the error.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_checkPattern(mut env: JNIEnv, _c: JClass, pattern: JString) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let p = jstr(env, &pattern)?;
        match regex::Regex::new(&p) {
            Ok(_) => Ok(std::ptr::null_mut()),
            Err(e) => out_str(env, &e.to_string()),
        }
    })
}

/// Headwords of entries `from..from + count`, separated by U+001E.
#[no_mangle]
pub extern "system" fn Java_cn_jimex_dict_engine_odix_OdixNative_headwords(mut env: JNIEnv, _c: JClass, h: jlong, from: jint, count: jint) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let s = dict(h)?.headwords(from.max(0) as u32, count.max(0) as u32)?;
        out_str(env, &s)
    })
}
