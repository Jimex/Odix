//! `odix-cli bench`: ODIX against an optimized MDX reader on the same dictionary,
//! following the spec's benchmark plan. Writes the sampled queries to
//! queries.json so the readmdict baseline (bench/readmdict_baseline.py) runs
//! the same lookups.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use serde_json::json;

use odix_core::{text, Odix};
use odix_tools::mdxfast::MdxFast;

#[derive(clap::Args)]
pub struct Args {
    #[arg(long)]
    mdx: PathBuf,
    #[arg(long)]
    odix: PathBuf,
    /// Folder for queries.json and bench.json.
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value_t = 10_000)]
    lookups: usize,
    #[arg(long, default_value_t = 1_000)]
    prefixes: usize,
    #[arg(long, default_value_t = 1_000)]
    fuzzy: usize,
    #[arg(long, default_value_t = 200)]
    fts: usize,
    #[arg(long, default_value_t = 20)]
    open_runs: usize,
    #[arg(long, default_value_t = 5)]
    mdx_open_runs: usize,
    /// Full-text queries run against MDX by decompressing every record.
    #[arg(long, default_value_t = 3)]
    mdx_fts: usize,
}

#[derive(Clone, Copy, Default, serde::Serialize)]
struct Stats {
    n: usize,
    median_us: f64,
    p99_us: f64,
    mean_us: f64,
    max_us: f64,
}

fn stats(mut d: Vec<Duration>) -> Stats {
    if d.is_empty() {
        return Stats::default();
    }
    d.sort();
    let us = |x: Duration| x.as_secs_f64() * 1e6;
    let n = d.len();
    Stats {
        n,
        median_us: us(d[n / 2]),
        p99_us: us(d[((n as f64 * 0.99).ceil() as usize).min(n) - 1]),
        mean_us: d.iter().map(|x| us(*x)).sum::<f64>() / n as f64,
        max_us: us(d[n - 1]),
    }
}

fn fmt_us(us: f64) -> String {
    if us >= 1e6 {
        format!("{:.2} s", us / 1e6)
    } else if us >= 1e3 {
        format!("{:.2} ms", us / 1e3)
    } else {
        format!("{:.1} µs", us)
    }
}

fn row(name: &str, l: Option<Stats>, m: Option<Stats>) {
    let f = |s: Option<Stats>| s.map_or("—".to_string(), |s| format!("{} / {}", fmt_us(s.median_us), fmt_us(s.p99_us)));
    println!("| {name:<44} | {:>22} | {:>22} |", f(l), f(m));
}

fn mutate(word: &str, edits: usize, rng: &mut StdRng) -> String {
    let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyz".chars().collect();
    let mut c: Vec<char> = word.chars().collect();
    for _ in 0..edits {
        let kind = rng.gen_range(0..4);
        let n = c.len();
        match kind {
            0 if n > 1 => {
                c[rng.gen_range(0..n)] = *alphabet.choose(rng).unwrap();
            }
            1 if n > 3 => {
                c.remove(rng.gen_range(0..n));
            }
            2 => {
                c.insert(rng.gen_range(0..=n), *alphabet.choose(rng).unwrap());
            }
            _ if n > 1 => {
                let i = rng.gen_range(0..n - 1);
                c.swap(i, i + 1);
            }
            _ => c.push(*alphabet.choose(rng).unwrap()),
        }
    }
    c.into_iter().collect()
}

pub fn run(a: Args) -> Result<()> {
    std::fs::create_dir_all(&a.out)?;
    let mut rng = StdRng::seed_from_u64(a.seed);

    // ----- sizes -------------------------------------------------------------
    let size = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mdx_size = size(&a.mdx);
    let mdd: Vec<PathBuf> = odix_tools::resources::find_mdds(&a.mdx);
    let mdd_size: u64 = mdd.iter().map(size).sum();
    let odix_size = size(&a.odix);
    let odix = Odix::open(&a.odix)?;
    let zip_size: u64 = odix.meta.resources.iter().map(|r| size(&a.odix.with_file_name(r))).sum();
    let fts_size: u64 = odix
        .sections
        .iter()
        .filter(|s| matches!(&s.kind, b"FTSI" | b"FTSP" | b"FTSN"))
        .map(|s| format_aligned(s.length))
        .sum();
    drop(odix);

    // ----- open ------------------------------------------------------------------
    let mut odix_open = Vec::new();
    for _ in 0..a.open_runs {
        let t = Instant::now();
        let l = Odix::open(&a.odix)?;
        odix_open.push(t.elapsed());
        drop(l);
    }
    let mut mdx_open = Vec::new();
    for _ in 0..a.mdx_open_runs {
        let t = Instant::now();
        let m = MdxFast::open(&a.mdx)?;
        mdx_open.push(t.elapsed());
        drop(m);
    }
    let odix = Odix::open(&a.odix)?;
    let mut mdx = MdxFast::open(&a.mdx)?;

    // ----- samples ---------------------------------------------------------------
    let keys: Vec<String> = mdx.mdx.keys.iter().map(|k| k.key.clone()).collect();
    let exact: Vec<String> = (0..a.lookups).map(|_| keys.choose(&mut rng).unwrap().clone()).collect();
    let prefixes: Vec<String> = (0..a.prefixes)
        .map(|_| {
            let k = keys.choose(&mut rng).unwrap();
            let n = rng.gen_range(1..=4).min(k.chars().count().max(1));
            k.chars().take(n).collect()
        })
        .collect();
    let fuzzy_src: Vec<&String> = keys.iter().filter(|k| k.chars().count() >= 3 && k.chars().all(|c| c.is_alphabetic())).collect();
    let fuzzy: Vec<(String, String)> = (0..a.fuzzy)
        .map(|_| {
            let k = *fuzzy_src.choose(&mut rng).unwrap();
            let len = k.chars().count();
            let edits = if len < 6 { 1 } else { rng.gen_range(1..=2) };
            (k.clone(), mutate(&k.to_lowercase(), edits, &mut rng))
        })
        .collect();
    let mut fts_queries: Vec<String> = Vec::new();
    while fts_queries.len() < a.fts {
        let id = rng.gen_range(0..odix.entry_count());
        let html = odix.entry_html(id)?;
        let mut t = String::new();
        text::html_to_text(&html, &mut t);
        let toks = text::tokens(&t, &odix.meta.normalization);
        let n = 1 + fts_queries.len() % 3;
        if toks.len() < n + 2 {
            continue;
        }
        let s = rng.gen_range(0..toks.len() - n);
        fts_queries.push(toks[s..s + n].join(" "));
    }
    std::fs::write(
        a.out.join("queries.json"),
        serde_json::to_string(&json!({ "exact": exact, "prefixes": prefixes, "fuzzy": fuzzy, "fts": fts_queries }))?,
    )?;

    // ----- exact lookup ------------------------------------------------------------
    // Key lookup only (FST walk + MULT), then the whole lookup: keys plus the
    // entries rendered to one HTML fragment with headers and footers.
    let mut odix_key = Vec::new();
    for q in &exact {
        let t = Instant::now();
        let h = odix.lookup(q)?;
        odix_key.push(t.elapsed());
        std::hint::black_box(h);
    }
    let mut odix_cold = Vec::new();
    let mut misses = 0usize;
    for q in &exact {
        odix.clear_cache();
        let t = Instant::now();
        let ids: Vec<u32> = odix.lookup(q)?.iter().map(|h| h.entry_id).collect();
        let html = odix.entries_fragment(&ids)?;
        odix_cold.push(t.elapsed());
        if ids.is_empty() {
            misses += 1;
        }
        std::hint::black_box(html);
    }
    let mut odix_warm = Vec::new();
    for q in &exact {
        let t = Instant::now();
        let ids: Vec<u32> = odix.lookup(q)?.iter().map(|h| h.entry_id).collect();
        let html = odix.entries_fragment(&ids)?;
        odix_warm.push(t.elapsed());
        std::hint::black_box(html);
    }
    let mut mdx_cold = Vec::new();
    for q in &exact {
        mdx.clear_cache();
        let t = Instant::now();
        let b = mdx.lookup(q)?;
        mdx_cold.push(t.elapsed());
        std::hint::black_box(b);
    }
    let mut mdx_warm = Vec::new();
    for q in &exact {
        let t = Instant::now();
        let b = mdx.lookup(q)?;
        mdx_warm.push(t.elapsed());
        std::hint::black_box(b);
    }

    // Browsing: 20 neighbouring headwords in a row, from 500 random starting
    // points, caches cleared at each start.
    let mut odix_browse = Vec::new();
    let mut mdx_browse = Vec::new();
    let starts: Vec<usize> = (0..500).map(|_| rng.gen_range(0..keys.len().saturating_sub(20).max(1))).collect();
    for &s in &starts {
        odix.clear_cache();
        for q in keys.iter().skip(s).take(20) {
            let t = Instant::now();
            let ids: Vec<u32> = odix.lookup(q)?.iter().map(|h| h.entry_id).collect();
            let html = odix.entries_fragment(&ids)?;
            odix_browse.push(t.elapsed());
            std::hint::black_box(html);
        }
    }
    for &s in &starts {
        mdx.clear_cache();
        for q in keys.iter().skip(s).take(20) {
            let t = Instant::now();
            let b = mdx.lookup(q)?;
            mdx_browse.push(t.elapsed());
            std::hint::black_box(b);
        }
    }

    // ----- prefix ------------------------------------------------------------------------
    let mut odix_prefix = Vec::new();
    for p in &prefixes {
        let t = Instant::now();
        let r = odix.prefix(p, 20)?;
        let hws: Vec<String> = r.iter().filter_map(|k| k.hits.first()).map(|h| odix.headword(h.entry_id)).collect::<odix_core::Result<_>>()?;
        odix_prefix.push(t.elapsed());
        std::hint::black_box(hws);
    }
    let mut mdx_prefix = Vec::new();
    for p in &prefixes {
        let t = Instant::now();
        let r = mdx.prefix(p, 20);
        mdx_prefix.push(t.elapsed());
        std::hint::black_box(r);
    }

    // ----- fuzzy -----------------------------------------------------------------------
    let mut odix_fuzzy = Vec::new();
    let mut odix_found = 0usize;
    for (orig, q) in &fuzzy {
        let t = Instant::now();
        let r = odix.fuzzy(q, 50)?;
        odix_fuzzy.push(t.elapsed());
        let target = odix.normalize(orig);
        if r.iter().any(|k| k.key == target) {
            odix_found += 1;
        }
    }
    let mut mdx_fuzzy = Vec::new();
    let mut mdx_found = 0usize;
    for (orig, q) in &fuzzy {
        let d = match q.chars().count() {
            0..=2 => 0,
            3..=5 => 1,
            _ => 2,
        };
        let t = Instant::now();
        let r = mdx.fuzzy(q, d);
        mdx_fuzzy.push(t.elapsed());
        let target = orig.to_lowercase();
        if r.iter().any(|(_, k)| *k == target) {
            mdx_found += 1;
        }
    }

    // ----- full text ---------------------------------------------------------------
    let mut odix_fts = [Vec::new(), Vec::new(), Vec::new()];
    let mut fts_hits = 0usize;
    let mut fts_empty = 0usize;
    for q in &fts_queries {
        let words = q.split(' ').count();
        let t = Instant::now();
        let r = odix.search(q, 20)?;
        odix_fts[words - 1].push(t.elapsed());
        fts_hits += r.len();
        if r.is_empty() {
            fts_empty += 1;
        }
    }
    let mut mdx_fts = Vec::new();
    for q in fts_queries.iter().skip(1).take(a.mdx_fts) {
        let words: Vec<String> = q.split(' ').map(|s| s.to_owned()).collect();
        let t = Instant::now();
        let n = mdx.scan_all(&words)?;
        mdx_fts.push(t.elapsed());
        std::hint::black_box(n);
    }

    // ----- report -------------------------------------------------------------------
    let mb = |b: u64| format!("{:.1} MB", b as f64 / 1048576.0);
    println!("## Sizes\n");
    println!("| | MDX | ODIX |\n|---|---:|---:|");
    println!("| Text (.mdx / .odix) | {} | {} |", mb(mdx_size), mb(odix_size));
    println!("| Text without full-text index | {} | {} |", mb(mdx_size), mb(odix_size - fts_size));
    println!("| Resources (.mdd / .zip) | {} | {} |", mb(mdd_size), mb(zip_size));
    println!("| Total | {} | {} |", mb(mdx_size + mdd_size), mb(odix_size + zip_size));
    println!("\n## Speed (median / 99th percentile)\n");
    println!("| {:<44} | {:>22} | {:>22} |", "Operation", "ODIX", "MDX (optimized)");
    println!("|{:-<46}|{:->24}|{:->24}|", "", "", "");
    row(&format!("Open, warm ({} / {} runs)", a.open_runs, a.mdx_open_runs), Some(stats(odix_open.clone())), Some(stats(mdx_open.clone())));
    row("Key lookup only", Some(stats(odix_key.clone())), None);
    row("Exact lookup + entry HTML, block not cached", Some(stats(odix_cold.clone())), Some(stats(mdx_cold.clone())));
    row("Exact lookup + entry HTML, random, with cache", Some(stats(odix_warm.clone())), Some(stats(mdx_warm.clone())));
    row("Browsing 20 neighbouring headwords", Some(stats(odix_browse.clone())), Some(stats(mdx_browse.clone())));
    row("First 20 prefix completions", Some(stats(odix_prefix.clone())), Some(stats(mdx_prefix.clone())));
    row("Fuzzy lookup (policy distance)", Some(stats(odix_fuzzy.clone())), Some(stats(mdx_fuzzy.clone())));
    for (i, v) in odix_fts.iter().enumerate() {
        row(&format!("Full-text search, {} word(s)", i + 1), Some(stats(v.clone())), None);
    }
    row(&format!("Full-text search by scanning MDX ({} queries)", mdx_fts.len()), None, Some(stats(mdx_fts.clone())));
    println!();
    println!("Caches: ODIX 32 blocks of ~16 KB; MDX {} blocks (same 512 KB budget)", mdx.cache_capacity);
    println!("Exact lookups with no result: {misses} of {}", exact.len());
    println!("Fuzzy: intended word found by ODIX {odix_found}/{}, by MDX scan {mdx_found}/{}", fuzzy.len(), fuzzy.len());
    println!("Full-text: {} queries, {fts_empty} with no result, {:.1} results on average (limit 20)", fts_queries.len(), fts_hits as f64 / fts_queries.len() as f64);

    let out = json!({
        "mdx": a.mdx, "odix": a.odix, "seed": a.seed,
        "sizes": { "mdx": mdx_size, "mdd": mdd_size, "odix": odix_size, "odix_fts_sections": fts_size, "zip": zip_size },
        "open": { "odix": stats(odix_open), "mdx": stats(mdx_open) },
        "key_lookup": { "odix": stats(odix_key) },
        "exact_uncached": { "odix": stats(odix_cold), "mdx": stats(mdx_cold) },
        "exact_cached": { "odix": stats(odix_warm), "mdx": stats(mdx_warm) },
        "browse": { "odix": stats(odix_browse), "mdx": stats(mdx_browse), "mdx_cache_blocks": mdx.cache_capacity },
        "prefix": { "odix": stats(odix_prefix), "mdx": stats(mdx_prefix) },
        "fuzzy": { "odix": stats(odix_fuzzy), "mdx": stats(mdx_fuzzy), "odix_found": odix_found, "mdx_found": mdx_found, "n": fuzzy.len() },
        "fts": { "odix_1": stats(odix_fts[0].clone()), "odix_2": stats(odix_fts[1].clone()), "odix_3": stats(odix_fts[2].clone()),
                 "mdx_scan": stats(mdx_fts), "empty": fts_empty, "queries": fts_queries.len() },
        "misses": misses,
    });
    std::fs::write(a.out.join("bench.json"), serde_json::to_string_pretty(&out)?)?;
    Ok(())
}

/// Sections are padded to 4 KB in the file.
fn format_aligned(len: u64) -> u64 {
    odix_core::format::align_up(len)
}
