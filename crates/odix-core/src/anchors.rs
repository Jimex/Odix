//! The places in entries that redirects lead to (ANCH).
//!
//! A redirect such as `@@@LINK=test#part2` leads to the entry "test" and has the anchor `part2`:
//! the application opens the entry and scrolls to the element with that id. The anchor belongs to
//! the redirect, not to the entry: others may lead to other places in it, and its own headword
//! leads to its start.

use std::collections::HashMap;

use fst::{IntoStreamer, Streamer};

use crate::error::{Error, Result};
use crate::reader::Odix;
use crate::varint;

/// A redirect: its key as spelled in the source, the entry it leads to, and the anchor there.
pub type Redirect = (String, u32, Option<String>);

/// Takes a key of the FST apart: normalized key, spelling and entry id.
fn parts(k: &[u8]) -> Option<(&[u8], &str, u32)> {
    let (words, id) = k.split_at(k.len().checked_sub(5)?);
    let at = words.iter().position(|b| *b == 0)?;
    let spelling = std::str::from_utf8(&words[at + 1..]).ok()?;
    (id[0] == 0).then(|| (&words[..at], spelling, u32::from_be_bytes([id[1], id[2], id[3], id[4]])))
}

impl Odix {
    /// How many redirects have an anchor. Reads nothing.
    pub fn anchor_count(&self) -> usize {
        self.anch.as_ref().map_or(0, |a| a.0.len())
    }

    fn anchor_at(&self, offset: u64) -> Result<String> {
        let bad = || Error::Corrupt("ANCH: bad anchor".into());
        let area = self.slice(self.anch.as_ref().ok_or_else(bad)?.1);
        let mut pos = usize::try_from(offset).ok().filter(|p| *p < area.len()).ok_or_else(bad)?;
        let n = varint::read_usize(area, &mut pos)?;
        let text = pos.checked_add(n).and_then(|end| area.get(pos..end)).ok_or_else(bad)?;
        String::from_utf8(text.to_vec()).map_err(|_| bad())
    }

    /// The place in entry `id` that `query` leads to: the `id` of an element there, as the source
    /// wrote it. None when the entry opens at its start, which is always so when it is reached by
    /// its own headword.
    ///
    /// `query` is what was looked up, or the name of the row chosen from [`Odix::match_rows`]. When
    /// redirects to the entry differ only in spelling, the one spelled like it decides, then one
    /// that differs in case only, then the first.
    pub fn anchor(&self, query: &str, id: u32) -> Result<Option<String>> {
        let Some((map, _)) = &self.anch else { return Ok(None) };
        let key = self.normalize(query);
        let (mut lo, mut hi) = (key.clone().into_bytes(), key.clone().into_bytes());
        lo.push(0);
        hi.push(1);
        let mut found: Vec<(String, u64)> = Vec::new();
        let mut s = map.range().ge(&lo).lt(&hi).into_stream();
        while let Some((k, v)) = s.next() {
            let (_, spelling, entry) = parts(k).ok_or_else(|| Error::Corrupt("ANCH: bad key".into()))?;
            if entry == id {
                found.push((spelling.to_owned(), v));
            }
        }
        if found.is_empty() {
            return Ok(None);
        }
        let headword = self.headword(id)?;
        if headword == query {
            return Ok(None);
        }
        // All spellings, also of redirects without an anchor.
        let mut spellings: Vec<String> = self.variant_spellings(&key).into_iter().filter(|s| s.1 == id).map(|s| s.0).collect();
        if spellings.is_empty() {
            spellings.push(key.clone());
        }
        let q = query.trim();
        let spelled = |q: &str| spellings.iter().find(|s| *s == q);
        let chosen = match spelled(query) {
            Some(s) => s,
            None if headword == q => return Ok(None),
            None => match spelled(q) {
                Some(s) => s,
                None if self.normalize(&headword) == key => return Ok(None),
                None => spellings.iter().find(|s| s.to_lowercase() == q.to_lowercase()).unwrap_or(&spellings[0]),
            },
        };
        found.iter().find(|f| f.0 == *chosen).map(|f| self.anchor_at(f.1)).transpose()
    }

    /// Calls `f` with every redirect that has an anchor: its key as spelled, its entry and the anchor.
    pub fn for_each_anchor(&self, mut f: impl FnMut(&str, u32, &str)) -> Result<()> {
        let Some((map, _)) = &self.anch else { return Ok(()) };
        let mut s = map.stream();
        while let Some((k, v)) = s.next() {
            let (_, spelling, id) = parts(k).ok_or_else(|| Error::Corrupt("ANCH: bad key".into()))?;
            f(spelling, id, &self.anchor_at(v)?);
        }
        Ok(())
    }

    /// Every redirect of the file, for tools that write it again: those of
    /// [`Odix::for_each_variant`], in its order, then those that only differ in spelling from the
    /// headword they lead to but have an anchor.
    pub fn redirects(&self) -> Result<Vec<Redirect>> {
        let mut anchors: HashMap<(String, u32), String> = HashMap::new();
        let mut order = Vec::new();
        self.for_each_anchor(|s, id, a| {
            order.push((s.to_owned(), id));
            anchors.insert((s.to_owned(), id), a.to_owned());
        })?;
        let mut out: Vec<Redirect> = Vec::new();
        self.for_each_variant(|k, id| {
            let anchor = if anchors.is_empty() { None } else { anchors.remove(&(k.to_owned(), id)) };
            out.push((k.to_owned(), id, anchor));
        })?;
        for k in order {
            if let Some(a) = anchors.remove(&k) {
                out.push((k.0, k.1, Some(a)));
            }
        }
        Ok(out)
    }
}
