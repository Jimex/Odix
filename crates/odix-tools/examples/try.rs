//! Prints lookups, completions, fuzzy matches, a search and a page for a quick look.
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let l = odix_core::Odix::open(&a[1])?;
    println!("{} entries, {} keys, content {:?}, uuid {}", l.entry_count(), l.key_count(), l.meta.content, l.uuid());
    for q in a[2].split(',') {
        let hits = l.lookup(q)?;
        println!("lookup {q:?}: {:?}", hits.iter().map(|h| (h.entry_id, h.variant, l.headword(h.entry_id).unwrap())).collect::<Vec<_>>());
    }
    println!("prefix {:?}: {:?}", a[3], l.prefix(&a[3], 8)?.iter().map(|k| k.key.clone()).collect::<Vec<_>>());
    println!("fuzzy {:?}: {:?}", a[4], l.fuzzy(&a[4], 8)?.iter().map(|k| (k.key.clone(), k.distance)).collect::<Vec<_>>());
    let r = l.search(&a[5], 5)?;
    println!("search {:?}: {:?}", a[5], r.iter().map(|(id, s)| (l.headword(*id).unwrap(), *s)).collect::<Vec<_>>());
    if let Some(h) = l.lookup(a[2].split(',').next().unwrap())?.first() {
        let p = l.page(&[h.entry_id])?;
        let n = p.chars().count();
        println!("page: {} chars\n{}\n...\n{}", n, p.chars().take(500).collect::<String>(), p.chars().skip(n.saturating_sub(300)).collect::<String>());
    }
    Ok(())
}
