//! The ODIX reader. Opening reads the header and section table and maps the
//! file; nothing is decompressed until an entry is shown.

use std::fs::File;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use fst::{IntoStreamer, Map, Streamer};
use memmap2::Mmap;

use crate::error::{corrupt, Error, Result};
use crate::format::{self, sec, Header, Meta, SectionEntry, SectionType};
use crate::lev;
use crate::render::{self, Styles, Templates};
use crate::user::{self, UserItem};
use crate::varint;

/// A range of the mapped file, usable as FST storage.
#[derive(Clone)]
pub struct Bytes {
    map: Arc<Mmap>,
    start: usize,
    end: usize,
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.map[self.start..self.end]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub entry_id: u32,
    /// Reached through a variant or redirect key rather than the headword.
    pub variant: bool,
}

#[derive(Clone, Debug)]
pub struct KeyMatch {
    /// The normalized key.
    pub key: String,
    pub hits: Vec<Hit>,
    /// Edit distance from the query (0 for exact and prefix matches).
    pub distance: u8,
}

type Range = (usize, usize);

struct DecodeState {
    dctx: zstd_safe::DCtx<'static>,
    /// Most recently used first.
    cache: Vec<(u32, Vec<u8>)>,
    spare: Vec<Vec<u8>>,
}

pub struct Odix {
    pub(crate) map: Arc<Mmap>,
    pub header: Header,
    pub sections: Vec<SectionEntry>,
    pub meta: Meta,
    pub(crate) keys: Map<Bytes>,
    vars: Option<(Map<Bytes>, Range)>,
    mult: Range,
    hwrd: Range,
    bidx: Range,
    blks: Range,
    zdic: Option<Range>,
    tmpl: Option<Range>,
    user: Option<Range>,
    pub(crate) ftsi: Option<Map<Bytes>>,
    pub(crate) ftsp: Range,
    pub(crate) ftsn: Range,
    ddict: OnceLock<zstd_safe::DDict<'static>>,
    templates: OnceLock<Templates>,
    user_items: OnceLock<Vec<UserItem>>,
    styles: Styles,
    state: Mutex<Option<DecodeState>>,
    cache_capacity: usize,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

impl Odix {
    pub fn open(path: impl AsRef<Path>) -> Result<Odix> {
        let f = File::open(path)?;
        Self::from_file(&f)
    }

    /// Opens an already-open file, for example one from an Android
    /// `ParcelFileDescriptor`. The file can be closed afterwards.
    pub fn from_file(f: &File) -> Result<Odix> {
        // SAFETY: ODIX files are written once and renamed into place; readers
        // must not open a file that is being replaced.
        let map = unsafe { Mmap::map(f)? };
        Self::from_mmap(Arc::new(map))
    }

    fn from_mmap(map: Arc<Mmap>) -> Result<Odix> {
        let header = Header::parse(&map)?;
        if header.major != format::MAJOR {
            return Err(Error::Unsupported(format!("ODIX major version {}", header.major)));
        }
        if header.flags & format::FLAG_ENCRYPTED != 0 {
            return Err(Error::Unsupported("encrypted content".into()));
        }
        let t0 = header.section_table_offset as usize;
        let t1 = t0 + header.section_count as usize * format::SECTION_ENTRY_LEN;
        if t1 > map.len() {
            return corrupt("section table out of range");
        }
        if format::header_crc(&map[..format::HEADER_LEN], &map[t0..t1]) != header.crc {
            return corrupt("header checksum mismatch");
        }
        let mut sections = Vec::with_capacity(header.section_count as usize);
        for i in 0..header.section_count as usize {
            let o = t0 + i * format::SECTION_ENTRY_LEN;
            let s = SectionEntry::parse(&map[o..o + format::SECTION_ENTRY_LEN]);
            if s.offset.checked_add(s.length).map_or(true, |e| e > map.len() as u64) {
                return corrupt(format!("section {} out of range", s.name()));
            }
            if s.flags & format::SECTION_CRITICAL != 0 && !sec::KNOWN.contains(&s.kind) {
                return Err(Error::Unsupported(format!("critical section {}", s.name())));
            }
            sections.push(s);
        }
        let find = |k: SectionType| -> Option<Range> {
            sections.iter().find(|s| s.kind == k).map(|s| (s.offset as usize, (s.offset + s.length) as usize))
        };
        let need = |k: SectionType| -> Result<Range> {
            find(k).ok_or_else(|| Error::Corrupt(format!("missing {} section", String::from_utf8_lossy(&k))))
        };
        let meta_r = need(sec::META)?;
        let meta: Meta = serde_json::from_slice(&map[meta_r.0..meta_r.1])
            .map_err(|e| Error::Corrupt(format!("META: {e}")))?;
        if !meta.normalization.is_supported() {
            return Err(Error::Unsupported(format!("normalization profile {}", meta.normalization.name)));
        }
        let keys_r = need(sec::KEYS)?;
        let keys = Map::new(Bytes { map: map.clone(), start: keys_r.0, end: keys_r.1 })
            .map_err(|e| Error::Corrupt(format!("KEYS: {e}")))?;
        let ftsi = match find(sec::FTSI) {
            Some(r) => {
                match &meta.tokenizer {
                    Some(t) if t.is_supported() => {}
                    Some(t) => return Err(Error::Unsupported(format!("tokenizer profile {}", t.name))),
                    None => return corrupt("FTSI without a tokenizer profile"),
                }
                Some(Map::new(Bytes { map: map.clone(), start: r.0, end: r.1 })
                    .map_err(|e| Error::Corrupt(format!("FTSI: {e}")))?)
            }
            None => None,
        };
        let vars = match find(sec::VARS) {
            Some(r) if r.1 - r.0 >= 4 => {
                let n = u32_at(&map, r.0) as usize;
                let fe = r.0 + 4 + n;
                if fe > r.1 {
                    return corrupt("VARS FST out of range");
                }
                let m = Map::new(Bytes { map: map.clone(), start: r.0 + 4, end: fe }).map_err(|e| Error::Corrupt(format!("VARS: {e}")))?;
                Some((m, (fe, r.1)))
            }
            _ => None,
        };
        let styles = render::styles_from_meta(&meta.compact_styles);
        Ok(Odix {
            vars,
            mult: find(sec::MULT).unwrap_or((0, 0)),
            hwrd: need(sec::HWRD)?,
            bidx: need(sec::BIDX)?,
            blks: need(sec::BLKS)?,
            zdic: find(sec::ZDIC),
            tmpl: find(sec::TMPL),
            user: find(sec::USER),
            ftsp: find(sec::FTSP).unwrap_or((0, 0)),
            ftsn: find(sec::FTSN).unwrap_or((0, 0)),
            ftsi,
            keys,
            meta,
            header,
            sections,
            map,
            ddict: OnceLock::new(),
            templates: OnceLock::new(),
            user_items: OnceLock::new(),
            styles,
            state: Mutex::new(None),
            cache_capacity: 32,
        })
    }

    pub(crate) fn slice(&self, r: Range) -> &[u8] {
        &self.map[r.0..r.1]
    }

    pub fn entry_count(&self) -> u32 {
        self.header.entry_count
    }

    pub fn key_count(&self) -> u32 {
        self.header.key_count
    }

    pub fn uuid(&self) -> String {
        format::uuid_string(&self.header.uuid)
    }

    /// Checks every section's XXH3-64. Meant for install or a verify command,
    /// not for every open.
    pub fn verify(&self) -> Result<()> {
        for s in &self.sections {
            let data = &self.map[s.offset as usize..(s.offset + s.length) as usize];
            if xxhash_rust::xxh3::xxh3_64(data) != s.checksum {
                return corrupt(format!("section {} checksum mismatch", s.name()));
            }
        }
        Ok(())
    }

    // ----- headwords and keys ----------------------------------------------

    /// The display headword (or page title) of an entry.
    pub fn headword(&self, id: u32) -> Result<String> {
        if id >= self.header.entry_count {
            return Err(Error::NoEntry(id));
        }
        let s = self.slice(self.hwrd);
        let block = (id / format::HWRD_BLOCK) as usize;
        if 4 + 4 * block + 4 > s.len() || block >= u32_at(s, 0) as usize {
            return corrupt("HWRD block out of range");
        }
        let mut pos = u32_at(s, 4 + 4 * block) as usize;
        let len = varint::read_usize(s, &mut pos)?;
        let mut cur = s.get(pos..pos + len).ok_or_else(|| Error::Corrupt("HWRD".into()))?.to_vec();
        pos += len;
        for _ in 0..id % format::HWRD_BLOCK {
            let shared = varint::read_usize(s, &mut pos)?;
            let sl = varint::read_usize(s, &mut pos)?;
            cur.truncate(shared);
            cur.extend_from_slice(s.get(pos..pos + sl).ok_or_else(|| Error::Corrupt("HWRD".into()))?);
            pos += sl;
        }
        String::from_utf8(cur).map_err(|_| Error::Corrupt("HWRD is not UTF-8".into()))
    }

    pub(crate) fn hits_for_value(&self, v: u64, out: &mut Vec<Hit>) -> Result<()> {
        let id = v as u32;
        match v >> 62 {
            format::KIND_SINGLE => out.push(Hit { entry_id: id, variant: false }),
            format::KIND_VARIANT => out.push(Hit { entry_id: id, variant: true }),
            format::KIND_MULTI => {
                let s = self.slice(self.mult);
                let mut pos = (v & 0xFFFF_FFFF) as usize;
                let n = varint::read_usize(s, &mut pos)?;
                for _ in 0..n {
                    let x = varint::read(s, &mut pos)?;
                    out.push(Hit { entry_id: (x >> 1) as u32, variant: x & 1 == 1 });
                }
            }
            _ => return corrupt("bad KEYS value"),
        }
        Ok(())
    }

    /// The original spellings of the variant keys stored under a normalized
    /// key, with their entry ids (VARS). Empty when the file has no VARS or
    /// every variant under the key is spelled as the key.
    pub fn variant_spellings(&self, key: &str) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        let Some((v, lists)) = &self.vars else { return out };
        let mut lo = key.as_bytes().to_vec();
        lo.push(0);
        let mut hi = key.as_bytes().to_vec();
        hi.push(1);
        let mut s = v.range().ge(&lo).lt(&hi).into_stream();
        let l = self.slice(*lists);
        while let Some((k, val)) = s.next() {
            let sp = String::from_utf8_lossy(&k[lo.len()..]).into_owned();
            if val >> 63 == 0 {
                out.push((sp, val as u32));
            } else {
                let mut pos = (val & 0xFFFF_FFFF) as usize;
                let Ok(n) = varint::read_usize(l, &mut pos) else { break };
                for _ in 0..n {
                    let Ok(id) = varint::read(l, &mut pos) else { break };
                    out.push((sp.clone(), id as u32));
                }
            }
        }
        out
    }

    pub fn normalize(&self, s: &str) -> String {
        self.meta.normalization.normalize(s)
    }

    /// Calls `f` with every variant or redirect key, spelled as in the source
    /// (VARS) or else as the key, and the entry it leads to. Headwords are not
    /// included; see [`Odix::headword`].
    pub fn for_each_variant(&self, mut f: impl FnMut(&str, u32)) -> Result<()> {
        let mut stream = self.keys.stream();
        let mut hits = Vec::new();
        while let Some((k, v)) = stream.next() {
            hits.clear();
            self.hits_for_value(v, &mut hits)?;
            if !hits.iter().any(|h| h.variant) {
                continue;
            }
            let key = String::from_utf8_lossy(k).into_owned();
            let spellings = self.variant_spellings(&key);
            for h in hits.iter().filter(|h| h.variant) {
                let mut any = false;
                for (s, _) in spellings.iter().filter(|(_, id)| *id == h.entry_id) {
                    f(s, h.entry_id);
                    any = true;
                }
                if !any {
                    f(&key, h.entry_id);
                }
            }
        }
        Ok(())
    }

    /// Exact lookup: every entry under the query's key, ordered by [`Odix::rank`].
    pub fn lookup(&self, query: &str) -> Result<Vec<Hit>> {
        let key = self.normalize(query);
        let mut hits = Vec::new();
        if let Some(v) = self.keys.get(key.as_bytes()) {
            self.hits_for_value(v, &mut hits)?;
        }
        self.rank(&key, query, &mut hits)?;
        Ok(hits)
    }

    /// Orders the hits under one key for a query, in one pass and without sorting:
    /// 1. entries whose display headword is the query as typed,
    /// 2. entries reached by a redirect spelled as typed (VARS),
    /// 3. either of those ignoring case,
    /// 4. the rest.
    ///
    /// Entry-id order is kept within each group. Nothing is dropped.
    pub fn rank(&self, key: &str, query: &str, hits: &mut Vec<Hit>) -> Result<()> {
        if hits.len() < 2 {
            return Ok(());
        }
        let q = query.trim();
        let ql = q.to_lowercase();
        let spellings = if hits.iter().any(|h| h.variant) { self.variant_spellings(key) } else { Vec::new() };
        let mut groups: [Vec<Hit>; 4] = Default::default();
        for h in hits.drain(..) {
            let mut g = 3;
            if !h.variant {
                let hw = self.headword(h.entry_id)?;
                if hw == q {
                    g = 0;
                } else if hw.to_lowercase() == ql {
                    g = 2;
                }
            } else {
                let mut any = false;
                for (s, _) in spellings.iter().filter(|(_, id)| *id == h.entry_id) {
                    any = true;
                    if s == q {
                        g = 1;
                        break;
                    } else if s.to_lowercase() == ql {
                        g = 2;
                    }
                }
                // A variant with no VARS record is spelled as its key.
                if !any {
                    if key == q {
                        g = 1;
                    } else if key == ql {
                        g = 2;
                    }
                }
            }
            groups[g].push(h);
        }
        for g in groups {
            hits.extend(g);
        }
        Ok(())
    }

    /// The rows a word list shows for `query`: `(display, entry id)`. With `exact`, the
    /// entries [`Odix::lookup`] finds; otherwise prefix matches in key order, `limit`
    /// rows at most. Entries reached by their headword show it; entries reached by a
    /// redirect show the redirect's spellings (VARS), one row each, or the key. The
    /// command-line tools and the app's JNI layer both use this.
    pub fn match_rows(&self, query: &str, limit: usize, exact: bool) -> Result<Vec<(String, u32)>> {
        let mut accent_first: Option<String> = None;
        let typed_key = self.normalize(query);
        let matches = if exact {
            let hits = self.lookup(query)?;
            if hits.is_empty() {
                Vec::new()
            } else {
                vec![KeyMatch { key: typed_key.clone(), hits, distance: 0 }]
            }
        } else {
            let prof = &self.meta.normalization;
            let mut p = typed_key.clone();
            // "fin " means words starting with "fin" and a space, as in the MDX
            // reader, when spaces are part of the keys. Normalization trims it.
            if !p.is_empty() && query.ends_with(char::is_whitespace) && prof.collapse_whitespace && !prof.strip_chars.contains(' ') {
                p.push(' ');
            }
            // Accents typed in a dictionary whose keys ignore them (older files):
            // look further, then put the keys spelled with those accents first.
            let marked = prof.strip_marks && {
                let mut np = prof.clone();
                np.strip_marks = false;
                np.normalize(query) != p.trim_end()
            };
            accent_first = marked.then(|| query.trim_end().to_lowercase());
            let mut m = self.prefix_normalized(&p, if marked { (limit * 40).min(4000) } else { limit })?;
            for x in m.iter_mut().filter(|x| x.key == typed_key) {
                self.rank(&typed_key, query, &mut x.hits)?;
            }
            m
        };
        let mut rows = 0usize;
        let mut names: Vec<String> = Vec::new();
        let mut collected: Vec<(String, u32)> = Vec::new();
        'outer: for m in &matches {
            // Variants show their original spellings when the file has them (VARS),
            // one row per spelling, as each was its own key in the MDX.
            let spellings = self.variant_spellings(&m.key);
            for h in &m.hits {
                names.clear();
                if !h.variant {
                    names.push(self.headword(h.entry_id)?);
                }
                for (s, _) in spellings.iter().filter(|(_, id)| *id == h.entry_id) {
                    if !names.contains(s) {
                        names.push(s.clone());
                    }
                }
                if names.is_empty() {
                    names.push(m.key.clone());
                }
                for name in &names {
                    if !exact && accent_first.is_none() && rows >= limit {
                        break 'outer;
                    }
                    rows += 1;
                    collected.push((name.clone(), h.entry_id));
                }
            }
        }
        if let Some(q) = &accent_first {
            // Stable: spellings that start with what was typed (accents and all) first.
            let (mut first, rest): (Vec<_>, Vec<_>) = collected.into_iter().partition(|(n, _)| n.to_lowercase().starts_with(q.as_str()));
            first.extend(rest);
            first.truncate(limit);
            collected = first;
        }
        Ok(collected)
    }

    /// Keys starting with the normalized prefix, in sorted order.
    pub fn prefix(&self, prefix: &str, limit: usize) -> Result<Vec<KeyMatch>> {
        self.prefix_normalized(&self.normalize(prefix), limit)
    }

    /// [`Odix::prefix`] for a prefix that is already normalized (or deliberately
    /// not quite, such as with a trailing space kept).
    pub fn prefix_normalized(&self, p: &str, limit: usize) -> Result<Vec<KeyMatch>> {
        let mut out = Vec::new();
        if p.is_empty() || limit == 0 {
            return Ok(out);
        }
        let mut stream = self.keys.range().ge(p.as_bytes()).into_stream();
        while let Some((k, v)) = stream.next() {
            if !k.starts_with(p.as_bytes()) {
                break;
            }
            let mut hits = Vec::new();
            self.hits_for_value(v, &mut hits)?;
            out.push(KeyMatch { key: String::from_utf8_lossy(k).into_owned(), hits, distance: 0 });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// Fuzzy lookup with the recommended policy (no fuzzing under 3
    /// characters, distance 1 up to 5, distance 2 from 6). Results are
    /// ordered by distance, then key.
    pub fn fuzzy(&self, query: &str, limit: usize) -> Result<Vec<KeyMatch>> {
        let q = self.normalize(query);
        let d = lev::policy_distance(&q);
        self.fuzzy_with_distance(&q, d, limit)
    }

    pub fn fuzzy_with_distance(&self, normalized: &str, distance: u8, limit: usize) -> Result<Vec<KeyMatch>> {
        let mut out = Vec::new();
        if distance == 0 {
            if let Some(v) = self.keys.get(normalized.as_bytes()) {
                let mut hits = Vec::new();
                self.hits_for_value(v, &mut hits)?;
                out.push(KeyMatch { key: normalized.to_owned(), hits, distance: 0 });
            }
            return Ok(out);
        }
        let dfa = lev::build_dfa(normalized, distance);
        let mut stream = self.keys.search(lev::DfaAutomaton(&dfa)).into_stream();
        let mut found: Vec<(u8, Vec<u8>, u64)> = Vec::new();
        while let Some((k, v)) = stream.next() {
            let dist = lev::distance_of(&dfa, k).unwrap_or(distance);
            found.push((dist, k.to_vec(), v));
        }
        found.sort();
        for (dist, k, v) in found.into_iter().take(limit) {
            let mut hits = Vec::new();
            self.hits_for_value(v, &mut hits)?;
            out.push(KeyMatch { key: String::from_utf8_lossy(&k).into_owned(), hits, distance: dist });
        }
        Ok(out)
    }

    // ----- entry bodies ----------------------------------------------------

    /// Sets how many decompressed blocks are kept (default 32, minimum 1).
    pub fn set_cache_capacity(&mut self, n: usize) {
        self.cache_capacity = n.max(1);
    }

    pub fn clear_cache(&self) {
        if let Some(st) = self.state.lock().unwrap().as_mut() {
            let drained: Vec<_> = st.cache.drain(..).map(|(_, v)| v).collect();
            st.spare.extend(drained);
        }
    }

    pub fn block_count(&self) -> usize {
        (self.bidx.1 - self.bidx.0) / format::BIDX_RECORD
    }

    fn block_first(&self, b: &[u8], i: usize) -> u32 {
        u32_at(b, i * format::BIDX_RECORD + 16)
    }

    fn find_block(&self, id: u32) -> Result<usize> {
        let b = self.slice(self.bidx);
        let n = b.len() / format::BIDX_RECORD;
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.block_first(b, mid) <= id {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            return corrupt("no block for entry");
        }
        Ok(lo - 1)
    }

    fn ddict(&self) -> Result<&zstd_safe::DDict<'static>> {
        if let Some(d) = self.ddict.get() {
            return Ok(d);
        }
        let Some(r) = self.zdic else {
            return corrupt("block uses ZDIC but there is none");
        };
        let d = zstd_safe::DDict::create(self.slice(r));
        Ok(self.ddict.get_or_init(|| d))
    }

    /// Calls `f` with the stored body of an entry, without copying it.
    pub fn with_entry<R>(&self, id: u32, f: impl FnOnce(&[u8]) -> R) -> Result<R> {
        if id >= self.header.entry_count {
            return Err(Error::NoEntry(id));
        }
        let bi = self.find_block(id)?;
        let bidx = self.slice(self.bidx);
        let rec = &bidx[bi * format::BIDX_RECORD..(bi + 1) * format::BIDX_RECORD];
        let first = u32_at(rec, 16);
        let count = u16::from_le_bytes([rec[20], rec[21]]) as u32;
        if id - first >= count {
            return corrupt("entry not in its block");
        }

        let mut guard = self.state.lock().unwrap();
        let st = guard.get_or_insert_with(|| DecodeState {
            dctx: zstd_safe::DCtx::create(),
            cache: Vec::new(),
            spare: Vec::new(),
        });
        match st.cache.iter().position(|(b, _)| *b == bi as u32) {
            Some(0) => {}
            Some(p) => {
                let e = st.cache.remove(p);
                st.cache.insert(0, e);
            }
            None => {
                let off = u64::from_le_bytes(rec[0..8].try_into().unwrap()) as usize;
                let csize = u32_at(rec, 8) as usize;
                let usize_ = u32_at(rec, 12) as usize;
                let flags = u16::from_le_bytes([rec[22], rec[23]]);
                let blks = self.slice(self.blks);
                let src = blks.get(off..off + csize).ok_or_else(|| Error::Corrupt("block out of range".into()))?;
                let mut buf = st.spare.pop().unwrap_or_default();
                buf.clear();
                buf.reserve(usize_);
                match flags & format::CODEC_MASK {
                    format::CODEC_STORED => buf.extend_from_slice(src),
                    format::CODEC_ZSTD => {
                        let r = if flags & format::BLOCK_USES_ZDIC != 0 {
                            let dd = self.ddict()?;
                            st.dctx.decompress_using_ddict(&mut buf, src, dd)
                        } else {
                            st.dctx.decompress(&mut buf, src)
                        };
                        if let Err(code) = r {
                            return corrupt(format!("block {bi}: {}", zstd_safe::get_error_name(code)));
                        }
                    }
                    c => return Err(Error::Unsupported(format!("block codec {c}"))),
                }
                if buf.len() != usize_ {
                    return corrupt(format!("block {bi} decompressed to the wrong size"));
                }
                st.cache.insert(0, (bi as u32, buf));
                while st.cache.len() > self.cache_capacity {
                    let (_, v) = st.cache.pop().unwrap();
                    st.spare.push(v);
                }
            }
        }
        let block = &st.cache[0].1;
        let n = u32_at(block, 0);
        let i = (id - first) as usize;
        if n != count || block.len() < 4 + 4 * (n as usize + 1) {
            return corrupt("block payload header");
        }
        let base = 4 + 4 * (n as usize + 1);
        let a = base + u32_at(block, 4 + 4 * i) as usize;
        let b = base + u32_at(block, 8 + 4 * i) as usize;
        let body = block.get(a..b).ok_or_else(|| Error::Corrupt("entry offsets".into()))?;
        Ok(f(body))
    }

    /// The stored body, before any conversion.
    pub fn entry_raw(&self, id: u32) -> Result<Vec<u8>> {
        self.with_entry(id, |b| b.to_vec())
    }

    /// The entry converted to HTML (compact markers expanded, Markdown and
    /// text rendered), without the entry header and footer.
    pub fn entry_html(&self, id: u32) -> Result<String> {
        let ct = self.meta.content;
        self.with_entry(id, |b| {
            let s = String::from_utf8_lossy(b);
            render::body_to_html(ct, &s, &self.styles).into_owned()
        })
    }

    // ----- templates and pages ---------------------------------------------

    // ----- the author's own data (USER) ------------------------------------

    /// The items of the USER section, in name order; empty when the file has none. The
    /// directory is read the first time this is called, not on open.
    pub fn user_items(&self) -> Result<&[UserItem]> {
        if let Some(v) = self.user_items.get() {
            return Ok(v);
        }
        let v = match self.user {
            None => Vec::new(),
            Some(r) => user::parse(self.slice(r))?,
        };
        Ok(self.user_items.get_or_init(|| v))
    }

    /// One USER item's bytes, or `None` when there is no item of that name. A stored item is
    /// borrowed from the mapped file; a compressed one is decompressed.
    pub fn user_item(&self, name: &str) -> Result<Option<std::borrow::Cow<'_, [u8]>>> {
        let items = self.user_items()?;
        let Ok(i) = items.binary_search_by(|x| x.name.as_bytes().cmp(name.as_bytes())) else {
            return Ok(None);
        };
        Ok(Some(user::read(self.slice(self.user.unwrap()), &items[i])?))
    }

    /// Reads every USER item and checks it against its XXH3-64, for a verify command.
    pub fn verify_user_items(&self) -> Result<usize> {
        let items = self.user_items()?;
        for it in items {
            let b = user::read(self.slice(self.user.unwrap()), it)?;
            if xxhash_rust::xxh3::xxh3_64(&b) != it.hash {
                return corrupt(format!("USER item {:?} checksum mismatch", it.name));
            }
        }
        Ok(items.len())
    }

    /// The USER section as stored, for tools that rebuild the file and keep it unchanged.
    pub fn user_section(&self) -> Option<&[u8]> {
        self.user.map(|r| self.slice(r))
    }

    pub fn templates(&self) -> Result<&Templates> {
        if let Some(t) = self.templates.get() {
            return Ok(t);
        }
        let t = match self.tmpl {
            None => Templates::default(),
            Some(r) => {
                let src = self.slice(r);
                let size = match zstd_safe::get_frame_content_size(src) {
                    Ok(Some(s)) => s as usize,
                    _ => return corrupt("TMPL frame has no content size"),
                };
                let mut buf = Vec::with_capacity(size);
                zstd_safe::decompress(&mut buf, src)
                    .map_err(|c| Error::Corrupt(format!("TMPL: {}", zstd_safe::get_error_name(c))))?;
                Templates::parse(&buf)?
            }
        };
        Ok(self.templates.get_or_init(|| t))
    }

    /// A lookup's entries, each wrapped in the entry header and footer, as
    /// one HTML string (for shell-page readers).
    pub fn entries_fragment(&self, ids: &[u32]) -> Result<String> {
        let t = self.templates()?;
        let title = &self.meta.title;
        let mut out = String::new();
        for (n, &id) in ids.iter().enumerate() {
            if n > 0 {
                out.push('\n');
            }
            let hw = self.headword(id)?;
            render::fill(&t.entry_header, Some((&hw, id)), title, &mut out);
            out.push_str(&self.entry_html(id)?);
            render::fill(&t.entry_footer, Some((&hw, id)), title, &mut out);
        }
        Ok(out)
    }

    fn page_with(&self, body: &str, ids: Option<&[u32]>) -> Result<String> {
        let t = self.templates()?;
        let title = &self.meta.title;
        let mut out = String::with_capacity(body.len() + t.page_head.len() + 256);
        out.push_str("<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">");
        render::fill(&t.page_head, None, title, &mut out);
        out.push_str("</head><body>\n");
        render::fill(&t.body_header, None, title, &mut out);
        out.push('\n');
        out.push_str(body);
        out.push('\n');
        render::fill(&t.body_footer, None, title, &mut out);
        if let Some(ids) = ids {
            out.push_str(&render::entries_event_script(ids));
        }
        out.push_str("\n</body></html>");
        Ok(out)
    }

    /// A complete page for one lookup (the full-page display model). It
    /// dispatches `odix:entries` once the document has loaded.
    pub fn page(&self, ids: &[u32]) -> Result<String> {
        let body = self.entries_fragment(ids)?;
        self.page_with(&body, Some(ids))
    }

    /// The shell page: page head, body header and footer, with an empty
    /// container `<div id="odix-entries">` for inserted entries.
    pub fn shell_page(&self) -> Result<String> {
        self.page_with("<div id=\"odix-entries\"></div>", None)
    }
}
