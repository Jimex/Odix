//! `odix-cli lookup`: a word looked up as the app does, its entries printed as text, for reading a
//! dictionary in a terminal, quick checks and writing patches.

use std::path::PathBuf;

use anyhow::{Context, Result};

use odix_core::Odix;
use odix_tools::merge::entry_hash;
use odix_tools::plain::html_to_plain_text;

#[derive(clap::Args)]
pub struct Args {
    odix: PathBuf,
    word: String,
    /// Print each entry's HTML as stored instead of its text. Markup moved into the templates
    /// (TMPL), such as a tag every entry starts with, is not part of it: --page shows it.
    #[arg(long, conflicts_with = "brief")]
    html: bool,
    /// Only list the entries found (id, headword, base_hash), without their text.
    #[arg(long)]
    brief: bool,
    /// Print the results as JSON: id, headword, base_hash and text (and the HTML with --html).
    #[arg(long)]
    json: bool,
    /// Instead, print the whole page the app shows for the word: the entries in their
    /// templates (TMPL), as the full-page display model assembles them.
    #[arg(long, conflicts_with_all = ["html", "json", "prefix", "brief"])]
    page: bool,
    /// Instead, list up to this many rows of the word list for WORD as a prefix,
    /// as the app's keyword list shows them (display, entry id).
    #[arg(long)]
    prefix: Option<usize>,
}

/// How many words of the word list a lookup that finds nothing suggests.
const SUGGESTIONS: usize = 5;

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
    if a.page {
        if hits.is_empty() {
            anyhow::bail!("{:?} not found", a.word);
        }
        let mut ids: Vec<u32> = Vec::new();
        for h in &hits {
            if !ids.contains(&h.entry_id) {
                ids.push(h.entry_id);
            }
        }
        println!("{}", odix.page(&ids)?);
        return Ok(());
    }
    let mut out = Vec::new();
    for (n, h) in hits.iter().enumerate() {
        let hw = odix.headword(h.entry_id)?;
        let hash = entry_hash(&odix, h.entry_id)?;
        let anchor = odix.anchor(&a.word, h.entry_id)?;
        // The text is taken from the entry in its entry header and footer, as the page shows it.
        let text = if a.brief { None } else { Some(html_to_plain_text(&odix.entries_fragment(&[h.entry_id])?)) };
        let html = if a.html { Some(odix.entry_html(h.entry_id)?) } else { None };
        if a.json {
            out.push(serde_json::json!({"id": h.entry_id, "headword": hw, "variant": h.variant, "anchor": anchor, "base_hash": hash, "text": text, "html": html}));
            if odix.meta.content == odix_core::ContentType::Json {
                out.last_mut().unwrap()["json"] = String::from_utf8_lossy(&odix.entry_raw(h.entry_id)?).into();
            }
            continue;
        }
        if n > 0 && !a.brief {
            println!();
        }
        println!("{:>8}  {hw}{}  base_hash {hash}", h.entry_id, match (&anchor, h.variant) {
            (Some(a), _) => format!("  (by a variant key, at #{a})"),
            (None, true) => "  (by a variant key)".into(),
            (None, false) => String::new(),
        });
        if let Some(x) = html {
            println!("{x}");
        } else if let Some(t) = text {
            for line in t.lines() {
                if line.is_empty() {
                    println!();
                } else {
                    println!("          {line}");
                }
            }
        }
    }
    if a.json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if hits.is_empty() {
        println!("{:?} not found", a.word);
        // The words next to it in the word list, as the app's keyword list would show them.
        let near = odix.match_rows(&a.word, SUGGESTIONS, false)?;
        if !near.is_empty() {
            let words: Vec<&str> = near.iter().map(|(d, _)| d.as_str()).collect();
            println!("  nearby: {}", words.join(", "));
        }
    }
    Ok(())
}
