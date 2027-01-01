//! `odix-cli convert`: MDX/MDD → .odix + resource ZIP, then a full check against the MDX.
//! The options and the report are shared with `odix-cli build`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use odix_core::CaseFold;
use odix_tools::convert::{self, Options, Report};
use odix_tools::toc::{self, Toc, TocReport};

use crate::mb;

#[derive(clap::Args)]
pub struct Args {
    /// The .mdx file. MDD files with the same name are picked up automatically.
    mdx: PathBuf,
    /// Output folder (default: the MDX's folder).
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Contents trees (TOCS) from a JSON file (docs/toc-input.md has the format) or an .ncx file.
    /// Default: what the DictTango apps show, which is <name>.toc.json or <name>.toc.ncx beside the
    /// MDX, else _table_of_content.json, <name>.toc.json or the same as .ncx in its resources.
    #[arg(long, value_name = "FILE")]
    toc: Option<PathBuf>,
    /// Write no contents trees.
    #[arg(long, conflicts_with = "toc")]
    no_toc: bool,
    #[command(flatten)]
    flags: Flags,
}

/// Options shared by `odix-cli convert` and `odix-cli build`.
#[derive(clap::Args)]
pub struct Flags {
    /// Target block size in KB (4–64).
    #[arg(long, default_value_t = 16)]
    pub block_kb: usize,
    /// Trained zstd dictionary size in KB; 0 disables it.
    #[arg(long, default_value_t = 112)]
    pub dict_kb: usize,
    /// zstd level (1–22).
    #[arg(long, default_value_t = 19)]
    pub level: i32,
    /// Leave out the full-text index.
    #[arg(long)]
    pub no_fts: bool,
    /// Expand compact HTML markers instead of keeping html-compact.
    #[arg(long)]
    pub expand_compact: bool,
    /// Case folding: full, turkic or none. `convert` follows the MDX's KeyCaseSensitive
    /// (none when it is Yes, otherwise full); `build` uses full or its settings file.
    #[arg(long, value_parser = ["full", "turkic", "none"])]
    pub casefold: Option<String>,
    /// Characters to ignore in keys, exactly these and no others: "-" makes e-mail and
    /// email one key. Default: none (`build`: its settings file). Spaces, periods and
    /// accents stay unless listed here.
    #[arg(long, allow_hyphen_values = true)]
    pub strip_chars: Option<String>,
    /// Don't look dangling redirects up again with MDict's punctuation ignored.
    #[arg(long)]
    pub no_redirect_hints: bool,
    /// What to do with the anchor of a redirect like @@@LINK=word#anchor, which leads to a place in
    /// the word's entry: keep it, or ignore it, so that the redirect leads to the entry's start. A #
    /// that belongs to a headword, as in C#, is never taken for one.
    #[arg(long, value_enum, default_value_t = LinkAnchors::Keep)]
    pub link_anchors: LinkAnchors,
    /// Keep every entry's shared prefix and suffix in the entry instead of TMPL.
    #[arg(long)]
    pub no_templates: bool,
    /// Skip the resource ZIP.
    #[arg(long)]
    pub no_resources: bool,
    /// Skip the check against the source.
    #[arg(long)]
    pub no_verify: bool,
    /// Write the report as JSON to this file.
    #[arg(long)]
    pub json: Option<PathBuf>,
    /// Overwrite the .odix file if it exists.
    #[arg(long)]
    pub force: bool,
    /// The author's own data (the USER section): every file in this folder is stored as an
    /// item named by its path in it. Default: the <source name>.user folder when it exists
    /// (`build`: then the user data of --like). Readers ignore it; tools that rebuild the file keep it.
    #[arg(long, value_name = "FOLDER")]
    pub user_data: Option<PathBuf>,
}

#[derive(clap::ValueEnum, Clone, Copy, PartialEq)]
pub enum LinkAnchors {
    Keep,
    Ignore,
}

pub fn casefold(s: &str) -> CaseFold {
    match s {
        "turkic" => CaseFold::Turkic,
        "none" => CaseFold::None,
        _ => CaseFold::Full,
    }
}

impl Flags {
    pub fn options(&self) -> Options {
        let mut o = Options::default();
        o.settings.block_size = self.block_kb.clamp(4, 64) * 1024;
        o.settings.dict_size = self.dict_kb * 1024;
        o.settings.level = self.level;
        o.settings.fts = !self.no_fts;
        o.expand_compact = self.expand_compact;
        o.casefold = casefold(self.casefold.as_deref().unwrap_or("full"));
        o.casefold_from_source = self.casefold.is_none();
        o.strip_marks = false;
        o.strip_chars = self.strip_chars.clone().unwrap_or_default();
        o.redirect_hints = !self.no_redirect_hints;
        o.link_anchors = self.link_anchors == LinkAnchors::Keep;
        o.templates = !self.no_templates;
        o.resources = !self.no_resources;
        o.verify = !self.no_verify;
        o
    }

    /// Refuses to overwrite `odix` without --force.
    pub fn check_overwrite(&self, odix: &Path) -> Result<()> {
        if odix.exists() && !self.force {
            bail!("{} exists (use --force to overwrite it)", odix.display());
        }
        Ok(())
    }
}

pub fn run(a: Args) -> Result<()> {
    let out = match &a.out {
        Some(o) => o.clone(),
        None => a.mdx.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
    };
    let stem = a.mdx.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    a.flags.check_overwrite(&out.join(format!("{stem}.odix")))?;
    let mut o = a.flags.options();
    let auto_user = a.mdx.with_extension("user");
    o.user_data = if let Some(d) = &a.flags.user_data {
        Some(odix_tools::user_data::encode_dir(d)?)
    } else if auto_user.is_dir() {
        println!("User data from {}", auto_user.display());
        Some(odix_tools::user_data::encode_dir(&auto_user)?)
    } else {
        None
    };
    o.toc = match &a.toc {
        _ if a.no_toc => None,
        Some(f) => Some(Toc::read(f)?),
        None => toc::find(&a.mdx),
    };

    let start = std::time::Instant::now();
    let r = convert::convert(&a.mdx, &out, &o)?;
    let total = start.elapsed().as_secs_f64();
    print_report(&format!("Converted {}", a.mdx.display()), &a.mdx, &r, total, &a.flags, true)
}

/// The redirects whose places can't be reached.
pub fn print_anchors(r: &Report) {
    let list = |what: &str, of: &[String]| {
        if !of.is_empty() {
            println!("  redirect anchors    {} {what}", of.len());
            of.iter().take(10).for_each(|a| println!("    {a}"));
        }
    };
    list("aren't an id in the entry, so it opens at its start unless a script makes them:", &r.anchors_missing);
    list("not used, because the same key leads to another place in the entry:", &r.anchors_conflicting);
}

/// What is wrong in the contents trees.
pub fn print_toc(toc: Option<&TocReport>) {
    if let Some((t, why)) = toc.and_then(|t| Some((t, t.unreadable.as_ref()?))) {
        println!("  contents            left out, because {} can't be read: {why}", t.found.as_deref().unwrap_or("the file"));
    }
    toc.into_iter().for_each(print_toc_remarks);
}

pub fn print_toc_remarks(toc: &TocReport) {
    for (what, of) in toc.remarks() {
        println!("  contents            {} {what}:", of.len());
        of.iter().take(20).for_each(|x| println!("    {x}"));
    }
}

/// "2 contents trees, 30 nodes"
pub fn count_trees(trees: usize, nodes: usize) -> String {
    let s = |n: usize| if n == 1 { "" } else { "s" };
    format!("{trees} contents tree{}, {nodes} node{}", s(trees), s(nodes))
}

/// The conversion report, and with --json the same as JSON.
pub fn print_report(title: &str, source: &Path, r: &Report, total: f64, a: &Flags, from_mdx: bool) -> Result<()> {
    println!("{title}");
    println!("  {}  {}", if from_mdx { "MDX keys          " } else { "source records    " }, r.mdx_keys);
    println!("  entries             {}", r.entries);
    println!("  redirects           {} (→ {} variant keys, {} dangling, {} loops)", r.redirects, r.redirect_keys, r.dangling_redirects.len(), r.redirect_loops.len());
    if r.anchors > 0 {
        println!("  redirect anchors    {} redirects lead to a place in their entry (--link-anchors ignore leaves the places out)", r.anchors);
    }
    if r.anchors_ignored > 0 {
        println!("  redirect anchors    {} left out: these redirects lead to the start of their entry", r.anchors_ignored);
    }
    if let Some(n) = &r.normalization {
        println!(
            "  key rules           ignore {}; case folding {:?}; accents kept; spaces trimmed and collapsed",
            odix_core::normalize::describe_chars(&n.strip_chars),
            n.casefold
        );
    }
    if let Some(v) = &r.source_key_case_sensitive {
        println!("  MDX KeyCaseSensitive {v}{}", if a.casefold.is_some() { " (overridden by --casefold)" } else { " (followed)" });
    }
    if let Some(v) = &r.source_strip_key {
        println!("  MDX StripKey        {v} (ignored: keys lose only the characters listed above)");
    }
    println!("  keys in KEYS        {} ({} MULT lists, {} empty)", r.build.key_count, r.build.mult_lists, r.build.empty_keys);
    println!("  empty-key fallbacks {} (keys that ignoring the characters would empty, indexed whole)", r.build.empty_key_fallbacks);
    println!("  content             {:?}, {} compact styles", r.content, r.styles);
    if let Some((n, size)) = r.user_data {
        println!("  user data           {n} items, {}", mb(size));
    }
    if let Some(t) = r.toc.as_ref().filter(|t| t.unreadable.is_none()) {
        println!("  contents            {}{}", count_trees(t.trees, t.nodes), t.found.as_ref().map_or(String::new(), |f| format!(", from {f}")));
    }
    if let Some(t) = &r.templates_given {
        println!("  templates           given: {}", odix_tools::templates::describe(t));
    } else {
        println!("  page head           {}", if r.page_head.is_empty() { "(none)".to_string() } else { r.page_head.clone() });
        println!("  head tags moved     from {} of {} entries", r.head_moved, r.entries);
        println!("  entry header/footer {} / {} bytes moved out of every entry", r.entry_header_len, r.entry_footer_len);
    }
    println!("  body text           {} in MDX, {} stored", mb(r.mdx_body_bytes), mb(r.stored_body_bytes));
    for x in &r.build.remarks {
        println!("  remark              {x}");
    }
    println!("  blocks              {} (ZDIC {} KB)", r.build.block_count, r.build.dict_bytes / 1024);
    println!("  full-text terms     {}", r.build.fts_terms);
    if r.sort.available {
        println!("  MDX key order       {} pairs checked with {}, {} out of order", r.sort.pairs, r.sort.mode, r.sort.out_of_order);
        for (x, y) in r.sort.examples.iter().take(5) {
            println!("                      {x:?} > {y:?}");
        }
    } else if from_mdx {
        println!("  MDX key order       not checked (C++ sort module not built)");
    }
    println!("  sections:");
    for (name, len) in &r.build.sections {
        println!("    {name}  {:>12} bytes  {}", len, mb(*len));
    }
    println!("  {}  {}", r.odix_path.display(), mb(r.build.file_size));
    if let (Some(res), Some(p)) = (&r.resources, &r.zip_path) {
        println!(
            "  {}  {}  ({} members: {} stored, {} deflated, {} loose files, {} duplicates, {} rejected)",
            p.display(), mb(res.zip_bytes), res.members, res.stored, res.deflated, res.loose, res.duplicates, res.rejected
        );
    }
    if let Some(v) = &r.verify {
        println!(
            "  check: {} entries, {} lookup failures, {} body mismatches, {} headword mismatches; {} redirects, {} failures",
            v.checked, v.lookup_failures, v.body_mismatches, v.headword_mismatches, v.redirects_checked, v.redirect_failures
        );
        for e in &v.examples {
            println!("    {e}");
        }
    }
    for d in r.dangling_redirects.iter().take(10) {
        println!("  dangling redirect: {d}");
    }
    print_anchors(r);
    print_toc(r.toc.as_ref());
    if !r.redirect_hints.is_empty() || r.redirect_hints_ambiguous > 0 {
        println!(
            "  redirect hints      {} dangling redirects would match one entry with MDict's punctuation ignored, {} several (not applied)",
            r.redirect_hints.len(),
            r.redirect_hints_ambiguous
        );
        for h in r.redirect_hints.iter().take(10) {
            println!("    {h}");
        }
    }
    for d in r.redirect_loops.iter().take(10) {
        println!("  redirect loop: {d}");
    }
    println!("  timings:");
    for (name, s) in &r.timings {
        println!("    {name:<36} {s:>8.2} s");
    }
    println!("    {:<36} {total:>8.2} s", "total");

    if let Some(j) = &a.json {
        let v = serde_json::json!({
            "source": source, "odix": r.odix_path, "zip": r.zip_path,
            "mdx_keys": r.mdx_keys, "entries": r.entries, "redirects": r.redirects,
            "redirect_keys": r.redirect_keys, "dangling": r.dangling_redirects.len(), "loops": r.redirect_loops.len(),
            "anchors": r.anchors, "anchors_ignored": r.anchors_ignored,
            "anchors_missing": r.anchors_missing, "anchors_conflicting": r.anchors_conflicting,
            "key_count": r.build.key_count, "mult_lists": r.build.mult_lists,
            "empty_keys": r.build.empty_keys, "empty_key_fallbacks": r.build.empty_key_fallbacks,
            "normalization": r.normalization, "source_strip_key": r.source_strip_key,
            "source_key_case_sensitive": r.source_key_case_sensitive,
            "dangling_redirects": r.dangling_redirects, "redirect_hints": r.redirect_hints,
            "redirect_hints_ambiguous": r.redirect_hints_ambiguous,
            "content": r.content, "styles": r.styles, "page_head": r.page_head,
            "entry_header_len": r.entry_header_len, "entry_footer_len": r.entry_footer_len, "head_moved": r.head_moved,
            "mdx_body_bytes": r.mdx_body_bytes, "stored_body_bytes": r.stored_body_bytes,
            "blocks": r.build.block_count, "dict_bytes": r.build.dict_bytes, "fts_terms": r.build.fts_terms,
            "sections": r.build.sections, "odix_bytes": r.build.file_size,
            "zip_bytes": r.resources.as_ref().map(|x| x.zip_bytes),
            "sort_check": { "available": r.sort.available, "mode": r.sort.mode, "pairs": r.sort.pairs, "out_of_order": r.sort.out_of_order, "examples": r.sort.examples },
            "verify": r.verify.as_ref().map(|v| serde_json::json!({
                "checked": v.checked, "lookup_failures": v.lookup_failures, "body_mismatches": v.body_mismatches,
                "headword_mismatches": v.headword_mismatches, "redirects": v.redirects_checked, "redirect_failures": v.redirect_failures, "toc_failures": v.toc_failures })),
            "toc": r.toc,
            "timings": r.timings, "total_seconds": total,
            "settings": { "block_kb": a.block_kb, "dict_kb": a.dict_kb, "level": a.level, "fts": !a.no_fts, "expand_compact": a.expand_compact },
        });
        std::fs::write(j, serde_json::to_string_pretty(&v)?)?;
    }
    Ok(())
}
