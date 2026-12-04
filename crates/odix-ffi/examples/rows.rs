fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = odix_ffi::Dict::open(std::path::Path::new(&a[1])).unwrap();
    for q in &a[2..] {
        let mut out = String::new();
        d.match_rows(q, 15, false, None, &mut out).unwrap();
        println!("{q}: {}", out.replace('\u{1f}', "#").replace('\u{1e}', " | "));
    }
}
