//! `odix-cli lookup`: a word looked up as the app does, for quick checks and for writing patches.

use std::path::PathBuf;

use anyhow::{Context, Result};

use odix_core::Odix;
use odix_tools::merge::entry_hash;

#[derive(clap::Args)]
pub struct Args {
    odix: PathBuf,
    word: String,
    /// Print each entry's HTML.
    #[arg(long)]
    html: bool,
    /// Print the results as JSON (with the HTML when --html is given).
    #[arg(long)]
    json: bool,
    /// Instead, list up to this many rows of the word list for WORD as a prefix,
    /// as the app's keyword list shows them (display, entry id).
    #[arg(long)]
    prefix: Option<usize>,
}

pub fn run(a: Args) -> Result<()> {
    let odix = Odix::open(&a.odix).with_context(|| format!("opening {}", a.odix.display()))?;
    if let Some(n) = a.prefix {
        let rows = odix.match_rows(&a.word, n, false)?;
        if a.json {
            let v: Vec<_> = rows.iter().map(|(d, id)| serde_json::json!({"display": d, "id": id})).collect();
            println!("{}", serde_json::to_string_pretty(&v)?);
        } else {
            for (d, id) in &rows {
                println!("{id:>8}  {d}");
            }
        }
        return Ok(());
    }
    let hits = odix.lookup(&a.word)?;
    let mut out = Vec::new();
    for h in &hits {
        let hw = odix.headword(h.entry_id)?;
        let hash = entry_hash(&odix, h.entry_id)?;
        let html = if a.html { Some(odix.entry_html(h.entry_id)?) } else { None };
        if a.json {
            out.push(serde_json::json!({"id": h.entry_id, "headword": hw, "variant": h.variant, "base_hash": hash, "html": html}));
        } else {
            println!("{:>8}  {hw}{}  base_hash {hash}", h.entry_id, if h.variant { "  (by a variant key)" } else { "" });
            if let Some(x) = html {
                println!("{x}\n");
            }
        }
    }
    if a.json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if hits.is_empty() {
        println!("{:?} not found", a.word);
    }
    Ok(())
}
