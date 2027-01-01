//! `odix-cli export`: ODIX → MDict source text, for editing or for MdxBuilder.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

use odix_core::Odix;
use odix_tools::export::{export_text, sidecar, ExportOptions};

use crate::info::resource_zips;
use crate::mb;

#[derive(clap::Args)]
pub struct Args {
    odix: PathBuf,
    /// The text file to write (default: <name>.txt beside the ODIX file). <name>.meta.json
    /// (the settings `odix-cli build` reads) and, for compact HTML, <name>.stylesheet.txt go beside it,
    /// and <name>.toc.json with the contents trees.
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Keep res:// links instead of turning them back into the relative and sound:// links MDict uses.
    #[arg(long)]
    keep_links: bool,
    /// Don't put the shared style sheet and script links back at the start of every entry.
    #[arg(long)]
    no_page_head: bool,
    /// Overwrite the text file and <name>.toc.json if they exist.
    #[arg(long)]
    force: bool,
}

pub fn run(a: Args) -> Result<()> {
    let odix = Odix::open(&a.odix).with_context(|| format!("opening {}", a.odix.display()))?;
    let out = a.out.clone().unwrap_or_else(|| a.odix.with_extension("txt"));
    if out.exists() && !a.force {
        bail!("{} exists (use --force to overwrite it)", out.display());
    }
    // The apps read such a file beside a dictionary, so it may be the user's own.
    let toc = sidecar(&out, "toc.json");
    if toc.exists() && !a.force && odix.toc()?.is_some() {
        bail!("{} exists, and the dictionary's contents trees would replace it (use --force to overwrite it)", toc.display());
    }
    let r = export_text(&odix, &out, &ExportOptions { source_links: !a.keep_links, page_head: !a.no_page_head })?;
    println!("{}  {}", r.text_path.display(), mb(r.bytes));
    println!("  {} entries, {} redirects{}", r.entries, r.redirects, if r.pages > 0 { format!(", {} pages written as entries", r.pages) } else { String::new() });
    println!("  {}", r.meta_path.display());
    if let Some(p) = &r.stylesheet_path {
        println!("  {}", p.display());
    }
    if let Some((d, files)) = &r.templates_dir {
        println!("  {}  ({})", d.display(), if files.is_empty() { "empty".to_string() } else { files.join(", ") });
    }
    if let Some((d, n, size)) = &r.user_dir {
        println!("  {}  ({n} user data items, {})", d.display(), mb(*size));
    }
    if let Some((d, files)) = &r.views_dir {
        println!("  {}  ({})", d.display(), files.join(", "));
    }
    if let Some((p, n)) = &r.toc {
        println!("  {}  ({n} contents tree{})", p.display(), if *n == 1 { "" } else { "s" });
    }
    if r.anchors > 0 {
        println!("  {} redirects lead to a place in their entry, written as word#anchor", r.anchors);
    }
    if !r.anchors_lost.is_empty() {
        println!("  {} redirects are written without their anchor, because word#anchor is a key of its own: {:?}", r.anchors_lost.len(), &r.anchors_lost[..r.anchors_lost.len().min(5)]);
    }
    if !r.unsafe_bodies.is_empty() {
        println!("  {} entries had a line holding only </>, written as &lt;/&gt;: {:?}", r.unsafe_bodies.len(), &r.unsafe_bodies[..r.unsafe_bodies.len().min(5)]);
    }
    let zips = resource_zips(&a.odix, &odix);
    let res = if zips.is_empty() { String::new() } else { format!(" --resources {}", zips.iter().map(|z| format!("\"{}\"", z.display())).collect::<Vec<_>>().join(" ")) };
    println!("To build it again: odix-cli build \"{}\"{res}", r.text_path.display());
    Ok(())
}
