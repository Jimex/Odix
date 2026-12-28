//! The "optimized" MDX baseline: what a good MDX reader does. Opening
//! decompresses every key block and builds a hash index and a sorted key list;
//! lookups use a 32-block cache and libdeflate. Redirects cost a second lookup.

use std::collections::HashMap;

use anyhow::{Context, Result};
use mdx::{Inflater, Mdx};

pub struct MdxFast {
    pub mdx: Mdx,
    index: HashMap<String, Vec<u32>>,
    /// (lowercased key, key index), sorted, for prefix and fuzzy search.
    pub sorted: Vec<(String, u32)>,
    cache: Vec<(usize, Vec<u8>)>,
    pub cache_capacity: usize,
    /// Compact HTML style table, expanded on read as MDict readers do.
    styles: odix_core::render::Styles,
}

fn fold(s: &str) -> String {
    s.to_lowercase()
}

impl MdxFast {
    pub fn open(path: &std::path::Path) -> Result<MdxFast> {
        let mdx = Mdx::open(path, Inflater::Libdeflate)?;
        let mut index: HashMap<String, Vec<u32>> = HashMap::with_capacity(mdx.keys.len());
        let mut sorted = Vec::with_capacity(mdx.keys.len());
        for (i, k) in mdx.keys.iter().enumerate() {
            let f = fold(&k.key);
            index.entry(f.clone()).or_default().push(i as u32);
            sorted.push((f, i as u32));
        }
        sorted.sort_unstable();
        let compact = mdx.header_flag("Compact") || mdx.header_flag("Compat");
        let styles = if compact {
            let sheet = mdx.header.get("StyleSheet").cloned().unwrap_or_default();
            odix_core::render::styles_from_meta(&crate::convert::parse_stylesheet(&sheet))
        } else {
            Default::default()
        };
        // Same memory budget as the ODIX reader's cache (32 × 16 KB), in blocks of this file.
        let mean_block = mdx.total_record_size / mdx.record_blocks.len().max(1) as u64;
        let cache_capacity = ((512 * 1024) / mean_block.max(1)).max(1) as usize;
        Ok(MdxFast { mdx, index, sorted, cache: Vec::new(), cache_capacity, styles })
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    fn block(&mut self, bi: usize) -> Result<&[u8]> {
        if let Some(p) = self.cache.iter().position(|(b, _)| *b == bi) {
            let e = self.cache.remove(p);
            self.cache.insert(0, e);
        } else {
            let data = self.mdx.read_block(bi)?;
            self.cache.insert(0, (bi, data));
            self.cache.truncate(self.cache_capacity.max(1));
        }
        Ok(&self.cache[0].1)
    }

    pub fn record(&mut self, i: usize) -> Result<String> {
        let (a, b) = self.mdx.record_range(i);
        let bi = self.mdx.block_for(a);
        let bytes = match self.mdx.record_blocks.get(bi).copied() {
            Some(blk) if b <= blk.decomp_offset + blk.decomp_size => {
                let data = self.block(bi)?;
                data.get((a - blk.decomp_offset) as usize..(b - blk.decomp_offset) as usize).context("record outside its block")?.to_vec()
            }
            _ => self.mdx.read_range(a, b, &mut None)?,
        };
        let text = self.mdx.record_text(&bytes);
        Ok(if self.styles.is_empty() { text } else { odix_core::render::expand_compact(&text, &self.styles) })
    }

    /// Exact lookup returning the bodies, following @@@LINK= once.
    pub fn lookup(&mut self, q: &str) -> Result<Vec<String>> {
        let Some(ids) = self.index.get(&fold(q)).cloned() else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for i in ids {
            let body = self.record(i as usize)?;
            if let Some(t) = body.trim_start().strip_prefix("@@@LINK=") {
                let t = t.lines().next().unwrap_or("").trim().to_owned();
                if let Some(ids2) = self.index.get(&fold(&t)).cloned() {
                    for j in ids2 {
                        out.push(self.record(j as usize)?);
                    }
                }
            } else {
                out.push(body);
            }
        }
        Ok(out)
    }

    pub fn prefix(&self, p: &str, limit: usize) -> Vec<&str> {
        let p = fold(p);
        let start = self.sorted.partition_point(|(k, _)| k.as_str() < p.as_str());
        self.sorted[start..]
            .iter()
            .take_while(|(k, _)| k.starts_with(p.as_str()))
            .take(limit)
            .map(|(_, i)| self.mdx.keys[*i as usize].key.as_str())
            .collect()
    }

    /// Scans every key with optimal-string-alignment distance (transpositions count as one).
    pub fn fuzzy(&self, q: &str, max: usize) -> Vec<(usize, &str)> {
        let q = fold(q);
        let ql = q.chars().count();
        let mut out = Vec::new();
        for (k, _) in &self.sorted {
            let kl = k.chars().count();
            if kl + max < ql || ql + max < kl {
                continue;
            }
            let d = strsim::osa_distance(&q, k);
            if d <= max {
                out.push((d, k.as_str()));
            }
        }
        out.sort();
        out
    }

    /// Full-text search the only way MDX allows: decompress every record.
    /// Returns the number of records containing every word (case-insensitive).
    pub fn scan_all(&self, words: &[String]) -> Result<usize> {
        let words: Vec<String> = words.iter().map(|w| fold(w)).collect();
        let mut n = 0usize;
        let mut cache = None;
        let mut order: Vec<usize> = (0..self.mdx.keys.len()).collect();
        order.sort_by_key(|&i| self.mdx.keys[i].offset);
        for i in order {
            let (a, b) = self.mdx.record_range(i);
            let rec = self.mdx.read_range(a, b, &mut cache)?;
            let text = fold(&self.mdx.record_text(&rec));
            if words.iter().all(|w| text.contains(w.as_str())) {
                n += 1;
            }
        }
        Ok(n)
    }
}
