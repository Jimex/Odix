//! Throwaway probe for the prefix-lookup review: where the time goes in one
//! dictionary, and how naive multi-dictionary merging scales. Not part of the
//! benchmark suite.
//!
//!   cargo run --release -p odix-tools --example prefixprobe -- <a.mdx> <a.odix> <b.mdx> <b.odix>

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use odix_core::Odix;
use odix_tools::mdxfast::MdxFast;
use rand::prelude::*;

fn st(mut d: Vec<Duration>) -> String {
    d.sort();
    let us = |x: Duration| x.as_secs_f64() * 1e6;
    let m = us(d[d.len() / 2]);
    let p = us(d[(d.len() * 99 / 100).min(d.len() - 1)]);
    let f = |v: f64| if v >= 1000.0 { format!("{:.2} ms", v / 1000.0) } else { format!("{v:.1} µs") };
    format!("{:>10} / {:>10}", f(m), f(p))
}

fn main() -> anyhow::Result<()> {
    let a: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let (amdx, aodix, bmdx, bodix) = (&a[0], &a[1], &a[2], &a[3]);
    let la = Odix::open(aodix)?;
    let ma = MdxFast::open(amdx)?;

    // Memory the optimized MDX reader keeps for keys (estimate: three copies of each key).
    let n = ma.mdx.keys.len();
    let bytes: usize = ma.mdx.keys.iter().map(|k| k.key.len()).sum();
    let keys_sec = la.sections.iter().find(|s| &s.kind == b"KEYS").map(|s| s.length).unwrap_or(0);
    let hwrd_sec = la.sections.iter().find(|s| &s.kind == b"HWRD").map(|s| s.length).unwrap_or(0);
    println!("keys {n}, key text {:.1} MB; MDX heap for keys ≈ {:.0} MB; ODIX KEYS {:.1} MB + HWRD {:.1} MB mapped",
        bytes as f64 / 1e6, (bytes * 3 + n * 140) as f64 / 1e6, keys_sec as f64 / 1e6, hwrd_sec as f64 / 1e6);

    // Typing sessions: every prefix (1..=10 chars) of 400 random headwords.
    let mut rng = StdRng::seed_from_u64(7);
    let words: Vec<&str> = ma.mdx.keys.iter().map(|k| k.key.as_str())
        .filter(|k| k.chars().count() >= 2 && !k.starts_with("@@@")).collect();
    let mut typed = Vec::new();
    for _ in 0..400 {
        let w = *words.choose(&mut rng).unwrap();
        let cs: Vec<char> = w.chars().collect();
        for l in 1..=cs.len().min(10) {
            typed.push(cs[..l].iter().collect::<String>());
        }
    }
    println!("{} keystroke prefixes\n", typed.len());

    for rep in 0..2 {
        let (mut tn, mut tp, mut tph, mut th, mut tm, mut tp1) = (vec![], vec![], vec![], vec![], vec![], vec![]);
        let mut results = 0usize;
        for p in &typed {
            let t = Instant::now();
            std::hint::black_box(la.normalize(p));
            tn.push(t.elapsed());
            let t = Instant::now();
            let r = la.prefix(p, 20)?;
            tp.push(t.elapsed());
            results += r.len();
            let t = Instant::now();
            let h: Vec<String> = r.iter().filter_map(|k| k.hits.first()).map(|h| la.headword(h.entry_id)).collect::<Result<_, _>>()?;
            th.push(t.elapsed());
            std::hint::black_box(h);
            let t = Instant::now();
            let r = la.prefix(p, 20)?;
            let h: Vec<String> = r.iter().filter_map(|k| k.hits.first()).map(|h| la.headword(h.entry_id)).collect::<Result<_, _>>()?;
            tph.push(t.elapsed());
            std::hint::black_box(h);
            let t = Instant::now();
            std::hint::black_box(la.prefix(p, 1)?);
            tp1.push(t.elapsed());
            let t = Instant::now();
            std::hint::black_box(ma.prefix(p, 20));
            tm.push(t.elapsed());
        }
        if rep == 1 {
            println!("Single dictionary, median / p99 ({:.1} results per prefix)", results as f64 / typed.len() as f64);
            println!("  normalize only                  {}", st(tn));
            println!("  ODIX prefix(), limit 1           {}", st(tp1));
            println!("  ODIX prefix(), limit 20          {}", st(tp));
            println!("  20 headword() decodes           {}", st(th));
            println!("  ODIX prefix + headwords          {}", st(tph));
            println!("  MDX optimized prefix            {}\n", st(tm));
        }
    }

    // Multi-dictionary: N independent readers alternating the two files, naive
    // "ask each for 20, merge by key, keep 20".
    let mb = MdxFast::open(bmdx)?;
    let mdxs = [&ma, &mb];
    let sample: Vec<&String> = typed.iter().step_by(4).collect();
    for &nd in &[1usize, 10, 50, 100] {
        let odixs: Vec<Odix> = (0..nd).map(|i| Odix::open(if i % 2 == 0 { aodix } else { bodix })).collect::<Result<_, _>>()?;
        let (mut eager, mut lazy_hw, mut mdx_t) = (vec![], vec![], vec![]);
        for _ in 0..2 {
            eager.clear(); lazy_hw.clear(); mdx_t.clear();
            for p in &sample {
                // A: every dictionary returns 20 keys with headwords; merge.
                let t = Instant::now();
                let mut m: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
                for (di, l) in odixs.iter().enumerate() {
                    for k in l.prefix(p, 20)? {
                        let hw = match k.hits.first() { Some(h) => l.headword(h.entry_id)?, None => String::new() };
                        m.entry(k.key).or_default().push((di, hw));
                    }
                }
                let top: Vec<_> = m.into_iter().take(20).collect();
                eager.push(t.elapsed());
                std::hint::black_box(top);
                // B: keys only from each, merge, headwords for the 20 winners.
                let t = Instant::now();
                let mut m: BTreeMap<String, Vec<(usize, u32)>> = BTreeMap::new();
                for (di, l) in odixs.iter().enumerate() {
                    for k in l.prefix(p, 20)? {
                        if let Some(h) = k.hits.first() { m.entry(k.key).or_default().push((di, h.entry_id)); }
                    }
                }
                let mut top = Vec::new();
                for (k, v) in m.into_iter().take(20) {
                    let (di, id) = v[0];
                    top.push((k, odixs[di].headword(id)?));
                }
                lazy_hw.push(t.elapsed());
                std::hint::black_box(top);
                // MDX optimized, same naive merge.
                let t = Instant::now();
                let mut m: BTreeMap<String, usize> = BTreeMap::new();
                for i in 0..nd {
                    for k in mdxs[i % 2].prefix(p, 20) {
                        *m.entry(k.to_lowercase()).or_default() += 1;
                    }
                }
                let top: Vec<_> = m.into_iter().take(20).collect();
                mdx_t.push(t.elapsed());
                std::hint::black_box(top);
            }
        }
        println!("{nd:>3} dictionaries ({} prefixes): ODIX eager {}   ODIX headwords-after-merge {}   MDX {}",
            sample.len(), st(eager), st(lazy_hw), st(mdx_t));
    }
    Ok(())
}
