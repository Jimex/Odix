//! Made-up files, whole and damaged. Reading a damaged one may give an error or
//! wrong text, but never a panic, an endless loop or a huge allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// The largest single allocation of the tests so far.
static LARGEST: AtomicUsize = AtomicUsize::new(0);

struct Watched;

// SAFETY: everything is passed on to the system's allocator.
unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        LARGEST.fetch_max(l.size(), Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        LARGEST.fetch_max(l.size(), Ordering::Relaxed);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        LARGEST.fetch_max(size, Ordering::Relaxed);
        unsafe { System.realloc(p, l, size) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOCATOR: Watched = Watched;

/// A small random number generator (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// A file with these bytes. It has to be a real one where `release_block` lets the system drop
/// pages: Linux reads those of a file again, but fills other memory with zeros.
#[cfg(unix)]
fn mapped(bytes: &[u8]) -> Mmap {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!("mdx-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&path, bytes).unwrap();
    // SAFETY: nobody else knows the file.
    let m = unsafe { Mmap::map(&File::open(&path).unwrap()) };
    // What is mapped stays readable.
    let _ = std::fs::remove_file(&path);
    m.unwrap()
}

/// In memory, which is much faster on Windows, where no pages are dropped.
#[cfg(not(unix))]
fn mapped(bytes: &[u8]) -> Mmap {
    let mut m = memmap2::MmapMut::map_anon(bytes.len()).unwrap();
    m.copy_from_slice(bytes);
    m.make_read_only().unwrap()
}

fn mdx(bytes: &[u8], is_mdd: bool, inflater: Inflater) -> Result<Mdx> {
    // Only an empty file is shown as one zero byte.
    Mdx::parse(mapped(if bytes.is_empty() { &[0] } else { bytes }), Path::new("made-up"), is_mdd, inflater)
}

/// Every key with its record, read in every way there is; `par`: also on several threads.
fn read_all(m: &Mdx, par: bool) -> Result<Vec<(String, Vec<u8>)>> {
    let mut one_by_one = Ok(Vec::new());
    let mut cache = None;
    for (i, k) in m.keys.iter().enumerate() {
        let (a, b) = m.record_range(i);
        match m.read_range(a, b, &mut cache) {
            Ok(r) => {
                m.record_text(&r);
                if let Ok(v) = &mut one_by_one {
                    v.push((k.key.clone(), r));
                }
            }
            Err(e) => one_by_one = Err(e),
        }
    }
    let mut again = Vec::new();
    for i in 0..m.key_blocks.len() {
        m.read_key_block(i, &mut again)?;
        m.key_block_bytes(i)?;
    }
    assert!(again.iter().map(|k| (k.offset, &k.key)).eq(m.keys.iter().map(|k| (k.offset, &k.key))));
    for i in 0..m.record_blocks.len() {
        let _ = m.read_block(i);
    }
    let sorted = |v: BTreeMap<usize, Vec<u8>>| v.into_iter().map(|(i, r)| (m.keys[i].key.clone(), r)).collect::<Vec<_>>();
    let (mut seq, mut side) = (BTreeMap::new(), BTreeMap::new());
    let x = m.for_each_record(|i, r| {
        seq.insert(i, r.to_vec());
        Ok(())
    });
    assert_eq!(x.is_ok(), one_by_one.is_ok());
    if par {
        let y = m.for_each_record_par(|r| r.to_vec(), |i, r| {
            side.insert(i, r);
            Ok(())
        });
        assert_eq!(y.is_ok(), one_by_one.is_ok());
    }
    let all = one_by_one?;
    assert!(sorted(seq) == all && (!par || sorted(side) == all));
    Ok(all)
}

#[derive(Clone, Copy, Debug)]
struct Kind {
    v2: bool,
    is_mdd: bool,
    encoding: &'static str,
    encrypted: bool,
    /// The compression of the blocks: 0 none, 1 LZO, 2 zlib.
    blocks: u8,
}

impl Kind {
    fn encode(&self, s: &str) -> Vec<u8> {
        match self.encoding {
            _ if self.is_mdd => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            "UTF-16" => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            "GBK" => encoding_rs::GB18030.encode(s).0.into_owned(),
            "BIG5" => encoding_rs::BIG5.encode(s).0.into_owned(),
            _ => s.as_bytes().to_vec(),
        }
    }
    fn unit(&self) -> usize {
        if self.is_mdd || self.encoding == "UTF-16" { 2 } else { 1 }
    }
    fn number(&self, n: usize) -> Vec<u8> {
        if self.v2 { (n as u64).to_be_bytes().into() } else { (n as u32).to_be_bytes().into() }
    }

    fn block(&self, data: &[u8]) -> Vec<u8> {
        let mut out = vec![self.blocks, 0, 0, 0, 1, 2, 3, 4];
        match self.blocks {
            0 => out.extend_from_slice(data),
            1 => out.extend(lzokay_native::compress(data).unwrap()),
            _ => {
                let mut z = flate2::write::ZlibEncoder::new(out, flate2::Compression::default());
                z.write_all(data).unwrap();
                out = z.finish().unwrap();
            }
        }
        out
    }

    /// A file with three keys in a key block and records that cross the ends of their blocks.
    /// The last two keys share a record.
    fn file(&self, entries: &[(String, Vec<u8>)]) -> Vec<u8> {
        let xml = format!(
            "<Dictionary GeneratedByEngineVersion=\"{}\" Encrypted=\"{}\" Encoding=\"{}\" Title=\"a &amp; b\"/>\r\n\0",
            if self.v2 { "2.0" } else { "1.2" },
            if self.encrypted { "2" } else { "No" },
            if self.is_mdd { "" } else { self.encoding }
        );
        let xml: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut out = (xml.len() as u32).to_be_bytes().to_vec();
        out.extend(xml);
        out.extend([0; 4]);

        let (mut records, mut keys) = (Vec::new(), Vec::new());
        for (i, (k, r)) in entries.iter().enumerate() {
            let at = if i + 1 == entries.len() { records.len() - r.len() } else { records.len() };
            keys.push((at, self.encode(k)));
            if i + 1 < entries.len() {
                records.extend(r);
            }
        }
        let (mut info, mut key_blocks) = (Vec::new(), Vec::new());
        for part in keys.chunks(3) {
            let mut data = Vec::new();
            for (at, k) in part {
                data.extend(self.number(*at));
                data.extend(k);
                data.extend(vec![0; self.unit()]);
            }
            let block = self.block(&data);
            info.extend(self.number(part.len()));
            for (_, k) in [&part[0], &part[part.len() - 1]] {
                let n = k.len() / self.unit();
                if self.v2 {
                    info.extend((n as u16).to_be_bytes());
                    info.extend(k);
                    info.extend(vec![0; self.unit()]);
                } else {
                    info.push(n as u8);
                    info.extend(k);
                }
            }
            info.extend(self.number(block.len()));
            info.extend(self.number(data.len()));
            key_blocks.extend(block);
        }
        let info_size = info.len();
        if self.v2 {
            info = self.block(&info);
        }
        if self.encrypted {
            let mut seed = info[4..8].to_vec();
            seed.extend(0x3695u32.to_le_bytes());
            let key = Ripemd128::digest(&seed);
            let mut previous = 0x36;
            for (i, b) in info[8..].iter_mut().enumerate() {
                let t = *b ^ previous ^ i as u8 ^ key[i % 16];
                *b = t.rotate_left(4);
                previous = *b;
            }
        }
        out.extend(self.number(keys.len().div_ceil(3)));
        out.extend(self.number(keys.len()));
        if self.v2 {
            out.extend(self.number(info_size));
        }
        out.extend(self.number(info.len()));
        out.extend(self.number(key_blocks.len()));
        if self.v2 {
            out.extend([0; 4]);
        }
        out.extend(info);
        out.extend(key_blocks);

        let (mut table, mut blocks) = (Vec::new(), Vec::new());
        for part in records.chunks(70) {
            let block = self.block(part);
            table.extend(self.number(block.len()));
            table.extend(self.number(part.len()));
            blocks.extend(block);
        }
        for n in [records.len().div_ceil(70), keys.len(), table.len(), blocks.len()] {
            out.extend(self.number(n));
        }
        out.extend(table);
        out.extend(blocks);
        out
    }

    fn entries(&self) -> Vec<(String, Vec<u8>)> {
        let mut v: Vec<(String, Vec<u8>)> = ["a", "ab", "字", "字典", "long word", "x", "y"]
            .iter()
            .enumerate()
            .map(|(i, k)| (k.to_string(), if self.is_mdd { vec![i as u8; i * 17 + 1] } else { self.encode(&format!("<b>{k}</b> {}\r\n\0", "字 text ".repeat(i * 2))) }))
            .collect();
        v.push(("z".into(), v[v.len() - 1].1.clone()));
        v
    }
}

fn kinds() -> Vec<Kind> {
    let mut v = Vec::new();
    for blocks in [0, 1, 2] {
        for v2 in [false, true] {
            for (is_mdd, encoding) in [(false, "UTF-8"), (false, "UTF-16"), (true, "")] {
                v.push(Kind { v2, is_mdd, encoding, encrypted: v2 && encoding == "UTF-16", blocks });
            }
        }
    }
    v.push(Kind { v2: false, is_mdd: false, encoding: "GBK", encrypted: false, blocks: 0 });
    v.push(Kind { v2: true, is_mdd: false, encoding: "BIG5", encrypted: false, blocks: 1 });
    v
}

/// The made-up files, and the dictionaries `odix-tools` is tested with.
fn files() -> Vec<(String, bool, Vec<u8>)> {
    let mut v: Vec<_> = kinds().iter().map(|k| (format!("{k:?}"), k.is_mdd, k.file(&k.entries()))).collect();
    for e in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/data")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|e| e == "mdx") {
            v.push((p.display().to_string(), false, std::fs::read(&p).unwrap()));
        }
    }
    assert!(v.len() > kinds().len());
    v
}

/// Several files at a time, but not on rayon's threads: reading with
/// `for_each_record_par` waits for those.
fn each_file(f: impl Fn(&str, bool, &[u8]) + Sync) {
    let (files, next) = (files(), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            s.spawn(|| {
                while let Some((name, is_mdd, whole)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    f(name, *is_mdd, whole);
                }
            });
        }
    });
}

/// Reads a damaged file. Returns whether that worked without an error.
fn try_reading(bytes: &[u8], is_mdd: bool, inflater: Inflater, par: bool, what: &dyn Fn() -> String) -> bool {
    let read = catch_unwind(AssertUnwindSafe(|| match mdx(bytes, is_mdd, inflater) {
        Ok(m) => read_all(&m, par).is_ok(),
        Err(e) => {
            let e = format!("{e:#}");
            assert!(e.contains("made-up") || e.contains("not supported") || e.contains("registration code"), "{e}");
            false
        }
    }));
    let ok = read.unwrap_or_else(|_| panic!("{} {inflater:?}", what()));
    let largest = LARGEST.load(Ordering::Relaxed);
    assert!(largest <= trusted_size(0), "{}: {largest} bytes allocated", what());
    ok
}

const BOTH: [Inflater; 2] = [Inflater::Standard, Inflater::Libdeflate];

#[test]
fn whole_files_are_read() {
    for k in kinds() {
        for inflater in BOTH {
            let m = mdx(&k.file(&k.entries()), k.is_mdd, inflater).unwrap();
            assert_eq!(read_all(&m, true).unwrap(), k.entries(), "{k:?}");
            assert_eq!((m.header["Title"].as_str(), m.key_block_count, m.key_blocks[1].first.as_str()), ("a & b", 3, "字典"));
        }
    }
}

#[test]
fn cut_off_files_give_an_error() {
    each_file(|name, is_mdd, whole| {
        for n in 0..whole.len() {
            for inflater in BOTH {
                assert!(!try_reading(&whole[..n], is_mdd, inflater, n % 8 == 0, &|| format!("{name} cut off at {n}")), "{name} cut off at {n} was read");
            }
        }
    });
}

#[test]
fn damaged_files_do_no_harm() {
    let start = |b: &[u8]| 8 + be(&b[..4]) as usize;
    each_file(|name, is_mdd, whole| {
        let mut tries = 0;
        let mut read = |f: &mut dyn FnMut(&mut Vec<u8>), what: &dyn Fn() -> String| {
            let mut b = whole.to_vec();
            f(&mut b);
            // Starting threads takes most of the time, so not for every one.
            tries += 1;
            try_reading(&b, is_mdd, BOTH[tries % 2], tries % 16 < 2, what);
        };
        // Every byte after the header, and numbers of either size over it.
        for at in start(whole)..whole.len() {
            for x in [0u8, 1, 0xff] {
                read(&mut |b| b[at] = if x == 1 { b[at] ^ 1 } else { x }, &|| format!("{name}: byte {at} is {x}"));
            }
            for (n, size) in [(0, 8), (1 << 24, 4), (u32::MAX as u64, 4), (1 << 40, 8), (u64::MAX - 7, 8), (u64::MAX, 8)] {
                read(&mut |b| b[at..].iter_mut().zip(&n.to_be_bytes()[8 - size..]).for_each(|(b, n)| *b = *n), &|| format!("{name}: {n} at {at}"));
            }
        }
        // The header's own bytes matter less: every one once.
        for at in 0..start(whole) {
            read(&mut |b| b[at] = !b[at], &|| format!("{name}: byte {at} turned over"));
        }
        // Several places at once, also moved or missing parts.
        let mut r = Random(whole.len() as u64 * 7919 + 1);
        for round in 0..500 {
            read(&mut |b| {
                for _ in 0..1 + r.below(4) {
                    let (at, n) = (r.below(b.len()), 1 + r.below(12));
                    let end = (at + n).min(b.len());
                    match r.below(4) {
                        0 => drop(b.drain(at..end)),
                        1 => b.extend_from_within(at..end),
                        2 => b[at..end].reverse(),
                        _ => b[at] = r.below(256) as u8,
                    }
                }
            }, &|| format!("{name}: round {round}"));
        }
    });
}

#[test]
fn lzo_gives_what_the_library_gives() {
    let mut r = Random(42);
    for round in 0..400 {
        // From random to very repetitive, some longer than the farthest copy (48 KB).
        let (len, letters, words) = (1 + r.below(if round % 20 == 0 { 200_000 } else { 3000 }), 1 + r.below(256), r.below(3));
        let mut data: Vec<u8> = Vec::new();
        while data.len() < len {
            if words > 0 && data.len() > 10 && r.below(3) > 0 {
                let at = r.below(data.len());
                let n = r.below(if words == 1 { 20 } else { 2000 }).min(data.len() - at);
                data.extend_from_within(at..at + n);
            } else {
                data.push(r.below(letters) as u8);
            }
        }
        let packed = lzokay_native::compress(&data).unwrap();
        assert!(lzo::decompress(&packed, 0).unwrap() == data, "round {round}");

        // Damaged: the same result, or an error where the library fails or panics.
        for _ in 0..20 {
            let mut bad = packed.clone();
            let at = r.below(bad.len().min(3000));
            bad[at] = r.below(256) as u8;
            bad.truncate(if r.below(4) == 0 { r.below(bad.len()) } else { bad.len() });
            let theirs = catch_unwind(|| lzokay_native::decompress_all(&bad, None).ok()).ok().flatten();
            assert!(lzo::decompress(&bad, 0).ok() == theirs, "round {round}, byte {at}");
        }
    }
}

/// Opening already finds sizes and places that can't be right, and says where.
#[test]
fn impossible_sizes_are_named() {
    let k = kinds()[3];
    assert!(k.v2 && k.blocks == 0 && !k.encrypted);
    let whole = k.file(&k.entries());
    let m = mdx(&whole, false, Inflater::Libdeflate).unwrap();
    let table = m.record_blocks[0].file_offset as usize - 16 * m.record_blocks.len();
    let with = |changes: &[(usize, u64)]| {
        let mut b = whole.clone();
        for &(at, n) in changes {
            b[at..at + 8].copy_from_slice(&n.to_be_bytes());
        }
        mdx(&b, false, Inflater::Libdeflate).err().unwrap().to_string()
    };
    // The first key block starts with 8 bytes about its compression, then the first key's place.
    assert_eq!(with(&[(m.key_blocks[0].file_offset + 8, m.total_record_size + 1)]), "made-up is damaged or cut off: a key's record is outside the records");
    assert_eq!(with(&[(table + 8, u64::MAX)]), "made-up is damaged or cut off: record block 1 has an impossible size");
    assert_eq!(with(&[(table + 16, 1 << 40)]), "made-up is damaged or cut off: record block 1 goes past its end");
    assert_eq!(with(&[(table - 32, u64::MAX)]), "made-up is damaged or cut off: the record block table goes past its end");
}
