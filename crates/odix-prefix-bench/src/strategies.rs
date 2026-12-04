//! Ways to answer one keystroke across a group of dictionaries.
//!
//! All ODIX strategies return the same thing: the first `limit` distinct
//! normalized keys across the group, in key order, each with one display
//! headword. `naive` and `late` use only the current public `Odix` API;
//! `lazy`, `parallel` and `incremental` are prototypes of the proposed engine
//! changes, built on read-only views of the same sections.

use std::collections::BTreeMap;

use fst::{IntoStreamer, Streamer};
use odix_core::NormProfile;
use rayon::prelude::*;

use crate::dicts::{fold, Hit, OdixDict, MdxInMemory, MdxOnDemand};

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub headword: String,
    /// How many dictionaries have this key.
    pub dicts: u16,
    pub profile: u8,
}

pub fn keys_of(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|r| r.key.clone()).collect()
}

/// The smallest byte string greater than every string that starts with `p`.
fn upper(p: &[u8]) -> Option<Vec<u8>> {
    let mut u = p.to_vec();
    while let Some(&last) = u.last() {
        if last < 0xFF {
            *u.last_mut().unwrap() += 1;
            return Some(u);
        }
        u.pop();
    }
    None
}

pub fn normalize_all(profiles: &[NormProfile], q: &str) -> Vec<String> {
    profiles.iter().map(|p| p.normalize(q)).collect()
}

// ----- current API -----------------------------------------------------------------------

/// Ask every dictionary for `limit` keys with their headwords, merge, keep `limit`.
/// This is what an app built on today's `Odix::prefix` would do.
pub fn naive(dicts: &[OdixDict], q: &str, limit: usize) -> Vec<Row> {
    let mut m: BTreeMap<String, Row> = BTreeMap::new();
    for d in dicts {
        let Ok(found) = d.odix.prefix(q, limit) else { continue };
        for k in found {
            let hw = match k.hits.first() {
                Some(h) => d.odix.headword(h.entry_id).unwrap_or_default(),
                None => String::new(),
            };
            m.entry(k.key.clone())
                .and_modify(|r| r.dicts += 1)
                .or_insert(Row { key: k.key, headword: hw, dicts: 1, profile: d.profile as u8 });
        }
    }
    m.into_values().take(limit).collect()
}

/// As `naive`, but headwords are decoded only for the rows that survive the merge.
pub fn late(dicts: &[OdixDict], q: &str, limit: usize) -> Vec<Row> {
    let mut m: BTreeMap<String, (usize, u32, u16)> = BTreeMap::new();
    for (di, d) in dicts.iter().enumerate() {
        let Ok(found) = d.odix.prefix(q, limit) else { continue };
        for k in found {
            let id = k.hits.first().map(|h| h.entry_id).unwrap_or(u32::MAX);
            m.entry(k.key).and_modify(|e| e.2 += 1).or_insert((di, id, 1));
        }
    }
    m.into_iter()
        .take(limit)
        .map(|(key, (di, id, n))| {
            let hw = if id == u32::MAX { String::new() } else { dicts[di].odix.headword(id).unwrap_or_default() };
            Row { key, headword: hw, dicts: n, profile: dicts[di].profile as u8 }
        })
        .collect()
}

// ----- proposed: lazy k-way merge ----------------------------------------------------------

pub struct RawRow {
    pub key: Vec<u8>,
    pub hits: Vec<Hit>,
}

/// Index min-heap ordered by (current key, dictionary position).
struct Heap {
    items: Vec<usize>,
}

impl Heap {
    fn less(cur: &[Vec<u8>], a: usize, b: usize) -> bool {
        (cur[a].as_slice(), a) < (cur[b].as_slice(), b)
    }
    fn push(&mut self, cur: &[Vec<u8>], x: usize) {
        self.items.push(x);
        let mut i = self.items.len() - 1;
        while i > 0 {
            let p = (i - 1) / 2;
            if Self::less(cur, self.items[i], self.items[p]) {
                self.items.swap(i, p);
                i = p;
            } else {
                break;
            }
        }
    }
    fn sift_down(&mut self, cur: &[Vec<u8>]) {
        let n = self.items.len();
        let mut i = 0;
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut m = i;
            if l < n && Self::less(cur, self.items[l], self.items[m]) {
                m = l;
            }
            if r < n && Self::less(cur, self.items[r], self.items[m]) {
                m = r;
            }
            if m == i {
                break;
            }
            self.items.swap(i, m);
            i = m;
        }
    }
    fn pop_root(&mut self, cur: &[Vec<u8>]) {
        let last = self.items.pop().unwrap();
        if !self.items.is_empty() {
            self.items[0] = last;
            self.sift_down(cur);
        }
    }
}

/// Merges the prefix ranges of the dictionaries at positions `which`, stopping
/// after `limit` distinct keys. When `empty` is given, it receives the
/// positions whose range was empty.
pub fn lazy_raw(dicts: &[OdixDict], which: &[usize], pn: &[String], limit: usize, mut empty: Option<&mut Vec<usize>>) -> Vec<RawRow> {
    let mut streams = Vec::with_capacity(which.len());
    let mut cur: Vec<Vec<u8>> = Vec::with_capacity(which.len());
    let mut val: Vec<u64> = Vec::with_capacity(which.len());
    let mut heap = Heap { items: Vec::with_capacity(which.len()) };
    for &di in which {
        let d = &dicts[di];
        let p = pn[d.profile].as_bytes();
        let mut sb = d.keys.range().ge(p);
        let up = upper(p);
        if let Some(u) = &up {
            sb = sb.lt(u);
        }
        let mut st = sb.into_stream();
        let j = streams.len();
        match st.next() {
            Some((k, v)) => {
                cur.push(k.to_vec());
                val.push(v);
                streams.push((di, st));
                heap.push(&cur, j);
            }
            None => {
                if let Some(e) = empty.as_deref_mut() {
                    e.push(di);
                }
            }
        }
    }
    let mut rows = Vec::with_capacity(limit.min(64));
    while rows.len() < limit && !heap.items.is_empty() {
        let key = cur[heap.items[0]].clone();
        let mut hits = Vec::new();
        while let Some(&j) = heap.items.first() {
            if cur[j] != key {
                break;
            }
            let di = streams[j].0;
            dicts[di].hits(di as u16, val[j], &mut hits);
            match streams[j].1.next() {
                Some((k, v)) => {
                    cur[j].clear();
                    cur[j].extend_from_slice(k);
                    val[j] = v;
                    heap.sift_down(&cur);
                }
                None => heap.pop_root(&cur),
            }
        }
        rows.push(RawRow { key, hits });
    }
    rows
}

/// Picks one hit per row (the headword itself before variants) and decodes
/// all headwords in one pass per dictionary block.
pub fn finish(dicts: &[OdixDict], raw: Vec<RawRow>) -> Vec<Row> {
    let mut want: Vec<(u16, u32, usize)> = Vec::with_capacity(raw.len());
    for (i, r) in raw.iter().enumerate() {
        if let Some(h) = r.hits.iter().find(|h| !h.variant).or(r.hits.first()) {
            want.push((h.dict, h.entry, i));
        }
    }
    want.sort_unstable();
    let mut hw: Vec<String> = vec![String::new(); raw.len()];
    let mut ids = Vec::new();
    let mut names = Vec::new();
    let mut s = 0;
    while s < want.len() {
        let d = want[s].0;
        let mut e = s;
        ids.clear();
        while e < want.len() && want[e].0 == d {
            if ids.last() != Some(&want[e].1) {
                ids.push(want[e].1);
            }
            e += 1;
        }
        names.clear();
        dicts[d as usize].headwords_sorted(&ids, &mut names);
        for w in &want[s..e] {
            let k = ids.binary_search(&w.1).unwrap();
            hw[w.2] = names[k].clone();
        }
        s = e;
    }
    raw.into_iter()
        .zip(hw)
        .map(|(r, headword)| {
            let mut ds: Vec<u16> = r.hits.iter().map(|h| h.dict).collect();
            ds.dedup();
            let profile = r.hits.first().map(|h| dicts[h.dict as usize].profile as u8).unwrap_or(0);
            Row { key: String::from_utf8_lossy(&r.key).into_owned(), headword, dicts: ds.len() as u16, profile }
        })
        .collect()
}

pub fn lazy(dicts: &[OdixDict], all: &[usize], pn: &[String], limit: usize) -> Vec<Row> {
    finish(dicts, lazy_raw(dicts, all, pn, limit, None))
}

/// The lazy merge split over the threads of the current rayon pool: each
/// thread merges its share of dictionaries up to `limit` keys, then the
/// partial lists are merged.
pub fn parallel(dicts: &[OdixDict], all: &[usize], pn: &[String], limit: usize, threads: usize) -> Vec<Row> {
    let chunk = all.len().div_ceil(threads.max(1)).max(1);
    let parts: Vec<Vec<RawRow>> = all.par_chunks(chunk).map(|c| lazy_raw(dicts, c, pn, limit, None)).collect();
    let mut flat: Vec<RawRow> = parts.into_iter().flatten().collect();
    flat.sort_by(|a, b| a.key.cmp(&b.key));
    let mut merged: Vec<RawRow> = Vec::with_capacity(limit);
    for r in flat {
        match merged.last_mut() {
            Some(m) if m.key == r.key => m.hits.extend(r.hits),
            _ => {
                if merged.len() == limit {
                    break;
                }
                merged.push(r);
            }
        }
    }
    finish(dicts, merged)
}

/// State kept across the keystrokes of one typing session.
pub struct Incremental {
    prev: Option<Vec<String>>,
    alive: Vec<usize>,
    /// The previous result, when it held every match (fewer than `limit`).
    complete: Option<Vec<Row>>,
    all: Vec<usize>,
    /// Keystrokes answered without touching any dictionary.
    pub served_from_memory: u64,
    /// Dictionaries searched, summed over keystrokes.
    pub dicts_searched: u64,
}

impl Incremental {
    pub fn new(n: usize) -> Incremental {
        Incremental { prev: None, alive: (0..n).collect(), complete: None, all: (0..n).collect(), served_from_memory: 0, dicts_searched: 0 }
    }

    pub fn reset(&mut self) {
        self.prev = None;
        self.alive.clone_from(&self.all);
        self.complete = None;
    }

    /// Lazy merge that skips dictionaries with no match for a shorter prefix
    /// of this one, and filters the previous result in memory when that
    /// result was already complete.
    pub fn step(&mut self, dicts: &[OdixDict], pn: Vec<String>, limit: usize) -> Vec<Row> {
        let extends = self.prev.as_ref().is_some_and(|prev| pn.iter().zip(prev).all(|(a, b)| a.starts_with(b.as_str())));
        if !extends {
            self.alive.clone_from(&self.all);
            self.complete = None;
        }
        if let Some(rows) = &self.complete {
            let out: Vec<Row> = rows.iter().filter(|r| r.key.starts_with(pn[r.profile as usize].as_str())).cloned().collect();
            self.served_from_memory += 1;
            self.complete = Some(out.clone());
            self.prev = Some(pn);
            return out;
        }
        let mut empty = Vec::new();
        self.dicts_searched += self.alive.len() as u64;
        let raw = lazy_raw(dicts, &self.alive, &pn, limit, Some(&mut empty));
        if !empty.is_empty() {
            self.alive.retain(|d| !empty.contains(d));
        }
        let rows = finish(dicts, raw);
        self.complete = (rows.len() < limit).then(|| rows.clone());
        self.prev = Some(pn);
        rows
    }
}

// ----- MDX baselines ---------------------------------------------------------------------

pub fn mdx_in_memory(group: &[MdxInMemory], q: &str, limit: usize) -> Vec<Row> {
    // Merged on the folded key; rows carry the lowercased display key so they
    // can be compared with ODIX's normalized keys.
    let mut m: BTreeMap<&str, Row> = BTreeMap::new();
    let mut found = Vec::with_capacity(limit);
    for d in group {
        let p = d.fold.apply(q);
        if p.is_empty() {
            continue;
        }
        found.clear();
        d.prefix(&p, limit, &mut found);
        for &(k, display) in &found {
            m.entry(k)
                .and_modify(|r| r.dicts += 1)
                .or_insert_with(|| Row { key: fold(display), headword: display.to_owned(), dicts: 1, profile: 0 });
        }
    }
    m.into_values().take(limit).collect()
}

pub fn mdx_on_demand(group: &[MdxOnDemand], q: &str, limit: usize) -> Vec<Row> {
    let mut m: BTreeMap<String, Row> = BTreeMap::new();
    let mut found = Vec::with_capacity(limit);
    for d in group {
        let p = d.fold.apply(q);
        if p.is_empty() {
            continue;
        }
        found.clear();
        d.prefix(&p, limit, &mut found);
        for (k, display) in found.drain(..) {
            m.entry(k).and_modify(|r| r.dicts += 1).or_insert_with(|| Row { key: fold(&display), headword: display, dicts: 1, profile: 0 });
        }
    }
    m.into_values().take(limit).collect()
}
