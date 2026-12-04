fn main() {
    for p in std::env::args().skip(1) {
        let l = odix_core::Odix::open(&p).unwrap();
        println!("{p}: {} bytes", std::fs::metadata(&p).unwrap().len());
        for s in &l.sections { println!("  {} {:>12} {:016x}", s.name(), s.length, s.checksum); }
    }
}
