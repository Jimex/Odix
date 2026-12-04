fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = odix_ffi::Dict::open(std::path::Path::new(&a[1])).unwrap();
    for q in &a[2..] {
        println!("{q:?} norm={:?} lookup={:?}", d.odix.normalize(q), d.odix.lookup(q).unwrap());
        for m in d.odix.prefix(q, 30).unwrap() { print!("{}{:?} ", m.key, m.hits.iter().map(|h| (h.entry_id, h.variant)).collect::<Vec<_>>()); }
        println!();
    }
}
