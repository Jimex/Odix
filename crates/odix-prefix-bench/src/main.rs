//! Prefix-lookup benchmark across groups of 10, 50 and 100 dictionaries.
//!
//!   odix-prefix-bench queries --english <en.odix> --chinese <zh.odix> --out queries.json
//!   odix-prefix-bench run --manifest <corpus/manifest.tsv> --queries queries.json --out results.json
//!
//! Each keystroke of each typing session is answered by every strategy and
//! timed on its own. Results are checked against the `naive` strategy (the
//! ODIX strategies must return the same keys) and against the in-memory MDX
//! reader (the on-demand MDX reader's recall, and how far ODIX and MDX agree).

mod dicts;
mod queries;
mod strategies;
mod sys;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rand::prelude::*;
use serde_json::json;

use dicts::{OdixDict, MdxInMemory, MdxOnDemand};
use queries::{QuerySet, Session};
use strategies::{keys_of, normalize_all, Incremental, Row};

#[global_allocator]
static GLOBAL: sys::Counting = sys::Counting;

#[derive(Parser)]
#[command(about = "Prefix lookup across groups of ODIX and MDX dictionaries")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate typing sessions.
    Queries {
        /// English ODIX whose entry text gives word frequencies.
        #[arg(long)]
        english: PathBuf,
        /// Chinese ODIX whose headwords give the Chinese sessions.
        #[arg(long)]
        chinese: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 400)]
        en: usize,
        #[arg(long, default_value_t = 200)]
        zh: usize,
        #[arg(long, default_value_t = 100)]
        accented: usize,
        #[arg(long, default_value_t = 50)]
        fullwidth: usize,
        #[arg(long, default_value_t = 100)]
        typo: usize,
        #[arg(long, default_value_t = 100)]
        backspace: usize,
        #[arg(long, default_value_t = 11)]
        seed: u64,
    },
    /// Run the benchmark.
    Run(RunArgs),
}

#[derive(Parser)]
struct RunArgs {
    /// manifest.tsv written by bench/convert-corpus.sh.
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    queries: PathBuf,
    #[arg(long)]
    out: PathBuf,
    /// Group sizes. Sets are nested: the 10 are the first 10 of the 50.
    #[arg(long, value_delimiter = ',', default_value = "10,50,100")]
    sets: Vec<usize>,
    #[arg(long, value_delimiter = ',', default_value = "10,20,50,100")]
    limits: Vec<usize>,
    /// naive, late, lazy, parallel, incremental, mdx-memory, mdx-ondemand
    #[arg(long, value_delimiter = ',', default_value = "naive,late,lazy,parallel,incremental,mdx-memory,mdx-ondemand")]
    strategies: Vec<String>,
    #[arg(long, default_value_t = 4)]
    threads: usize,
    /// Repetitions of the first-keystroke-after-open test per group size.
    #[arg(long, default_value_t = 10)]
    open_reps: usize,
    /// Drop the files from the page cache before each first-keystroke test (Linux/Android only).
    #[arg(long)]
    cold: bool,
    /// Use only every n-th session (1 = all).
    #[arg(long, default_value_t = 1)]
    every: usize,
    #[arg(long, default_value_t = 5)]
    seed: u64,
    /// Print each strategy's results for this query on the largest set, then stop.
    #[arg(long)]
    dump: Option<String>,
    /// Run only the first-keystroke test. Use with --cold: while other mappings of
    /// the files are alive, the kernel keeps their pages and the test is not cold.
    #[arg(long)]
    first_only: bool,
    /// Prefetch modes to compare in the first-keystroke test: none, tail<N>k,
    /// tail<N>m, sections, walk<depth>. Each runs on a background thread
    /// started right after the group opens.
    #[arg(long, value_delimiter = ',', default_value = "none")]
    prefetch: Vec<String>,
    /// Milliseconds between opening the group and the first keystroke.
    #[arg(long, value_delimiter = ',', default_value = "0")]
    delays: Vec<u64>,
}

#[derive(Clone)]
struct Entry {
    odix: PathBuf,
    mdx: PathBuf,
    mdx_bytes: u64,
}

fn read_manifest(p: &Path) -> Result<Vec<Entry>> {
    let text = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
    let mut out = Vec::new();
    for l in text.lines().skip(1) {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() >= 6 && f[1] == "ok" && !f[4].is_empty() {
            out.push(Entry { odix: f[4].into(), mdx: f[5].into(), mdx_bytes: f[3].parse().unwrap_or(0) });
        }
    }
    Ok(out)
}

// ----- statistics ----------------------------------------------------------------------------

#[derive(serde::Serialize, Clone, Copy, Default)]
struct Stats {
    n: usize,
    mean_us: f64,
    median_us: f64,
    p95_us: f64,
    p99_us: f64,
    max_us: f64,
}

fn stats(d: &[Duration]) -> Stats {
    if d.is_empty() {
        return Stats::default();
    }
    let mut v: Vec<f64> = d.iter().map(|x| x.as_secs_f64() * 1e6).collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |f: f64| v[((v.len() as f64 * f) as usize).min(v.len() - 1)];
    Stats { n: v.len(), mean_us: v.iter().sum::<f64>() / v.len() as f64, median_us: q(0.5), p95_us: q(0.95), p99_us: q(0.99), max_us: *v.last().unwrap() }
}

fn fmt(us: f64) -> String {
    if us >= 1000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{us:.1} µs")
    }
}

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1048576.0)
}

// ----- the run ------------------------------------------------------------------------------

struct Group {
    odix: Vec<OdixDict>,
    profiles: Vec<odix_core::NormProfile>,
    mem: Vec<MdxInMemory>,
    ondemand: Vec<MdxOnDemand>,
}

/// Fraction of rows in `a` whose key is also in `b`.
fn overlap(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() {
        return 1.0;
    }
    a.iter().filter(|k| b.contains(k)).count() as f64 / a.len() as f64
}

/// Keys with case, spacing and punctuation removed, so MDX's StripKey keys and ODIX's keys compare.
fn canonical(keys: &[String]) -> std::collections::BTreeSet<String> {
    keys.iter().map(|k| k.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()).collect()
}

/// Size of the intersection over the size of the union, after `canonical`.
fn jaccard(a: &[String], b: &[String]) -> f64 {
    let (x, y) = (canonical(a), canonical(b));
    let union = x.union(&y).count();
    if union == 0 {
        return 1.0;
    }
    x.intersection(&y).count() as f64 / union as f64
}

fn run(a: RunArgs) -> Result<()> {
    let manifest = read_manifest(&a.manifest)?;
    if manifest.is_empty() {
        bail!("no converted dictionaries in {}", a.manifest.display());
    }
    let qs: QuerySet = serde_json::from_str(&std::fs::read_to_string(&a.queries)?)?;
    let sessions: Vec<&Session> = qs.sessions.iter().step_by(a.every.max(1)).collect();
    let keystrokes: usize = sessions.iter().map(|s| s.keystrokes.len()).sum();
    let max_n = *a.sets.iter().max().unwrap();

    // Nested sets in a fixed random order; past the corpus size, files repeat.
    let mut order: Vec<usize> = (0..manifest.len()).collect();
    order.shuffle(&mut StdRng::seed_from_u64(a.seed));
    let chosen: Vec<Entry> = (0..max_n).map(|i| manifest[order[i % order.len()]].clone()).collect();
    println!("{} converted dictionaries; {} sessions, {keystrokes} keystrokes; threads {}", manifest.len(), sessions.len(), a.threads);
    println!("Queries: {}\n", qs.note);

    let want = |s: &str| a.strategies.iter().any(|x| x == s);
    let mut report = json!({ "queries": qs.note, "sessions": sessions.len(), "keystrokes": keystrokes,
        "corpus": manifest.len(), "threads": a.threads, "os": std::env::consts::OS, "arch": std::env::consts::ARCH });

    // With --first-only nothing else is opened, so dropping the page cache really empties it.
    if !a.first_only {
    // ----- open -----
    let mut opening = serde_json::Map::new();
    let heap0 = sys::live_heap();
    let ws0 = sys::proc().working_set;
    let t = Instant::now();
    let mut profiles = Vec::new();
    let odix: Vec<OdixDict> = chosen.iter().map(|e| OdixDict::open(&e.odix, &mut profiles)).collect::<Result<_>>()?;
    let odix_open = t.elapsed();
    let odix_heap = sys::live_heap() - heap0;
    println!("Open {max_n} ODIX: {:.1} ms, heap {}, working set +{}  ({} normalization profile(s))",
        odix_open.as_secs_f64() * 1e3, mb(odix_heap), mb(sys::proc().working_set.saturating_sub(ws0)), profiles.len());
    opening.insert("odix".into(), json!({ "ms": odix_open.as_secs_f64() * 1e3, "heap_bytes": odix_heap }));

    let mut mem = Vec::new();
    if want("mdx-memory") {
        let h = sys::live_heap();
        let t = Instant::now();
        mem = chosen.iter().map(|e| MdxInMemory::open(&e.mdx)).collect::<Result<_>>()?;
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let heap = sys::live_heap() - h;
        println!("Open {max_n} MDX, keys in memory: {:.0} ms, heap {}", ms, mb(heap));
        opening.insert("mdx_memory".into(), json!({ "ms": ms, "heap_bytes": heap }));
    }
    let mut ondemand = Vec::new();
    if want("mdx-ondemand") {
        let h = sys::live_heap();
        let t = Instant::now();
        ondemand = chosen.iter().map(|e| MdxOnDemand::open(&e.mdx)).collect::<Result<_>>()?;
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let heap = sys::live_heap() - h;
        println!("Open {max_n} MDX, key-block index only: {:.0} ms (includes reading all keys once), heap {}", ms, mb(heap));
        opening.insert("mdx_ondemand".into(), json!({ "ms": ms, "heap_bytes": heap }));
    }
    report["open"] = opening.into();
    let g = Group { odix, profiles, mem, ondemand };

    if let Some(q) = &a.dump {
        let n = max_n;
        let all: Vec<usize> = (0..n).collect();
        let show = |name: &str, rows: Vec<Row>| {
            println!("{name}:");
            for r in rows {
                println!("    {:<30} {:<30} in {} dict(s)", r.key, r.headword, r.dicts);
            }
        };
        show("naive", strategies::naive(&g.odix[..n], q, 20));
        show("lazy", strategies::lazy(&g.odix[..n], &all, &normalize_all(&g.profiles, q), 20));
        if !g.mem.is_empty() {
            show("mdx-memory", strategies::mdx_in_memory(&g.mem[..n], q, 20));
        }
        if !g.ondemand.is_empty() {
            show("mdx-ondemand", strategies::mdx_on_demand(&g.ondemand[..n], q, 20));
        }
        return Ok(());
    }

    let pool = rayon::ThreadPoolBuilder::new().num_threads(a.threads).build()?;
    let mut runs = Vec::new();
    let mut set_info = Vec::new();

    for &n in &a.sets {
        let dups = n.saturating_sub(manifest.len());
        let mdx_bytes: u64 = chosen[..n].iter().map(|e| e.mdx_bytes).sum();
        println!("\n=== {n} dictionaries{} — {} of MDX ===", if dups > 0 { format!(" ({dups} repeated)") } else { String::new() }, mb(mdx_bytes));
        let dicts = &g.odix[..n];
        let names: Vec<String> = dicts.iter().map(|d| format!("{} ({})", d.name, d.path.display())).collect();
        set_info.push(json!({ "dicts": n, "repeated": dups, "mdx_bytes": mdx_bytes, "files": names }));
        let all: Vec<usize> = (0..n).collect();

        for &limit in &a.limits {
            // Reference answers, untimed.
            let reference: Vec<Vec<Vec<String>>> =
                sessions.iter().map(|s| s.keystrokes.iter().map(|q| keys_of(&strategies::naive(dicts, q, limit))).collect()).collect();
            let mdx_ref: Option<Vec<Vec<Vec<String>>>> = (!g.mem.is_empty()).then(|| {
                sessions.iter().map(|s| s.keystrokes.iter().map(|q| keys_of(&strategies::mdx_in_memory(&g.mem[..n], q, limit))).collect()).collect()
            });

            println!("\n  limit {limit}: per keystroke median / p95 / p99 / max   (session median)   allocs/key   faults/key   check");
            for strat in &a.strategies {
                let mut by_kind: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
                let mut all_t = Vec::with_capacity(keystrokes);
                let mut session_t = Vec::with_capacity(sessions.len());
                let (mut mismatches, mut allocs, mut faults) = (0usize, 0u64, 0u64);
                let mut agree = (0.0f64, 0usize);
                let mut inc = Incremental::new(n);
                for rep in 0..2 {
                    let measured = rep == 1;
                    all_t.clear();
                    session_t.clear();
                    by_kind.clear();
                    inc = Incremental::new(n);
                    let a0 = sys::allocs();
                    let f0 = sys::proc().faults;
                    for (si, s) in sessions.iter().enumerate() {
                        inc.reset();
                        let mut total = Duration::ZERO;
                        for (ki, q) in s.keystrokes.iter().enumerate() {
                            let t = Instant::now();
                            let rows: Vec<Row> = match strat.as_str() {
                                "naive" => strategies::naive(dicts, q, limit),
                                "late" => strategies::late(dicts, q, limit),
                                "lazy" => strategies::lazy(dicts, &all, &normalize_all(&g.profiles, q), limit),
                                "parallel" => pool.install(|| strategies::parallel(dicts, &all, &normalize_all(&g.profiles, q), limit, a.threads)),
                                "incremental" => inc.step(dicts, normalize_all(&g.profiles, q), limit),
                                "mdx-memory" if !g.mem.is_empty() => strategies::mdx_in_memory(&g.mem[..n], q, limit),
                                "mdx-ondemand" if !g.ondemand.is_empty() => strategies::mdx_on_demand(&g.ondemand[..n], q, limit),
                                other => bail!("unknown or unavailable strategy {other}"),
                            };
                            let d = t.elapsed();
                            total += d;
                            all_t.push(d);
                            by_kind.entry(s.kind.clone()).or_default().push(d);
                            if measured {
                                let keys = keys_of(&rows);
                                if strat.starts_with("mdx") {
                                    if let Some(r) = &mdx_ref {
                                        // On-demand recall against the in-memory reader; for mdx-memory, agreement with ODIX on plain ASCII queries.
                                        if strat == "mdx-ondemand" {
                                            agree.0 += overlap(&r[si][ki], &keys);
                                            agree.1 += 1;
                                        } else if reference[si][ki].len() < limit && keys.len() < limit {
                                            // Both lists complete: same headwords once punctuation and spacing are ignored?
                                            agree.0 += jaccard(&reference[si][ki], &keys);
                                            agree.1 += 1;
                                        }
                                    }
                                } else if keys != reference[si][ki] {
                                    mismatches += 1;
                                }
                            }
                            std::hint::black_box(rows);
                        }
                        session_t.push(total);
                    }
                    allocs = sys::allocs() - a0;
                    faults = sys::proc().faults - f0;
                }
                let st = stats(&all_t);
                let ss = stats(&session_t);
                let check = if strat.starts_with("mdx") {
                    if agree.1 == 0 {
                        "—".to_string()
                    } else if strat == "mdx-ondemand" {
                        format!("recall {:.1}%", 100.0 * agree.0 / agree.1 as f64)
                    } else {
                        format!("same as ODIX {:.1}% ({} complete lists)", 100.0 * agree.0 / agree.1 as f64, agree.1)
                    }
                } else if mismatches == 0 {
                    "same keys".to_string()
                } else {
                    format!("{mismatches} DIFFER")
                };
                let extra = if strat == "incremental" {
                    format!("  ({:.0}% from memory, {:.1} dicts searched/key)",
                        100.0 * inc.served_from_memory as f64 / keystrokes as f64, inc.dicts_searched as f64 / keystrokes as f64)
                } else {
                    String::new()
                };
                println!("    {:<13} {:>9} / {:>9} / {:>9} / {:>9}   ({:>9})   {:>7.0}   {:>6.2}   {check}{extra}",
                    strat, fmt(st.median_us), fmt(st.p95_us), fmt(st.p99_us), fmt(st.max_us), fmt(ss.median_us),
                    allocs as f64 / keystrokes as f64, faults as f64 / keystrokes as f64);
                let kinds: serde_json::Map<String, serde_json::Value> = by_kind.iter().map(|(k, v)| (k.clone(), json!(stats(v)))).collect();
                runs.push(json!({ "dicts": n, "repeated": dups, "limit": limit, "strategy": strat, "keystroke": st, "session": ss,
                    "allocs_per_key": allocs as f64 / keystrokes as f64, "faults_per_key": faults as f64 / keystrokes as f64,
                    "mismatches": mismatches, "check": check, "by_kind": kinds,
                    "served_from_memory": inc.served_from_memory, "dicts_searched": inc.dicts_searched }));
                if limit == 20 && strat == "naive" || limit == 20 && strat == "incremental" {
                    let line: Vec<String> = by_kind.iter().map(|(k, v)| format!("{k} {}", fmt(stats(v).median_us))).collect();
                    println!("                  by kind (median): {}", line.join(", "));
                }
            }
        }
    }
    report["runs"] = runs.into();
    report["sets"] = set_info.into();
    } // first_only

    // ----- first keystroke after opening a group -----
    let modes: Vec<dicts::Prefetch> = a.prefetch.iter().map(|m| dicts::Prefetch::parse(m)).collect::<Result<_>>()?;
    let mut first = Vec::new();
    println!("\n=== First keystroke after opening the group (lazy merge, limit 20){} ===",
        if a.cold { " — page cache dropped first" } else { "" });
    println!("  dicts  prefetch    delay   open (median)   first keystroke median / max   keystroke major faults   prefetch call   read from storage");
    for &n in &a.sets {
        // The same queries for every mode and delay.
        let mut rng = StdRng::seed_from_u64(a.seed + n as u64);
        let qs: Vec<&String> = (0..a.open_reps).map(|_| &sessions.choose(&mut rng).unwrap().keystrokes[0]).collect();
        for (mi, mode) in modes.iter().enumerate() {
            for &delay in &a.delays {
                let (mut opens, mut firsts, mut fault_n, mut major_n, mut key_major, mut calls, mut reads) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
                let mut evicted = true;
                let mut work = 0usize;
                for q in &qs {
                    if a.cold {
                        for e in &chosen[..n] {
                            evicted &= sys::evict(&e.odix);
                        }
                    }
                    let p0 = sys::proc();
                    let r0 = sys::storage_read_bytes();
                    let t = Instant::now();
                    let mut profiles = Vec::new();
                    let fresh: Vec<OdixDict> = chosen[..n].iter().map(|e| OdixDict::open(&e.odix, &mut profiles)).collect::<Result<_>>()?;
                    opens.push(t.elapsed());
                    let all: Vec<usize> = (0..n).collect();
                    let pn = normalize_all(&profiles, q);
                    std::thread::scope(|scope| {
                        let bg = scope.spawn(|| {
                            let t = Instant::now();
                            let w: usize = fresh.iter().map(|d| d.prefetch(mode)).sum();
                            (t.elapsed(), w)
                        });
                        std::thread::sleep(Duration::from_millis(delay));
                        let m0 = sys::thread_major_faults();
                        let t = Instant::now();
                        std::hint::black_box(strategies::lazy(&fresh, &all, &pn, 20));
                        firsts.push(t.elapsed());
                        key_major.push(sys::thread_major_faults() - m0);
                        let (d, w) = bg.join().unwrap();
                        calls.push(d);
                        work = w;
                    });
                    let p1 = sys::proc();
                    fault_n.push(p1.faults - p0.faults);
                    major_n.push(p1.major_faults - p0.major_faults);
                    drop(fresh);
                    reads.push(sys::storage_read_bytes() - r0);
                }
                let (so, sf, sc) = (stats(&opens), stats(&firsts), stats(&calls));
                let avg = |v: &[u64]| v.iter().sum::<u64>() as f64 / v.len().max(1) as f64;
                let (fm, major, km, rd) = (avg(&fault_n), avg(&major_n), avg(&key_major), avg(&reads));
                println!("  {n:>5}  {:<10} {:>4} ms   {:>12}   {:>11} / {:>9}   {:>22.1}   {:>13}   {:>14}{}",
                    a.prefetch[mi], delay, fmt(so.median_us), fmt(sf.median_us), fmt(sf.max_us), km, fmt(sc.median_us),
                    format!("{:.1} MB", rd / 1048576.0),
                    if a.cold && !evicted { "  [page cache could not be dropped on this OS]" } else { "" });
                first.push(json!({ "dicts": n, "prefetch": a.prefetch[mi], "delay_ms": delay, "open": so, "first_keystroke": sf,
                    "prefetch_call": sc, "prefetch_work": work, "faults": fm, "major_faults": major, "keystroke_major_faults": km,
                    "storage_read_bytes": rd, "reps": qs.len(), "cold": a.cold && evicted }));
            }
        }
    }
    report["first_keystroke"] = first.into();
    let p = sys::proc();
    report["peak_working_set_bytes"] = p.peak_working_set.into();
    println!("\nPeak working set {}", mb(p.peak_working_set));
    std::fs::write(&a.out, serde_json::to_string_pretty(&report)?)?;
    println!("Wrote {}", a.out.display());
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Queries { english, chinese, out, en, zh, accented, fullwidth, typo, backspace, seed } => {
            let c = queries::Counts { en, zh, accented, fullwidth, typo, backspace };
            let qs = queries::generate(&english, &chinese, &c, seed)?;
            println!("{}", qs.note);
            std::fs::write(&out, serde_json::to_string_pretty(&qs)?)?;
            Ok(())
        }
        Cmd::Run(a) => run(a),
    }
}
