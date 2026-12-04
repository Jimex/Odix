//! Opened dictionaries for the benchmark.
//!
//! `OdixDict` holds the public `Odix` reader (for the strategies that use the
//! current API) plus its own read-only views of the KEYS, MULT and HWRD
//! sections, so the proposed strategies can be prototyped here without
//! changing odix-core. Both views map the same file, so they share pages.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use fst::Map;
use odix_core::format::{self, sec};
use odix_core::{varint, Odix, NormProfile};
use memmap2::Mmap;

#[derive(Clone)]
pub struct Slice {
    map: Arc<Mmap>,
    start: usize,
    end: usize,
}

impl AsRef<[u8]> for Slice {
    fn as_ref(&self) -> &[u8] {
        &self.map[self.start..self.end]
    }
}

pub struct OdixDict {
    pub name: String,
    pub path: PathBuf,
    pub odix: Odix,
    pub keys: Map<Slice>,
    keys_view: Slice,
    mult: Slice,
    hwrd: Slice,
    /// Index into the group's distinct normalization profiles.
    pub profile: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    pub dict: u16,
    pub entry: u32,
    pub variant: bool,
}

/// How to warm a dictionary's lookup structures after it is opened.
#[derive(Clone, Debug, PartialEq)]
pub enum Prefetch {
    None,
    /// madvise(WILLNEED) on the last n bytes of KEYS, where the FST keeps its root.
    Tail(usize),
    /// madvise(WILLNEED) on all of KEYS, MULT and HWRD.
    Sections,
    /// Walk the FST breadth-first to this depth, touching every node on the way.
    Walk(u32),
    /// pread the last n bytes of KEYS into a scratch buffer (fills the page cache).
    ReadTail(usize),
    /// pread all of KEYS.
    ReadKeys,
    /// pread all of KEYS, MULT and HWRD.
    ReadSections,
}

impl Prefetch {
    pub fn parse(s: &str) -> anyhow::Result<Prefetch> {
        Ok(match s {
            "none" => Prefetch::None,
            "sections" => Prefetch::Sections,
            "readkeys" => Prefetch::ReadKeys,
            "readsections" => Prefetch::ReadSections,
            _ if s.starts_with("readtail") => {
                let t = &s[8..];
                let (num, mul) = if let Some(k) = t.strip_suffix('k') { (k, 1024) } else if let Some(m) = t.strip_suffix('m') { (m, 1 << 20) } else { (t, 1) };
                Prefetch::ReadTail(num.parse::<usize>()? * mul)
            }
            _ if s.starts_with("tail") => {
                let t = &s[4..];
                let (num, mul) = if let Some(k) = t.strip_suffix('k') { (k, 1024) } else if let Some(m) = t.strip_suffix('m') { (m, 1 << 20) } else { (t, 1) };
                Prefetch::Tail(num.parse::<usize>()? * mul)
            }
            _ if s.starts_with("walk") => Prefetch::Walk(s[4..].parse()?),
            _ => anyhow::bail!("unknown prefetch mode {s}: use none, tail<N>k, tail<N>m, sections or walk<depth>"),
        })
    }
}

impl OdixDict {
    /// Starts warming this dictionary. Returns bytes advised (Tail, Sections) or
    /// nodes touched (Walk). madvise is asynchronous: the kernel queues the
    /// reads and returns.
    pub fn prefetch(&self, mode: &Prefetch) -> usize {
        match mode {
            Prefetch::None => 0,
            Prefetch::Tail(n) => {
                let k = &self.keys_view;
                let start = k.end.saturating_sub(*n).max(k.start);
                advise(&k.map, start, k.end)
            }
            Prefetch::Sections => {
                let k = &self.keys_view;
                advise(&k.map, k.start, k.end) + advise(&self.mult.map, self.mult.start, self.mult.end) + advise(&self.hwrd.map, self.hwrd.start, self.hwrd.end)
            }
            Prefetch::ReadTail(n) => {
                let k = &self.keys_view;
                read_range(&self.path, k.end.saturating_sub(*n).max(k.start), k.end)
            }
            Prefetch::ReadKeys => read_range(&self.path, self.keys_view.start, self.keys_view.end),
            Prefetch::ReadSections => {
                read_range(&self.path, self.keys_view.start, self.keys_view.end)
                    + read_range(&self.path, self.mult.start, self.mult.end)
                    + read_range(&self.path, self.hwrd.start, self.hwrd.end)
            }
            Prefetch::Walk(depth) => {
                let fst = self.keys.as_fst();
                let mut seen = std::collections::HashSet::new();
                let mut level = vec![fst.root().addr()];
                let mut touched = 0usize;
                for _ in 0..*depth {
                    let mut next = Vec::new();
                    for addr in level {
                        if !seen.insert(addr) {
                            continue;
                        }
                        let node = fst.node(addr);
                        touched += 1;
                        for t in node.transitions() {
                            next.push(t.addr);
                        }
                    }
                    level = next;
                }
                touched
            }
        }
    }
}

/// Reads [start, end) of the file with pread in 1 MB pieces and throws the
/// bytes away; the point is the page cache it fills. Returns bytes read.
fn read_range(path: &Path, start: usize, end: usize) -> usize {
    if end <= start {
        return 0;
    }
    let Ok(f) = std::fs::File::open(path) else { return 0 };
    let mut buf = vec![0u8; (end - start).min(1 << 20)];
    let mut pos = start;
    while pos < end {
        let n = (end - pos).min(buf.len());
        #[cfg(unix)]
        let r = std::os::unix::fs::FileExt::read_at(&f, &mut buf[..n], pos as u64);
        #[cfg(windows)]
        let r = std::os::windows::fs::FileExt::seek_read(&f, &mut buf[..n], pos as u64);
        match r {
            Ok(0) | Err(_) => break,
            Ok(k) => pos += k,
        }
    }
    pos - start
}

#[cfg(unix)]
fn advise(map: &Mmap, start: usize, end: usize) -> usize {
    if end <= start {
        return 0;
    }
    let page = 4096;
    let s = start / page * page;
    match map.advise_range(memmap2::Advice::WillNeed, s, end - s) {
        Ok(()) => end - s,
        Err(_) => 0,
    }
}

#[cfg(not(unix))]
fn advise(_map: &Mmap, _start: usize, _end: usize) -> usize {
    0
}

impl OdixDict {
    pub fn open(path: &Path, profiles: &mut Vec<NormProfile>) -> Result<OdixDict> {
        let odix = Odix::open(path).with_context(|| format!("opening {}", path.display()))?;
        let f = std::fs::File::open(path)?;
        let map = Arc::new(unsafe { Mmap::map(&f)? });
        let view = |kind: [u8; 4]| -> Result<Slice> {
            let s = odix.sections.iter().find(|s| s.kind == kind).ok_or_else(|| anyhow!("no {} section", String::from_utf8_lossy(&kind)))?;
            Ok(Slice { map: map.clone(), start: s.offset as usize, end: (s.offset + s.length) as usize })
        };
        let keys_view = view(sec::KEYS)?;
        let keys = Map::new(keys_view.clone())?;
        let mult = view(sec::MULT).unwrap_or(Slice { map: map.clone(), start: 0, end: 0 });
        let hwrd = view(sec::HWRD)?;
        let np = odix.meta.normalization.clone();
        let profile = match profiles.iter().position(|p| *p == np) {
            Some(i) => i,
            None => {
                profiles.push(np);
                profiles.len() - 1
            }
        };
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(OdixDict { name, path: path.to_owned(), odix, keys, keys_view, mult, hwrd, profile })
    }

    /// The same decoding as `Odix::hits_for_value`, written against our view.
    pub fn hits(&self, dict: u16, v: u64, out: &mut Vec<Hit>) {
        let id = v as u32;
        match v >> 62 {
            format::KIND_SINGLE => out.push(Hit { dict, entry: id, variant: false }),
            format::KIND_VARIANT => out.push(Hit { dict, entry: id, variant: true }),
            _ => {
                let s = self.mult.as_ref();
                let mut pos = (v & 0xFFFF_FFFF) as usize;
                let n = varint::read_usize(s, &mut pos).unwrap_or(0);
                for _ in 0..n {
                    let Ok(x) = varint::read(s, &mut pos) else { break };
                    out.push(Hit { dict, entry: (x >> 1) as u32, variant: x & 1 == 1 });
                }
            }
        }
    }

    /// Decodes the display headwords of `ids` (sorted ascending) in one pass
    /// per HWRD block, appending them to `out` in the same order.
    pub fn headwords_sorted(&self, ids: &[u32], out: &mut Vec<String>) {
        let s = self.hwrd.as_ref();
        let per = format::HWRD_BLOCK;
        let mut cur: Vec<u8> = Vec::with_capacity(64);
        let mut i = 0;
        while i < ids.len() {
            let block = ids[i] / per;
            let mut pos = u32::from_le_bytes(s[4 + 4 * block as usize..8 + 4 * block as usize].try_into().unwrap()) as usize;
            let len = varint::read_usize(s, &mut pos).unwrap_or(0);
            cur.clear();
            cur.extend_from_slice(&s[pos..pos + len]);
            pos += len;
            let mut at = block * per;
            while i < ids.len() && ids[i] / per == block {
                while at < ids[i] {
                    let shared = varint::read_usize(s, &mut pos).unwrap_or(0);
                    let sl = varint::read_usize(s, &mut pos).unwrap_or(0);
                    cur.truncate(shared);
                    cur.extend_from_slice(&s[pos..pos + sl]);
                    pos += sl;
                    at += 1;
                }
                out.push(String::from_utf8_lossy(&cur).into_owned());
                i += 1;
            }
        }
    }
}

// ----- MDX baselines ---------------------------------------------------------------------

/// How DictTango's MDict reader compares keys (`processMyText`): with
/// StripKey (the default for MDict 2.0) it removes ` @_&$/.,-'()[]#<>!` and
/// newlines, then lowercases unless KeyCaseSensitive is set.
#[derive(Clone, Copy)]
pub struct MdxFold {
    strip: bool,
    lower: bool,
}

impl MdxFold {
    pub fn of(m: &mdx::Mdx) -> MdxFold {
        let strip = match m.header.get("StripKey") {
            Some(v) => v.eq_ignore_ascii_case("yes"),
            None => m.v2,
        };
        MdxFold { strip, lower: !m.header_flag("KeyCaseSensitive") }
    }

    pub fn apply(&self, s: &str) -> String {
        let t: String = if self.strip {
            s.chars().filter(|c| !" @_&$/.,-'()[]#<>!\n".contains(*c)).collect()
        } else {
            s.to_owned()
        };
        if self.lower {
            t.to_lowercase()
        } else {
            t
        }
    }
}

/// Lowercase only: how results are compared with ODIX's keys.
pub fn fold(s: &str) -> String {
    s.to_lowercase()
}

/// Upper bound of an optimized MDX reader: every key decompressed at open and
/// kept, folded and sorted, in memory.
pub struct MdxInMemory {
    pub fold: MdxFold,
    sorted: Vec<(String, u32)>,
    display: Vec<String>,
}

impl MdxInMemory {
    pub fn open(path: &Path) -> Result<MdxInMemory> {
        let m = mdx::Mdx::open(path, mdx::Inflater::Libdeflate)?;
        let fold = MdxFold::of(&m);
        let mut sorted: Vec<(String, u32)> = m.keys.iter().enumerate().map(|(i, k)| (fold.apply(&k.key), i as u32)).collect();
        sorted.sort_unstable();
        sorted.shrink_to_fit();
        let mut display: Vec<String> = m.keys.into_iter().map(|k| k.key).collect();
        display.shrink_to_fit();
        Ok(MdxInMemory { fold, sorted, display })
    }

    /// `p` is already folded with `self.fold`. Pushes (folded key, display key).
    pub fn prefix<'a>(&'a self, p: &str, limit: usize, out: &mut Vec<(&'a str, &'a str)>) {
        let start = self.sorted.partition_point(|(k, _)| k.as_str() < p);
        for (k, i) in self.sorted[start..].iter().take_while(|(k, _)| k.starts_with(p)).take(limit) {
            out.push((k.as_str(), self.display[*i as usize].as_str()));
        }
    }
}

/// What DictTango's MDict reader does today (`MDict.matchKeyword`): keep only
/// the key block index; for each search, binary-search the index by last key,
/// decompress that key block, find the key boundaries, binary-search inside
/// the block, then decode keys forward while they match, moving on to the
/// next block if the matches run past the end. No key-block cache.
pub struct MdxOnDemand {
    pub fold: MdxFold,
    mdx: mdx::Mdx,
    /// Folded last key of each key block.
    lasts: Vec<String>,
}

impl MdxOnDemand {
    pub fn open(path: &Path) -> Result<MdxOnDemand> {
        let mut mdx = mdx::Mdx::open(path, mdx::Inflater::Libdeflate)?;
        // Only the key block index stays in memory, as in the app.
        mdx.keys = Vec::new();
        mdx.keys.shrink_to_fit();
        let fold = MdxFold::of(&mdx);
        let lasts = mdx.key_blocks.iter().map(|b| fold.apply(&b.last)).collect();
        Ok(MdxOnDemand { fold, mdx, lasts })
    }

    fn key_at(&self, block: &[u8], (s, e): (usize, usize)) -> String {
        mdx::decode_text(self.mdx.encoding, &block[s..e])
    }

    /// `p` is already folded with `self.fold`. Pushes (folded key, display key).
    pub fn prefix(&self, p: &str, limit: usize, out: &mut Vec<(String, String)>) {
        let mut b = self.lasts.partition_point(|l| l.as_str() < p);
        let utf16 = self.mdx.encoding == mdx::TextEncoding::Utf16Le;
        let id_len = if self.mdx.v2 { 8 } else { 4 };
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut first_block = true;
        while b < self.mdx.key_blocks.len() {
            let Ok(block) = self.mdx.key_block_bytes(b) else { return };
            // Key boundaries, as the app's wordOffsetList.
            spans.clear();
            let mut i = 0;
            while i + id_len <= block.len() {
                i += id_len;
                let s = i;
                if utf16 {
                    while i + 1 < block.len() && !(block[i] == 0 && block[i + 1] == 0) {
                        i += 2;
                    }
                    spans.push((s, i));
                    i += 2;
                } else {
                    while i < block.len() && block[i] != 0 {
                        i += 1;
                    }
                    spans.push((s, i));
                    i += 1;
                }
            }
            // First key not before the prefix (binary search, decoding only the probes).
            let start = if first_block {
                let (mut lo, mut hi) = (0, spans.len());
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if self.fold.apply(&self.key_at(&block, spans[mid])).as_str() < p {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                lo
            } else {
                0
            };
            first_block = false;
            for &sp in &spans[start..] {
                let display = self.key_at(&block, sp);
                let f = self.fold.apply(&display);
                if !f.starts_with(p) {
                    return;
                }
                out.push((f, display));
                if out.len() >= limit {
                    return;
                }
            }
            b += 1;
        }
    }
}
