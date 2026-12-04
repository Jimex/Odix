//! Full-text index: postings encoding (FTSP), length norms (FTSN) and query
//! evaluation with BM25 ranking.
//!
//! Postings list layout (clarifies the spec):
//!   varint df
//!   if df > 1024: varint skip count S, then S × (u32 last entry id, u32 byte
//!     offset) — the last id of groups 8, 16, … and the offset of the group
//!     after it, relative to the start of the group data
//!   df / 128 groups, each: u8 gap width, 128 packed gaps, u8 tf width,
//!     128 packed term frequencies
//!   df % 128 × (varint gap, varint tf)
//! Gaps are taken from the previous id, starting at 0, so the first gap is
//! the first entry id.

use std::collections::HashMap;

use fst::{IntoStreamer, Streamer};

use crate::bitpack::{self, GROUP};
use crate::error::Result;
use crate::lev;
use crate::reader::Odix;
use crate::text;
use crate::varint;

pub const SKIP_EVERY: usize = 8;
pub const SKIP_MIN_DF: usize = 1024;
pub const BM25_K1: f32 = 1.2;
pub const BM25_B: f32 = 0.75;
/// Prefix and fuzzy term expansion stops after this many terms.
pub const MAX_EXPANSION: usize = 256;

pub fn encode_postings(postings: &[(u32, u32)], out: &mut Vec<u8>) {
    let df = postings.len();
    let groups = df / GROUP;
    let mut group_data = Vec::new();
    let mut skips: Vec<(u32, u32)> = Vec::new();
    let mut prev = 0u32;
    let mut gaps = [0u32; GROUP];
    let mut tfs = [0u32; GROUP];
    for g in 0..groups {
        for i in 0..GROUP {
            let (id, tf) = postings[g * GROUP + i];
            gaps[i] = id - prev;
            tfs[i] = tf;
            prev = id;
        }
        let w = bitpack::width(&gaps);
        group_data.push(w);
        bitpack::pack(&gaps, w, &mut group_data);
        let w = bitpack::width(&tfs);
        group_data.push(w);
        bitpack::pack(&tfs, w, &mut group_data);
        if df > SKIP_MIN_DF && (g + 1) % SKIP_EVERY == 0 {
            skips.push((prev, group_data.len() as u32));
        }
    }
    varint::write(out, df as u64);
    if df > SKIP_MIN_DF {
        varint::write(out, skips.len() as u64);
        for (id, off) in &skips {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&off.to_le_bytes());
        }
    }
    out.extend_from_slice(&group_data);
    for &(id, tf) in &postings[groups * GROUP..] {
        varint::write(out, (id - prev) as u64);
        varint::write(out, tf as u64);
        prev = id;
    }
}

pub fn decode_postings(buf: &[u8], mut pos: usize, out: &mut Vec<(u32, u32)>) -> Result<()> {
    let df = varint::read_usize(buf, &mut pos)?;
    if df > SKIP_MIN_DF {
        let n = varint::read_usize(buf, &mut pos)?;
        pos += n * 8;
    }
    out.reserve(df);
    let mut prev = 0u32;
    let mut gaps = [0u32; GROUP];
    let mut tfs = [0u32; GROUP];
    for _ in 0..df / GROUP {
        let w = *buf.get(pos).ok_or_else(|| crate::Error::Corrupt("postings".into()))?;
        pos += 1;
        bitpack::unpack(buf, &mut pos, w, &mut gaps)?;
        let w = *buf.get(pos).ok_or_else(|| crate::Error::Corrupt("postings".into()))?;
        pos += 1;
        bitpack::unpack(buf, &mut pos, w, &mut tfs)?;
        for i in 0..GROUP {
            prev += gaps[i];
            out.push((prev, tfs[i]));
        }
    }
    for _ in 0..df % GROUP {
        prev += varint::read(buf, &mut pos)? as u32;
        let tf = varint::read(buf, &mut pos)? as u32;
        out.push((prev, tf));
    }
    Ok(())
}

/// FTSN code: round(16 × log2(1 + length)), capped at 255.
pub fn encode_len(len: u32) -> u8 {
    (16.0 * (1.0 + len as f64).log2()).round().min(255.0) as u8
}

pub fn decode_len(q: u8) -> f32 {
    2f32.powf(q as f32 / 16.0) - 1.0
}

// ----- queries ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum TermSpec {
    Exact(String),
    Prefix(String),
    Fuzzy(String),
}

/// One alternative of a clause: a single term, or several consecutive terms
/// (a quoted phrase, or a word the tokenizer splits, such as CJK pairs).
#[derive(Clone, Debug)]
pub struct Alt {
    pub terms: Vec<TermSpec>,
    pub phrase: bool,
}

#[derive(Clone, Debug)]
pub struct Clause {
    pub alts: Vec<Alt>,
    pub negate: bool,
}

/// Parses `cold weather`, `cold OR chilly`, `"in the cold"`, `freez*`,
/// `recieve~` and `-slang`.
pub fn parse_query(q: &str, norm: &crate::NormProfile) -> Vec<Clause> {
    // Split into raw items, keeping quoted phrases together.
    let mut raw: Vec<(String, bool)> = Vec::new(); // (text, quoted)
    let mut chars = q.chars().peekable();
    let mut cur = String::new();
    while let Some(c) = chars.next() {
        if c == '"' {
            let neg = cur == "-";
            if !cur.is_empty() && !neg {
                raw.push((std::mem::take(&mut cur), false));
            }
            let mut ph = String::new();
            for c2 in chars.by_ref() {
                if c2 == '"' {
                    break;
                }
                ph.push(c2);
            }
            raw.push((if neg { format!("-{ph}") } else { ph }, true));
            cur.clear();
        } else if c.is_whitespace() {
            if !cur.is_empty() {
                raw.push((std::mem::take(&mut cur), false));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        raw.push((cur, false));
    }

    let mut clauses: Vec<Clause> = Vec::new();
    let mut join_next = false;
    for (item, quoted) in raw {
        if !quoted && item == "OR" {
            join_next = !clauses.is_empty();
            continue;
        }
        let (negate, body) = match item.strip_prefix('-') {
            Some(b) if !b.is_empty() => (true, b.to_owned()),
            _ => (false, item),
        };
        let alt = if quoted {
            let terms: Vec<TermSpec> = text::tokens(&body, norm).into_iter().map(TermSpec::Exact).collect();
            let phrase = terms.len() > 1;
            Alt { terms, phrase }
        } else {
            let (word, mode) = if let Some(w) = body.strip_suffix('*') {
                (w, 1)
            } else if let Some(w) = body.strip_suffix('~') {
                (w, 2)
            } else {
                (body.as_str(), 0)
            };
            let toks = text::tokens(word, norm);
            let n = toks.len();
            let mut terms: Vec<TermSpec> = Vec::with_capacity(n);
            for (i, t) in toks.into_iter().enumerate() {
                let last = i + 1 == n;
                let single_cjk = n == 1 && t.chars().count() == 1 && t.chars().all(text::is_cjk);
                terms.push(match mode {
                    1 if last => TermSpec::Prefix(t),
                    2 if n == 1 => TermSpec::Fuzzy(t),
                    // A lone CJK character matches the pairs that start with it.
                    _ if single_cjk => TermSpec::Prefix(t),
                    _ => TermSpec::Exact(t),
                });
            }
            Alt { phrase: terms.len() > 1, terms }
        };
        if alt.terms.is_empty() {
            continue;
        }
        if join_next && !negate {
            clauses.last_mut().unwrap().alts.push(alt);
        } else {
            clauses.push(Clause { alts: vec![alt], negate });
        }
        join_next = false;
    }
    clauses
}

type Scored = Vec<(u32, f32)>;

fn intersect(a: &Scored, b: &Scored) -> Scored {
    let mut out = Vec::with_capacity(a.len().min(b.len()));
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push((a[i].0, a[i].1 + b[j].1));
                i += 1;
                j += 1;
            }
        }
    }
    out
}

fn union(a: &Scored, b: &Scored) -> Scored {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if j >= b.len() || (i < a.len() && a[i].0 < b[j].0) {
            out.push(a[i]);
            i += 1;
        } else if i >= a.len() || b[j].0 < a[i].0 {
            out.push(b[j]);
            j += 1;
        } else {
            out.push((a[i].0, a[i].1 + b[j].1));
            i += 1;
            j += 1;
        }
    }
    out
}

impl Odix {
    pub fn has_fts(&self) -> bool {
        self.ftsi.is_some()
    }

    fn term_postings(&self, term: &[u8]) -> Result<Option<Vec<(u32, u32)>>> {
        let Some(ftsi) = &self.ftsi else { return Ok(None) };
        let Some(off) = ftsi.get(term) else { return Ok(None) };
        let mut v = Vec::new();
        decode_postings(self.slice(self.ftsp), off as usize, &mut v)?;
        Ok(Some(v))
    }

    fn expand(&self, spec: &TermSpec) -> Result<Vec<Vec<u8>>> {
        let Some(ftsi) = &self.ftsi else { return Ok(Vec::new()) };
        Ok(match spec {
            TermSpec::Exact(t) => vec![t.as_bytes().to_vec()],
            TermSpec::Prefix(p) => {
                let mut out = Vec::new();
                let mut s = ftsi.range().ge(p.as_bytes()).into_stream();
                while let Some((k, _)) = s.next() {
                    if !k.starts_with(p.as_bytes()) || out.len() >= MAX_EXPANSION {
                        break;
                    }
                    out.push(k.to_vec());
                }
                out
            }
            TermSpec::Fuzzy(t) => {
                let d = lev::policy_distance(t);
                if d == 0 {
                    vec![t.as_bytes().to_vec()]
                } else {
                    let dfa = lev::build_dfa(t, d);
                    let mut out = Vec::new();
                    let mut s = ftsi.search(lev::DfaAutomaton(&dfa)).into_stream();
                    while let Some((k, _)) = s.next() {
                        out.push(k.to_vec());
                        if out.len() >= MAX_EXPANSION {
                            break;
                        }
                    }
                    out
                }
            }
        })
    }

    /// BM25-scored entries containing any expansion of the term.
    fn score_term(&self, spec: &TermSpec, norms: &[f32]) -> Result<Scored> {
        let n_docs = self.meta.fts.as_ref().map_or(self.entry_count(), |f| f.doc_count) as f32;
        let avg = self.meta.fts.as_ref().map_or(1.0, |f| f.avg_len.max(1.0)) as f32;
        let ftsn = self.slice(self.ftsn);
        let mut acc: Scored = Vec::new();
        for term in self.expand(spec)? {
            let Some(p) = self.term_postings(&term)? else { continue };
            let df = p.len() as f32;
            let idf = (1.0 + (n_docs - df + 0.5) / (df + 0.5)).ln();
            let scored: Scored = p
                .iter()
                .map(|&(id, tf)| {
                    let dl = ftsn.get(id as usize).map_or(avg, |&q| norms[q as usize]);
                    let tf = tf as f32;
                    let s = idf * tf * (BM25_K1 + 1.0) / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avg));
                    (id, s)
                })
                .collect();
            acc = if acc.is_empty() { scored } else { union(&acc, &scored) };
        }
        Ok(acc)
    }

    fn entry_tokens(&self, id: u32) -> Result<Vec<String>> {
        let html = self.entry_html(id)?;
        let mut t = String::new();
        text::html_to_text(&html, &mut t);
        Ok(text::tokens(&t, &self.meta.normalization))
    }

    fn phrase_matches(&self, tokens: &[String], alt: &Alt) -> bool {
        let n = alt.terms.len();
        if n == 0 || tokens.len() < n {
            return false;
        }
        tokens.windows(n).any(|w| {
            w.iter().zip(&alt.terms).all(|(tok, spec)| match spec {
                TermSpec::Exact(t) => tok == t,
                TermSpec::Prefix(p) => tok.starts_with(p.as_str()),
                TermSpec::Fuzzy(t) => tok == t,
            })
        })
    }

    /// Full-text search. Returns up to `limit` (entry id, score) pairs, best first.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<(u32, f32)>> {
        if self.ftsi.is_none() {
            return Ok(Vec::new());
        }
        let clauses = parse_query(query, &self.meta.normalization);
        let norms: Vec<f32> = (0..=255u8).map(decode_len).collect();

        // Entry sets for every alternative of every clause. An alternative's
        // set is the intersection of its terms; phrases are checked later.
        let mut alt_docs: Vec<Vec<Scored>> = Vec::with_capacity(clauses.len());
        for c in &clauses {
            let mut per_alt = Vec::with_capacity(c.alts.len());
            for alt in &c.alts {
                let mut docs: Option<Scored> = None;
                for t in &alt.terms {
                    let s = self.score_term(t, &norms)?;
                    docs = Some(match docs {
                        None => s,
                        Some(d) => intersect(&d, &s),
                    });
                }
                per_alt.push(docs.unwrap_or_default());
            }
            alt_docs.push(per_alt);
        }

        // Candidates: the intersection of the positive clauses' unions.
        let mut candidates: Option<Scored> = None;
        for (c, docs) in clauses.iter().zip(&alt_docs) {
            if c.negate {
                continue;
            }
            let u = docs.iter().fold(Vec::new(), |acc, d| union(&acc, d));
            candidates = Some(match candidates {
                None => u,
                Some(p) => intersect(&p, &u),
            });
        }
        let Some(candidates) = candidates else { return Ok(Vec::new()) };

        let contains = |set: &Scored, id: u32| set.binary_search_by_key(&id, |x| x.0).is_ok();
        let mut token_cache: HashMap<u32, Vec<String>> = HashMap::new();
        let mut kept = Vec::with_capacity(candidates.len());
        'next: for (id, score) in candidates {
            for (c, docs) in clauses.iter().zip(&alt_docs) {
                let needs_check = c.negate || c.alts.iter().any(|a| a.phrase);
                if !needs_check {
                    continue;
                }
                // Does the entry satisfy this clause?
                let mut satisfied = false;
                for (alt, set) in c.alts.iter().zip(docs) {
                    if !contains(set, id) {
                        continue;
                    }
                    if !alt.phrase {
                        satisfied = true;
                        break;
                    }
                    if !token_cache.contains_key(&id) {
                        token_cache.insert(id, self.entry_tokens(id)?);
                    }
                    if self.phrase_matches(&token_cache[&id], alt) {
                        satisfied = true;
                        break;
                    }
                }
                if satisfied == c.negate {
                    continue 'next;
                }
            }
            kept.push((id, score));
        }
        kept.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
        kept.truncate(limit);
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postings_roundtrip() {
        for df in [0usize, 1, 127, 128, 129, 1024, 1025, 3000] {
            let p: Vec<(u32, u32)> = (0..df as u32).map(|i| (i * 8 + (i % 7), 1 + i % 5)).collect();
            let mut buf = vec![0xAA];
            encode_postings(&p, &mut buf);
            let mut out = Vec::new();
            decode_postings(&buf, 1, &mut out).unwrap();
            assert_eq!(p, out, "df={df}");
        }
    }

    #[test]
    fn length_norm() {
        assert_eq!(encode_len(0), 0);
        let q = encode_len(100);
        assert!((decode_len(q) - 100.0).abs() < 5.0);
    }

    #[test]
    fn query_parse() {
        let n = crate::NormProfile::default();
        let c = parse_query("cold OR chilly \"in the cold\" freez* recieve~ -slang", &n);
        assert_eq!(c.len(), 5);
        assert_eq!(c[0].alts.len(), 2);
        assert!(c[1].alts[0].phrase);
        assert_eq!(c[2].alts[0].terms[0], TermSpec::Prefix("freez".into()));
        assert_eq!(c[3].alts[0].terms[0], TermSpec::Fuzzy("recieve".into()));
        assert!(c[4].negate);
    }
}
