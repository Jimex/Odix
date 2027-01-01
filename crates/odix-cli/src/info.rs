//! `odix-cli info`: what is in an ODIX file, without decoding the entries.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use odix_core::format::resource_zip_uuid;
use odix_core::Odix;
use odix_tools::resources::zip_comment;

use crate::mb;

#[derive(clap::Args)]
pub struct Args {
    odix: PathBuf,
    /// Print everything as JSON.
    #[arg(long)]
    json: bool,
}

/// The resource ZIPs a dictionary uses: the ones META lists, or `<name>.res.zip` (or the older
/// `<name>.zip`) beside it.
pub fn resource_zips(path: &Path, odix: &Odix) -> Vec<PathBuf> {
    if odix.meta.resources.is_empty() {
        return odix_tools::resources::default_res_zip(path).into_iter().collect();
    }
    odix.meta.resources.iter().map(|r| path.with_file_name(r)).collect()
}

/// (path, exists, bytes, comment UUID)
fn zip_facts(path: &Path, odix: &Odix) -> Vec<(PathBuf, bool, u64, Option<String>)> {
    resource_zips(path, odix)
        .into_iter()
        .map(|p| {
            let len = std::fs::metadata(&p).map(|m| m.len()).ok();
            let uuid = zip_comment(&p).ok().and_then(|c| resource_zip_uuid(&c).map(str::to_owned));
            (p, len.is_some(), len.unwrap_or(0), uuid)
        })
        .collect()
}

/// The name of each contents tree and how many nodes it has.
fn toc_facts(odix: &Odix) -> Result<Vec<(String, u32)>> {
    let Some(t) = odix.toc()? else { return Ok(Vec::new()) };
    let trees = t.trees().collect::<Result<Vec<_>, _>>()?;
    // The nodes of a tree are between its root and the next one.
    let end = |i: usize| trees.get(i + 1).map_or(t.node_count(), |x| x.root);
    Ok(trees.iter().enumerate().map(|(i, x)| (x.name.to_owned(), end(i).saturating_sub(x.root + 1))).collect())
}

pub fn run(a: Args) -> Result<()> {
    let odix = Odix::open(&a.odix).with_context(|| format!("opening {}", a.odix.display()))?;
    let h = &odix.header;
    let m = &odix.meta;
    let file_bytes = std::fs::metadata(&a.odix)?.len();
    let zips = zip_facts(&a.odix, &odix);
    let uuid = odix.uuid();

    if a.json {
        let tmpl = odix.templates()?;
        let v = serde_json::json!({
            "file": a.odix, "bytes": file_bytes, "format": h.format_name(), "flags": h.flags,
            "uuid": uuid, "entries": h.entry_count, "keys": h.key_count,
            "anchors": odix.anchor_count(),
            "blocks": odix.block_count(),
            "sections": odix.sections.iter().map(|s| serde_json::json!({
                "name": s.name(), "offset": s.offset, "length": s.length, "flags": s.flags,
            })).collect::<Vec<_>>(),
            "meta": m,
            "user_data": odix.user_items()?.iter().map(|i| serde_json::json!({
                "name": i.name, "size": i.size, "stored": i.stored_len,
            })).collect::<Vec<_>>(),
            "toc": toc_facts(&odix)?.iter().map(|(name, nodes)| serde_json::json!({ "title": name, "nodes": nodes })).collect::<Vec<_>>(),
            "templates": odix_tools::templates::PARTS.iter()
                .map(|n| (n.to_string(), serde_json::Value::from(odix_tools::templates::part(tmpl, n).as_str())))
                .collect::<serde_json::Map<_, _>>(),
            "views": odix.views()?.map(|v| v.0),
            "resource_zips": zips.iter().map(|(p, e, b, u)| serde_json::json!({
                "path": p, "exists": e, "bytes": b, "uuid": u,
                "uuid_matches": u.as_deref().map(|u| u.eq_ignore_ascii_case(&uuid)),
            })).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }

    println!("{}", a.odix.display());
    println!("  format        {} (flags {:#x}), {}", h.format_name(), h.flags, mb(file_bytes));
    println!("  uuid          {uuid}");
    println!("  title         {}", m.title);
    if !m.description.is_empty() {
        let d: String = m.description.chars().take(200).collect();
        let more = if m.description.chars().count() > 200 { "…" } else { "" };
        println!("  description   {}{more}", d.replace('\n', " "));
    }
    if !m.languages.is_empty() {
        println!("  languages     {}", m.languages.join(", "));
    }
    if let Some(x) = &m.author {
        println!("  author        {x}");
    }
    if let Some(x) = &m.licence {
        println!("  licence       {x}");
    }
    println!("  content       {:?}{}", m.content, if m.compact_styles.is_empty() { String::new() } else { format!(", {} compact styles", m.compact_styles.len()) });
    if let Some(v) = odix.views()? {
        println!("  views         {}", v.0.iter().map(|(n, t)| format!("{n} ({} bytes)", t.len())).collect::<Vec<_>>().join(", "));
    }
    if let Some(j) = &m.json {
        println!("  JSON rules    {}, {}", j.rules, j.views);
        for (name, list) in [("no_search", &j.no_search), ("markup", &j.markup), ("words", &j.words)] {
            if !list.is_empty() {
                println!("    {name:<11} {}", list.join("  "));
            }
        }
    }
    println!("  entries       {} ({} pages), {} keys, {} blocks", h.entry_count, m.page_count, h.key_count, odix.block_count());
    if odix.anchor_count() > 0 {
        println!("  anchors       {} redirects to a place in an entry", odix.anchor_count());
    }
    let n = &m.normalization;
    println!(
        "  keys          {}: ignore {}; casefold {:?}, strip marks {}, NFKC {}, collapse spaces {}",
        n.name, odix_core::normalize::describe_chars(&n.strip_chars), n.casefold, n.strip_marks, n.nfkc, n.collapse_whitespace
    );
    match &m.fts {
        Some(f) => println!("  full-text     {}", serde_json::to_string(f)?),
        None => println!("  full-text     none"),
    }
    if !m.created.is_empty() {
        println!("  created       {}", m.created);
    }
    if !m.modified.is_empty() {
        let n = m.source.as_ref().and_then(|s| s.get("merges")).and_then(|x| x.as_array()).map_or(0, |a| a.len());
        println!("  modified      {} ({n} merges noted)", m.modified);
    }
    if let Some(s) = &m.source {
        // Without the MDX header, which can hold a long style sheet (--json shows it).
        let mut s = s.clone();
        if let Some(o) = s.as_object_mut() {
            o.remove("mdx_header");
            o.remove("merges");
        }
        println!("  source        {}", serde_json::to_string(&s)?);
    }
    if !m.custom.is_empty() {
        let c = serde_json::to_string(&m.custom)?;
        let short: String = c.chars().take(200).collect();
        println!("  custom        {short}{}", if c.chars().count() > 200 { "…" } else { "" });
    }
    let items = odix.user_items()?;
    if !items.is_empty() {
        let size: u64 = items.iter().map(|i| i.size).sum();
        let names: Vec<&str> = items.iter().take(5).map(|i| i.name.as_str()).collect();
        let more = if items.len() > 5 { ", …" } else { "" };
        println!("  user data     {} items, {} ({}{more})", items.len(), mb(size), names.join(", "));
    }
    for (name, nodes) in toc_facts(&odix)? {
        println!("  contents      {} ({nodes} nodes)", if name.is_empty() { "(no title)" } else { &name });
    }
    let tm = odix.templates()?;
    let how = if tm.is_empty() { "" } else if odix_tools::templates::is_given(&odix) { "given: " } else { "found in the entries: " };
    println!("  templates     {how}{}", odix_tools::templates::describe(tm));
    println!("  sections");
    for s in &odix.sections {
        println!("    {}  {:>12} bytes  {:>10}  at {}", s.name(), s.length, mb(s.length), s.offset);
    }
    if zips.is_empty() {
        println!("  resources     none");
    }
    for (p, exists, bytes, u) in &zips {
        let state = match (exists, u) {
            (false, _) => "MISSING".to_owned(),
            (true, Some(u)) if u.eq_ignore_ascii_case(&uuid) => format!("{}, UUID matches", mb(*bytes)),
            (true, Some(u)) => format!("{}, UUID {u} does NOT match", mb(*bytes)),
            (true, None) => format!("{}, no ODIX-UUID comment", mb(*bytes)),
        };
        println!("  resources     {}  ({state})", p.display());
    }
    Ok(())
}
