//! cargo run --release -p odix-ffi --example smoke -- <mdx> <out dir> <query>
use std::path::Path;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let rep = odix_ffi::convert_for_app(Path::new(&a[1]), Path::new(&a[2]), "", -1, 9, true, true)?;
    println!("{rep}");
    let v: serde_json::Value = serde_json::from_str(&rep)?;
    let d = odix_ffi::Dict::open(Path::new(v["odix_path"].as_str().unwrap()))?;
    let mut out = String::new();
    let t = std::time::Instant::now();
    d.match_rows(&a[3], 15, false, Some(0), &mut out)?;
    println!("{:?} {}", t.elapsed(), out.replace('\u{1e}', "\n").replace('\u{1f}', " | "));
    let first: u32 = out.split('\u{1e}').next().unwrap().split('\u{1f}').nth(2).unwrap_or("0").parse()?;
    let html = d.entries_html(&[first])?;
    println!("{}", &html[..html.len().min(600)]);
    let re = regex::RegexBuilder::new(&regex::escape(&a[3])).case_insensitive(true).build()?;
    let t = std::time::Instant::now();
    let hits = d.scan(0, d.odix.entry_count(), &re, true, true, true)?;
    println!("scan: {} hits in {:?}", hits.len(), t.elapsed());
    let fts = d.odix.search(&a[3], 50)?;
    println!("fts: {} hits", fts.len());
    println!("headwords: {}", d.headwords(0, 5)?.replace('\u{1e}', " / "));
    Ok(())
}
