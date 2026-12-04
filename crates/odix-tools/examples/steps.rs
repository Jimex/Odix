//! Times each step of a lookup separately, to find where the time goes.
use std::time::Instant;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let l = odix_core::Odix::open(&a[1])?;
    let n = l.entry_count();
    let ids: Vec<u32> = (0..2000u32).map(|i| (i.wrapping_mul(2654435761) % n)).collect();
    let hws: Vec<String> = ids.iter().map(|&i| l.headword(i).unwrap()).collect();
    let time = |name: &str, f: &mut dyn FnMut(usize)| {
        let t = Instant::now();
        for i in 0..ids.len() { f(i); }
        println!("{name:<28} {:8.2} µs", t.elapsed().as_secs_f64() * 1e6 / ids.len() as f64);
    };
    time("lookup", &mut |i| { std::hint::black_box(l.lookup(&hws[i]).unwrap()); });
    time("headword", &mut |i| { std::hint::black_box(l.headword(ids[i]).unwrap()); });
    l.clear_cache();
    time("entry_raw (cold cache)", &mut |i| { l.clear_cache(); std::hint::black_box(l.entry_raw(ids[i]).unwrap()); });
    time("entry_raw (same block)", &mut |i| { std::hint::black_box(l.entry_raw(ids[i]).unwrap()); std::hint::black_box(l.entry_raw(ids[i]).unwrap()); });
    time("entry_html (warm)", &mut |i| { std::hint::black_box(l.entry_html(ids[i]).unwrap()); });
    time("entries_fragment (warm)", &mut |i| { std::hint::black_box(l.entries_fragment(&[ids[i]]).unwrap()); });
    let total: usize = ids.iter().map(|&i| l.entry_raw(i).unwrap().len()).sum();
    println!("mean entry {} bytes", total / ids.len());
    Ok(())
}
