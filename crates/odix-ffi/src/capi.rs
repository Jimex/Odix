//! The C API: the same calls as the JNI functions, for any language that can
//! call C (C, C++, C# through P/Invoke, ...). The declarations are in
//! `include/odix.h`.
//!
//! - Strings in and out are UTF-8 and NUL-terminated.
//! - A dictionary is an opaque `OdixDict*` from [`odix_open`], freed by
//!   [`odix_close`]. A handle may be used from several threads at once.
//! - Strings returned are the caller's: free them with [`odix_free_string`].
//!   Entry id arrays come back through `ids`/`len` out parameters: free them
//!   with [`odix_free_ids`]. Byte arrays ([`odix_user_item`]) likewise, freed
//!   with [`odix_free_bytes`].
//! - On failure, calls that return a pointer return NULL and calls that return
//!   an `int32_t` return -1; [`odix_last_error`] then gives the message.
//! - Rows are as in the JNI functions: fields separated by U+001F, rows ended
//!   by U+001E.

// The functions take raw pointers from C, which has no `unsafe`: each checks
// for null and relies on the contract above, as the JNI functions do.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::RefCell;
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use crate::Dict;

// Handles are shared across threads (the header says so): make sure that holds.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Dict>();
};

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_error(msg: String) {
    let c = CString::new(msg.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = c);
}

/// Runs `f`, storing an error or panic for [`odix_last_error`] and returning `fallback` then.
fn guard<R>(fallback: R, f: impl FnOnce() -> anyhow::Result<R>) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            set_error(format!("ODIX: {e:#}"));
            fallback
        }
        Err(p) => {
            let m = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            set_error(format!("ODIX panic: {m}"));
            fallback
        }
    }
}

fn dict<'a>(d: *const Dict) -> anyhow::Result<&'a Dict> {
    if d.is_null() {
        anyhow::bail!("closed dictionary");
    }
    // SAFETY: handles come from `odix_open` and are freed only by `odix_close`.
    Ok(unsafe { &*d })
}

fn arg<'a>(s: *const c_char, name: &str) -> anyhow::Result<&'a str> {
    if s.is_null() {
        anyhow::bail!("{name} is null");
    }
    // SAFETY: the caller passes a NUL-terminated string.
    unsafe { CStr::from_ptr(s) }.to_str().map_err(|_| anyhow::anyhow!("{name} is not UTF-8"))
}

/// An argument that may be NULL.
fn opt_arg<'a>(s: *const c_char, name: &str) -> anyhow::Result<Option<&'a str>> {
    if s.is_null() {
        return Ok(None);
    }
    arg(s, name).map(Some)
}

fn out(s: String) -> *mut c_char {
    let s = if s.contains('\0') { s.replace('\0', " ") } else { s };
    CString::new(s).unwrap_or_default().into_raw()
}

fn out_ids(ids: Vec<u32>, ids_out: *mut *mut u32, len_out: *mut usize) -> anyhow::Result<i32> {
    if ids_out.is_null() || len_out.is_null() {
        anyhow::bail!("ids or len is null");
    }
    let b = ids.into_boxed_slice();
    // SAFETY: both out pointers were checked above.
    unsafe {
        *len_out = b.len();
        *ids_out = Box::into_raw(b) as *mut u32;
    }
    Ok(0)
}

fn ids_arg<'a>(ids: *const u32, len: usize) -> anyhow::Result<&'a [u32]> {
    if len == 0 {
        return Ok(&[]);
    }
    if ids.is_null() {
        anyhow::bail!("ids is null");
    }
    // SAFETY: the caller passes `len` ids.
    Ok(unsafe { std::slice::from_raw_parts(ids, len) })
}

fn paths(s: &str) -> Vec<PathBuf> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

/// The message of the last failed call on this thread; valid until the next
/// failing call on it. Not to be freed.
#[no_mangle]
pub extern "C" fn odix_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// The library's version, such as "0.1.0". Not to be freed.
#[no_mangle]
pub extern "C" fn odix_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

#[no_mangle]
pub extern "C" fn odix_free_string(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: strings come from `out`.
        drop(unsafe { CString::from_raw(s) });
    }
}

#[no_mangle]
pub extern "C" fn odix_free_ids(ids: *mut u32, len: usize) {
    if !ids.is_null() {
        // SAFETY: arrays come from `out_ids` with this length.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ids, len)) });
    }
}

/// Opens an ODIX file. NULL if it is missing or not an ODIX file.
#[no_mangle]
pub extern "C" fn odix_open(path: *const c_char) -> *mut Dict {
    guard(std::ptr::null_mut(), || {
        let d = Dict::open(Path::new(arg(path, "path")?))?;
        Ok(Box::into_raw(Box::new(d)))
    })
}

#[no_mangle]
pub extern "C" fn odix_close(d: *mut Dict) {
    if !d.is_null() {
        // SAFETY: see `dict`.
        drop(unsafe { Box::from_raw(d) });
    }
}

/// Number of entries, or -1.
#[no_mangle]
pub extern "C" fn odix_entry_count(d: *const Dict) -> i64 {
    guard(-1, || Ok(dict(d)?.odix.entry_count() as i64))
}

/// The META section as JSON, with `uuid`, `key_count` and `format` ("ODIX 1.0") added.
#[no_mangle]
pub extern "C" fn odix_meta_json(d: *const Dict) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let d = dict(d)?;
        let mut v = serde_json::to_value(&d.odix.meta)?;
        v["uuid"] = d.odix.uuid().into();
        v["key_count"] = d.odix.key_count().into();
        v["format"] = d.odix.header.format_name().into();
        Ok(out(v.to_string()))
    })
}

/// Entry ids whose key equals the normalized query; entries whose headword is the query as typed first.
#[no_mangle]
pub extern "C" fn odix_lookup(d: *const Dict, query: *const c_char, ids: *mut *mut u32, len: *mut usize) -> i32 {
    guard(-1, || {
        let found = dict(d)?.odix.lookup(arg(query, "query")?)?.iter().map(|h| h.entry_id).collect();
        out_ids(found, ids, len)
    })
}

/// The place in entry `id` that `query` leads to: the `id` of an element there, as the source wrote
/// it; "" when the entry opens at its start. `query` is what was looked up, or the display name of
/// the row chosen.
#[no_mangle]
pub extern "C" fn odix_anchor(d: *const Dict, query: *const c_char, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.odix.anchor(arg(query, "query")?, id)?.unwrap_or_default())))
}

/// Rows of (display headword, entry id) for keys starting with the query, or equal to it when `exact`.
/// `limit` counts rows.
#[no_mangle]
pub extern "C" fn odix_match_keyword(d: *const Dict, query: *const c_char, limit: i32, exact: i32) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let mut s = String::new();
        dict(d)?.match_rows(arg(query, "query")?, limit.max(0) as usize, exact != 0, None, &mut s)?;
        Ok(out(s))
    })
}

/// Rows of (index in `dicts`, display headword, entry id): [`odix_match_keyword`] over `n` dictionaries in one call.
#[no_mangle]
pub extern "C" fn odix_group_match_keyword(dicts: *const *const Dict, n: usize, query: *const c_char, limit: i32, exact: i32) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let q = arg(query, "query")?;
        let hs: &[*const Dict] = if n == 0 {
            &[]
        } else if dicts.is_null() {
            anyhow::bail!("dicts is null")
        } else {
            // SAFETY: the caller passes `n` handles.
            unsafe { std::slice::from_raw_parts(dicts, n) }
        };
        let mut s = String::new();
        for (i, &h) in hs.iter().enumerate() {
            dict(h)?.match_rows(q, limit.max(0) as usize, exact != 0, Some(i), &mut s)?;
        }
        Ok(out(s))
    })
}

#[no_mangle]
pub extern "C" fn odix_headword(d: *const Dict, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.odix.headword(id)?)))
}

/// Headwords of entries `from..from + count`, each ended by U+001E.
#[no_mangle]
pub extern "C" fn odix_headwords(d: *const Dict, from: u32, count: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.headwords(from, count)?)))
}

/// The entries' HTML: the dictionary's shared page head, then each entry with its header and footer.
#[no_mangle]
pub extern "C" fn odix_entries_html(d: *const Dict, ids: *const u32, len: usize) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.entries_html(ids_arg(ids, len)?)?)))
}

/// One entry's body as HTML, without the page head, header or footer.
#[no_mangle]
pub extern "C" fn odix_entry_html(d: *const Dict, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.odix.entry_html(id)?)))
}

/// A whole page with the application's additions (`host_json`, a [`odix_core::HostPage`]; NULL for
/// none). `entries_html` is NULL for the file's own entries, or a finished entries fragment, which
/// goes in as it is.
#[no_mangle]
pub extern "C" fn odix_page(d: *const Dict, ids: *const u32, len: usize, entries_html: *const c_char, host_json: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.page(ids_arg(ids, len)?, opt_arg(entries_html, "entries_html")?, opt_arg(host_json, "host_json")?)?)))
}

/// The entries, each in its header and footer, with links mapped and the host's `entry_start` and
/// `entry_end` around it; without the page head.
#[no_mangle]
pub extern "C" fn odix_entries_fragment(d: *const Dict, ids: *const u32, len: usize, host_json: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.entries_fragment(ids_arg(ids, len)?, opt_arg(host_json, "host_json")?)?)))
}

/// The dictionary's `page_head`, `body_header` or `body_footer`, filled in and with links mapped.
#[no_mangle]
pub extern "C" fn odix_page_part(d: *const Dict, part: *const c_char, host_json: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.page_part(arg(part, "part")?, opt_arg(host_json, "host_json")?)?)))
}

/// The standard `odix:entries` event: a `<script>` that dispatches it once the document has
/// loaded, or JavaScript that dispatches it when run.
#[no_mangle]
pub extern "C" fn odix_entries_event(ids: *const u32, len: usize, script: i32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(crate::entries_event(ids_arg(ids, len)?, script != 0))))
}

/// The path in the resource ZIP that a link names; NULL when it is not to a resource.
#[no_mangle]
pub extern "C" fn odix_resource_path(link: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let link = arg(link, "link")?;
        Ok(out(odix_core::resource::resource_path(link).ok_or_else(|| anyhow::anyhow!("not a resource link: {link:?}"))?))
    })
}

/// Looks for a path without regard to case among names separated by U+001E: 0 with the name in
/// `found`, 1 when there is none, -1 on failure, also when several names match.
#[no_mangle]
pub extern "C" fn odix_find_resource_ignoring_case(path: *const c_char, names: *const c_char, found: *mut *mut c_char) -> i32 {
    guard(-1, || {
        if found.is_null() {
            anyhow::bail!("found is null");
        }
        let name = crate::find_resource_ignoring_case(arg(path, "path")?, arg(names, "names")?)?;
        // SAFETY: checked above.
        unsafe { *found = name.map_or(std::ptr::null_mut(), |n| out(n.to_owned())) };
        Ok(if name.is_some() { 0 } else { 1 })
    })
}

/// The contents trees as rows of (root node, name); "" when the file has none.
#[no_mangle]
pub extern "C" fn odix_toc_trees(d: *const Dict) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.toc_trees()?)))
}

/// The nodes directly below `node` as rows of (node, entry id or "", title, anchor or "", flags).
#[no_mangle]
pub extern "C" fn odix_toc_children(d: *const Dict, node: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.toc_children(node)?)))
}

/// The way to `node` in the same rows, from the root of its tree to itself.
#[no_mangle]
pub extern "C" fn odix_toc_path(d: *const Dict, node: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.toc_path(node)?)))
}

/// The nodes that open entry `id`, in order. None when the file has no contents trees.
#[no_mangle]
pub extern "C" fn odix_toc_nodes_of_entry(d: *const Dict, id: u32, nodes: *mut *mut u32, len: *mut usize) -> i32 {
    guard(-1, || out_ids(dict(d)?.toc_nodes_of_entry(id)?, nodes, len))
}

/// The node of a link `toc://slug`: 0 with it in `node`, 1 when no node has the slug, -1 on failure.
#[no_mangle]
pub extern "C" fn odix_toc_node_of_slug(d: *const Dict, link: *const c_char, node: *mut u32) -> i32 {
    guard(-1, || {
        if node.is_null() {
            anyhow::bail!("node is null");
        }
        let found = dict(d)?.toc_node_of_slug(arg(link, "link")?)?;
        if let Some(n) = found {
            // SAFETY: checked above.
            unsafe { *node = n };
        }
        Ok(if found.is_some() { 0 } else { 1 })
    })
}

/// Queues a background read of the sections a lookup touches, so the first keystroke does not wait for storage.
#[no_mangle]
pub extern "C" fn odix_prefetch(d: *const Dict) {
    guard((), || {
        crate::queue_prefetch(dict(d)?);
        Ok(())
    })
}

/// `text` folded by the dictionary's key normalization, as its keys are.
#[no_mangle]
pub extern "C" fn odix_normalize(d: *const Dict, text: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.odix.normalize(arg(text, "text")?))))
}

/// Full-text search through the file's own index: entry ids, best first. None when the file has no index.
#[no_mangle]
pub extern "C" fn odix_search(d: *const Dict, query: *const c_char, limit: i32, ids: *mut *mut u32, len: *mut usize) -> i32 {
    guard(-1, || {
        let found = dict(d)?.odix.search(arg(query, "query")?, limit.max(0) as usize)?.into_iter().map(|(id, _)| id).collect();
        out_ids(found, ids, len)
    })
}

/// Entry ids in `from..from + count` matching `pattern` (Rust regex syntax, dot matches newlines) in the
/// headword (`in_word`) or the content (`in_content`; its text when `strip_html`). Call it chunk by chunk
/// to show progress and stop early.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn odix_scan(
    d: *const Dict,
    from: u32,
    count: u32,
    pattern: *const c_char,
    ignore_case: i32,
    in_word: i32,
    in_content: i32,
    strip_html: i32,
    ids: *mut *mut u32,
    len: *mut usize,
) -> i32 {
    guard(-1, || {
        let re = crate::scan_pattern(arg(pattern, "pattern")?, ignore_case != 0)?;
        let found = dict(d)?.scan(from, count, &re, in_word != 0, in_content != 0, strip_html != 0)?;
        out_ids(found, ids, len)
    })
}

/// Sorted entry ids reached through a variant or redirect key matching `pattern` (as in [`odix_scan`]).
#[no_mangle]
pub extern "C" fn odix_scan_variants(d: *const Dict, pattern: *const c_char, ignore_case: i32, ids: *mut *mut u32, len: *mut usize) -> i32 {
    guard(-1, || {
        let re = crate::scan_pattern(arg(pattern, "pattern")?, ignore_case != 0)?;
        out_ids(dict(d)?.scan_variants(&re)?, ids, len)
    })
}

/// Rows of (redirect as spelled in the source, entry id) for the variant and redirect keys matching
/// `pattern` (as in [`odix_scan`]), in key order. `limit` counts rows. Headwords are not among them.
#[no_mangle]
pub extern "C" fn odix_match_variants(d: *const Dict, pattern: *const c_char, ignore_case: i32, limit: i32) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let re = crate::scan_pattern(arg(pattern, "pattern")?, ignore_case != 0)?;
        Ok(out(dict(d)?.match_variants(&re, limit.max(0) as usize)?))
    })
}

/// NULL if `pattern` is a valid Rust regex, else the compiler's message (free it).
#[no_mangle]
pub extern "C" fn odix_check_pattern(pattern: *const c_char) -> *mut c_char {
    match arg(pattern, "pattern").map(regex::Regex::new) {
        Ok(Ok(_)) => std::ptr::null_mut(),
        Ok(Err(e)) => out(e.to_string()),
        Err(e) => out(e.to_string()),
    }
}

/// Converts an MDX file to `<out_dir>/<mdx name>.odix` and returns a JSON report (see the JNI `convert`).
/// Keys ignore exactly the characters in `strip_chars`. `case_mode`: -1 follows the MDX's KeyCaseSensitive,
/// 0 folds case, 1 keeps it. `fts` adds a full-text index; `resources` packs the MDD files and the loose
/// files next to the MDX into `<out_dir>/<mdx name>.res.zip`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn odix_convert(
    mdx: *const c_char,
    out_dir: *const c_char,
    strip_chars: *const c_char,
    case_mode: i32,
    level: i32,
    fts: i32,
    resources: i32,
) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let rep = crate::convert_for_app(
            Path::new(arg(mdx, "mdx")?),
            Path::new(arg(out_dir, "out_dir")?),
            arg(strip_chars, "strip_chars")?,
            case_mode,
            level,
            fts != 0,
            resources != 0,
        )?;
        Ok(out(rep))
    })
}

/// Applies patch files (`patches`: one path per line) to `odix` and rebuilds it in place; see the JNI `merge`.
/// Close every handle of the file afterwards and open it again.
#[no_mangle]
pub extern "C" fn odix_merge(
    odix: *const c_char,
    patches: *const c_char,
    resources_add: *const c_char,
    level: i32,
    backup: i32,
    force: i32,
    strict: i32,
) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let rep = crate::merge_for_app(
            Path::new(arg(odix, "odix")?),
            &paths(arg(patches, "patches")?),
            &paths(arg(resources_add, "resources_add")?),
            level,
            backup != 0,
            force != 0,
            strict != 0,
        )?;
        Ok(out(rep))
    })
}

/// The `base_hash` of an entry: XXH3-64 of its HTML, or of the stored entry for JSON, as 16
/// lowercase hex digits.
#[no_mangle]
pub extern "C" fn odix_entry_hash(d: *const Dict, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(odix_tools::merge::entry_hash(&dict(d)?.odix, id)?)))
}

/// Which entry this is, to find it again in a later build of the dictionary: one row of headword,
/// `base_hash`, occurrence and hint.
#[no_mangle]
pub extern "C" fn odix_entry_ref(d: *const Dict, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.entry_ref(id)?)))
}

/// The entry of an [`odix_entry_ref`] row: 0 with its id, 1 with the id of the entry in its place
/// when its text changed, 2 when its headword is gone (`id` stays as it was), -1 on failure.
#[no_mangle]
pub extern "C" fn odix_find_entry(d: *const Dict, entry_ref: *const c_char, id: *mut u32) -> i32 {
    guard(-1, || {
        if id.is_null() {
            anyhow::bail!("id is null");
        }
        let (state, found) = dict(d)?.find_entry(arg(entry_ref, "entry_ref")?)?;
        if let Some(x) = found {
            // SAFETY: checked above.
            unsafe { *id = x };
        }
        Ok(state)
    })
}

/// The entry as it is stored, in the dictionary's own content type.
#[no_mangle]
pub extern "C" fn odix_entry_source(d: *const Dict, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.odix.entry_source(id)?)))
}

/// The entry's text, as search sees it.
#[no_mangle]
pub extern "C" fn odix_entry_text(d: *const Dict, id: u32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.odix.entry_text(id)?)))
}

/// What [`odix_entries_html`] gives for entry `id` if its text were `source`: a user's edit.
/// `headword` may be NULL for the entry's own.
#[no_mangle]
pub extern "C" fn odix_entries_html_with(d: *const Dict, id: u32, headword: *const c_char, source: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(dict(d)?.entries_html_with(id, opt_arg(headword, "headword")?, arg(source, "source")?)?)))
}

/// NULL when `source` can be an entry of the dictionary, else what is wrong with it (free it).
#[no_mangle]
pub extern "C" fn odix_check_source(d: *const Dict, headword: *const c_char, source: *const c_char) -> *mut c_char {
    // A failure is a message too: NULL would say that the text is fine.
    let r = catch_unwind(AssertUnwindSafe(|| dict(d)?.check_source(arg(headword, "headword")?, arg(source, "source")?)));
    match r {
        Ok(Ok(None)) => std::ptr::null_mut(),
        Ok(Ok(Some(e))) => out(e),
        Ok(Err(e)) => out(format!("ODIX: {e:#}")),
        Err(_) => out("ODIX panic".into()),
    }
}

/// An entry in JSON laid out for an editor, `indent` spaces for each level. NULL when it isn't one.
#[no_mangle]
pub extern "C" fn odix_format_json(text: *const c_char, indent: i32) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(crate::format_json(arg(text, "text")?, indent)?)))
}

#[no_mangle]
pub extern "C" fn odix_free_bytes(data: *mut u8, len: usize) {
    if !data.is_null() {
        // SAFETY: arrays come from `odix_user_item` with this length.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, len)) });
    }
}

/// The items of the author's own data (USER) as a JSON array of `{"name", "size", "stored"}`,
/// in name order; `[]` when the file has none.
#[no_mangle]
pub extern "C" fn odix_user_items(d: *const Dict) -> *mut c_char {
    guard(std::ptr::null_mut(), || Ok(out(crate::user_items_json(&dict(d)?.odix)?)))
}

/// One item of the author's own data: 0 with its bytes in `data`/`len` (free them with
/// `odix_free_bytes`), 1 when there is no item of that name, -1 on failure.
#[no_mangle]
pub extern "C" fn odix_user_item(d: *const Dict, name: *const c_char, data: *mut *mut u8, len: *mut usize) -> i32 {
    guard(-1, || {
        if data.is_null() || len.is_null() {
            anyhow::bail!("data or len is null");
        }
        let Some(bytes) = dict(d)?.odix.user_item(arg(name, "name")?)? else {
            return Ok(1);
        };
        let b = bytes.into_owned().into_boxed_slice();
        // SAFETY: both out pointers were checked above.
        unsafe {
            *len = b.len();
            *data = Box::into_raw(b) as *mut u8;
        }
        Ok(0)
    })
}
