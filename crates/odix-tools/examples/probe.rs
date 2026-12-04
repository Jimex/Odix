//! Diagnostics for a converted dictionary: how entries start, and resource types.
use std::collections::HashMap;
fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let m = mdx::Mdx::open(&args[1], mdx::Inflater::Libdeflate)?;
    let mut starts: HashMap<String, usize> = HashMap::new();
    let mut ends: HashMap<String, usize> = HashMap::new();
    let mut n = 0;
    m.for_each_record(|_, b| {
        let t = m.record_text(b);
        if t.trim_start().starts_with("@@@LINK=") { return Ok(()); }
        n += 1;
        let s: String = t.chars().take(60).collect();
        *starts.entry(s).or_default() += 1;
        let e: String = t.chars().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect();
        *ends.entry(e).or_default() += 1;
        Ok(())
    })?;
    let mut v: Vec<_> = starts.into_iter().collect(); v.sort_by(|a, b| b.1.cmp(&a.1));
    println!("{n} entries; most common starts:");
    for (s, c) in v.iter().take(6) { println!("  {c:7}  {s:?}"); }
    let mut v: Vec<_> = ends.into_iter().collect(); v.sort_by(|a, b| b.1.cmp(&a.1));
    println!("most common ends:");
    for (s, c) in v.iter().take(4) { println!("  {c:7}  {s:?}"); }
    if let Some(mdd) = args.get(2) {
        let d = mdx::Mdx::open(mdd, mdx::Inflater::Libdeflate)?;
        let mut by_ext: HashMap<String, (usize, u64)> = HashMap::new();
        d.for_each_record(|i, b| {
            let k = &d.keys[i].key;
            let ext = k.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
            let e = by_ext.entry(ext).or_default(); e.0 += 1; e.1 += b.len() as u64; Ok(())
        })?;
        let comp: u64 = d.record_blocks.iter().map(|b| b.comp_size).sum();
        let raw: u64 = d.record_blocks.iter().map(|b| b.decomp_size).sum();
        println!("MDD: {} keys, {} record blocks, {:.1} MB raw, {:.1} MB compressed", d.keys.len(), d.record_blocks.len(), raw as f64/1048576.0, comp as f64/1048576.0);
        let mut v: Vec<_> = by_ext.into_iter().collect(); v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
        for (e, (c, s)) in v { println!("  .{e:6} {c:7} files {:8.1} MB", s as f64/1048576.0); }
        println!("  sample keys: {:?}", d.keys.iter().take(3).map(|k| &k.key).collect::<Vec<_>>());
    }
    Ok(())
}
