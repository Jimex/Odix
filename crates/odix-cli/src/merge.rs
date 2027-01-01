//! `odix-cli merge`: changes from MDict source text or JSON Lines applied to an ODIX file.

use std::path::PathBuf;

use anyhow::{bail, Result};

use odix_tools::merge::{merge, MergeOptions};

use crate::mb;

#[derive(clap::Args)]
pub struct Args {
    /// The ODIX file to change.
    odix: PathBuf,
    /// Patch files, applied in order. MDict source text (.txt): each headword's entries and
    /// redirects replace the file's, new headwords are added, a text of @@@DELETE removes
    /// one. JSON Lines (.jsonl, .json): one change per line, {"op": "replace", "add",
    /// "delete", "note-before", "note-after", "redirect" or "unlink", ...}. New text is in
    /// "html", or in "json" for a dictionary whose entries are JSON; plain text takes neither.
    #[arg(required = true)]
    patches: Vec<PathBuf>,
    /// Write the result here instead of replacing the file.
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Don't keep the replaced file as <name>.odix.bak.
    #[arg(long)]
    no_backup: bool,
    /// Only show what would change.
    #[arg(long)]
    dry_run: bool,
    /// Apply changes that are conflicts: whose base_hash no longer matches the entry, or whose
    /// HTML the dictionary's content type would show as something else. Entries in JSON that are
    /// wrong stay out all the same.
    #[arg(long)]
    force: bool,
    /// Write nothing when a change is not found or conflicts.
    #[arg(long)]
    strict: bool,
    /// Add these resource sources (MDD, MDX, ZIP files or folders) to the resource ZIP;
    /// their files win over the ones already in it.
    #[arg(long, num_args = 1.., value_name = "SOURCE")]
    resources_add: Vec<PathBuf>,
    /// zstd level (1–22).
    #[arg(long, default_value_t = 19)]
    level: i32,
    /// Leave out the full-text index (it is kept when the file has one).
    #[arg(long)]
    no_fts: bool,
    /// Skip the check of the result against the merged entries.
    #[arg(long)]
    no_verify: bool,
    /// Write the report as JSON to this file.
    #[arg(long)]
    json: Option<PathBuf>,
}

pub fn run(a: Args) -> Result<()> {
    let mut o = MergeOptions::default();
    o.convert.settings.level = a.level;
    o.convert.settings.block_size = 16 * 1024;
    o.convert.settings.dict_size = 112 * 1024;
    o.convert.settings.fts = !a.no_fts;
    o.convert.verify = !a.no_verify;
    o.out = a.out.clone();
    o.backup = !a.no_backup;
    o.force = a.force;
    o.dry_run = a.dry_run;
    o.strict = a.strict;
    o.resources_add = a.resources_add.clone();
    for r in &o.resources_add {
        if !r.exists() {
            bail!("resource source {} not found", r.display());
        }
    }

    let r = merge(&a.odix, &a.patches, &o, &mut |w| eprintln!("warning: {w}"))?;
    println!("{}{}", if a.dry_run { "Would merge into " } else { "Merged into " }, a.odix.display());
    println!(
        "  {} replaced, {} added, {} deleted, {} notes; {} redirects added, {} removed",
        r.replaced, r.added, r.deleted, r.noted, r.redirects_added, r.redirects_removed
    );
    println!("  entries {} → {}", r.entries_before, r.entries_after);
    for x in &r.not_found {
        println!("  not found: {x}");
    }
    for x in &r.conflicts {
        println!("  conflict (skipped{}): {x}", if r.wrong == 0 { "; --force applies it" } else { "" });
    }
    if r.wrong > 0 {
        println!("  wrong entries among the conflicts: {} (--force doesn't apply these)", r.wrong);
    }
    if let Some(b) = &r.build {
        if let Some(v) = &b.verify {
            println!("  check: {} entries, {} redirects, no failures", v.checked, v.redirects_checked);
        }
        crate::convert::print_anchors(b);
        crate::convert::print_toc(b.toc.as_ref());
        for d in b.dangling_redirects.iter().take(10) {
            println!("  redirect with no target, dropped: {d}");
        }
        if let Some(p) = &r.odix_path {
            println!("  {}  {}", p.display(), mb(b.build.file_size));
        }
        if let (Some(z), Some(res)) = (&r.zip_path, &b.resources) {
            println!("  {}  {}  ({} files)", z.display(), mb(res.zip_bytes), res.members);
        }
    }
    if let Some(bk) = &r.backup_path {
        println!("  previous file kept as {}", bk.display());
    }
    println!("  {:.2} s", r.seconds);
    if let Some(j) = &a.json {
        std::fs::write(j, serde_json::to_string_pretty(&r)?)?;
    }
    Ok(())
}
