//! Writes contents trees (`TOCS`). `odix_core::toc` has the layout and reads them.

use std::collections::{BTreeMap, HashMap};

use anyhow::{bail, Result};

use odix_core::toc::{is_slug, EXPANDED, MAX_DEPTH, NONE};
use odix_core::varint;

/// A node, or a tree, which is a node without an entry and without an anchor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub title: String,
    /// The entry it opens, by its index in `BuildInput::entries`.
    pub entry: Option<usize>,
    pub anchor: Option<String>,
    pub slug: Option<String>,
    pub expanded: bool,
    pub children: Vec<Node>,
}

#[derive(Default)]
struct Writer<'a> {
    /// The fields of each node: parent, first child, next sibling, entry, title, anchor, slug, and
    /// depth with flags.
    nodes: Vec<[u32; 8]>,
    strings: Vec<u8>,
    known: HashMap<&'a str, u32>,
    slugs: BTreeMap<&'a str, u32>,
    links: Vec<(u32, u32)>,
}

impl<'a> Writer<'a> {
    /// Where a string is; each is written once, where it is first used.
    fn string(&mut self, s: &'a str) -> Result<u32> {
        if let Some(&o) = self.known.get(s) {
            return Ok(o);
        }
        let o = self.strings.len() as u32;
        varint::write(&mut self.strings, s.len() as u64);
        self.strings.extend_from_slice(s.as_bytes());
        if self.strings.len() >= NONE as usize {
            bail!("the contents trees have over 4 GB of text");
        }
        self.known.insert(s, o);
        Ok(o)
    }

    fn add(&mut self, n: &'a Node, parent: u32, depth: u16, entry_id_of: &[u32]) -> Result<u32> {
        if depth > MAX_DEPTH {
            bail!("{:?}: a contents tree can't have more than {MAX_DEPTH} levels", n.title);
        }
        let i = self.nodes.len() as u32;
        if i >= NONE - 1 {
            bail!("too many nodes in the contents trees");
        }
        let entry = n.entry.map_or(NONE, |e| entry_id_of[e]);
        if depth == 0 && (entry != NONE || n.anchor.is_some()) {
            bail!("{:?}: a contents tree itself can't open an entry", n.title);
        }
        let title = self.string(&n.title)?;
        let anchor = n.anchor.as_deref().map_or(Ok(NONE), |a| self.string(a))?;
        let slug = match n.slug.as_deref() {
            None => NONE,
            Some(s) if !is_slug(s) => bail!("{s:?} can't be a slug: only ASCII letters, digits, - and _ can be in one"),
            Some(s) => {
                if self.slugs.insert(s, i).is_some() {
                    bail!("the slug {s:?} is used twice in the contents trees");
                }
                self.string(s)?
            }
        };
        if entry != NONE {
            self.links.push((entry, i));
        }
        let flags = if n.expanded { EXPANDED } else { 0 };
        self.nodes.push([parent, NONE, NONE, entry, title, anchor, slug, depth as u32 | (flags as u32) << 16]);
        let mut before = None;
        for c in &n.children {
            let c = self.add(c, i, depth + 1, entry_id_of)?;
            match before.replace(c) {
                None => self.nodes[i as usize][1] = c,
                Some(b) => self.nodes[b as usize][2] = c,
            }
        }
        Ok(i)
    }
}

/// The section for these trees. `entry_id_of` gives the id of each entry, by its index.
pub fn encode(trees: &[Node], entry_id_of: &[u32]) -> Result<Vec<u8>> {
    let mut w = Writer::default();
    let mut roots = Vec::with_capacity(trees.len());
    for t in trees {
        roots.push(w.add(t, NONE, 0, entry_id_of)?);
    }
    w.links.sort_unstable();
    let mut out = Vec::new();
    for n in [trees.len(), w.nodes.len(), w.slugs.len(), w.links.len(), w.strings.len(), 0] {
        out.extend_from_slice(&(n as u32).to_le_bytes());
    }
    let mut pair = |a: u32, b: u32| {
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&b.to_le_bytes());
    };
    roots.iter().for_each(|&r| pair(r, w.nodes[r as usize][4]));
    w.nodes.iter().for_each(|n| n.chunks(2).for_each(|c| pair(c[0], c[1])));
    w.slugs.iter().for_each(|(s, &n)| pair(w.known[s], n));
    w.links.iter().for_each(|&(e, n)| pair(e, n));
    out.extend_from_slice(&w.strings);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use odix_core::toc::Toc;

    fn node(title: &str, entry: Option<usize>, children: Vec<Node>) -> Node {
        Node { title: title.into(), entry, children, ..Default::default() }
    }

    fn two_trees() -> Vec<Node> {
        let mut deep = node("b", Some(2), vec![node("c", None, vec![]), node("a", Some(0), vec![])]);
        (deep.slug, deep.expanded) = (Some("b-1".into()), true);
        let mut last = node("d", Some(0), vec![]);
        last.anchor = Some("x".into());
        let mut second = node("", None, vec![node("a", Some(1), vec![])]);
        second.slug = Some("Two".into());
        vec![node("One", None, vec![node("a", Some(0), vec![]), deep, last]), second]
    }

    #[test]
    fn trees_are_read_as_they_were_written() {
        let sec = encode(&two_trees(), &[5, 6, 3]).unwrap();
        let t = Toc::parse(&sec).unwrap();
        t.check(7).unwrap();
        assert_eq!((t.tree_count(), t.node_count()), (2, 8));
        assert_eq!(t.trees().map(|x| x.unwrap()).map(|x| (x.root, x.name)).collect::<Vec<_>>(), [(0, "One"), (6, "")]);
        let titles = |i: u32| t.children(i).map(|n| n.unwrap().title).collect::<Vec<_>>();
        assert_eq!((titles(0), titles(2), titles(5), titles(6)), (vec!["a", "b", "d"], vec!["c", "a"], vec![], vec!["a"]));
        let b = t.by_slug("b-1").unwrap().unwrap();
        assert_eq!((b.number, b.entry, b.depth, b.expanded, b.anchor), (2, Some(3), 1, true, None));
        assert_eq!(t.by_slug("Two").unwrap().unwrap().number, 6);
        assert!(t.by_slug("two").unwrap().is_none() && t.by_slug("").unwrap().is_none() && t.by_slug("z").unwrap().is_none());
        let of = |e: u32| t.by_entry(e).map(|n| n.unwrap().number).collect::<Vec<_>>();
        assert_eq!((of(5), of(3), of(6), of(4), of(7)), (vec![1, 4, 5], vec![2], vec![7], vec![], vec![]));
        assert_eq!(t.node(5).unwrap().anchor, Some("x"));
        assert_eq!(t.path(4).unwrap().iter().map(|n| n.title).collect::<Vec<_>>(), ["One", "b", "a"]);
        // "a" is in the strings once.
        assert_eq!(sec.windows(2).filter(|w| *w == b"\x01a").count(), 1);
        assert!(t.check(6).is_err(), "entry 6 of 6");
    }

    #[test]
    fn a_damaged_section_is_found_and_never_panics() {
        let sec = encode(&two_trees(), &[5, 6, 3]).unwrap();
        for n in 0..sec.len() {
            assert!(Toc::parse(&sec[..n]).is_err(), "{n} bytes");
        }
        let tables = sec.len() - Toc::parse(&sec).unwrap().string_bytes();
        for at in 0..sec.len() {
            for bit in [1u8, 0x80] {
                let mut s = sec.clone();
                s[at] ^= bit;
                let Ok(t) = Toc::parse(&s) else { continue };
                // The reserved bytes, the other flags and the letters of a title can't be checked.
                let node = at.wrapping_sub(odix_core::toc::HEADER_LEN + 16);
                let free = (20..24).contains(&at) || at >= tables || (at < tables && node < 8 * 32 && node % 32 >= 30);
                assert!(t.check(7).is_err() || free, "byte {at} ^ {bit}");
                for i in 0..t.node_count().min(20) {
                    let _ = (t.node(i), t.path(i), t.children(i).count(), t.by_entry(i).count());
                }
                let _ = (t.by_slug("b-1"), t.trees().count());
            }
        }
    }

    #[test]
    fn what_no_tree_can_have_is_refused() {
        let why = |t: Node| encode(&[t], &[0]).unwrap_err().to_string();
        let slug = |s: &str| Node { slug: Some(s.into()), ..Default::default() };
        assert!(why(node("t", None, vec![slug("a b")])).contains("can't be a slug"));
        assert!(why(node("t", None, vec![slug("a"), slug("a")])).contains("used twice"));
        assert!(why(node("t", Some(0), vec![])).contains("can't open an entry"));
        let deep = |n: usize| (0..n).fold(node("x", None, vec![]), |t, _| node("x", None, vec![t]));
        assert!(encode(&[deep(32)], &[]).is_ok() && why(deep(33)).contains("32 levels"));
    }
}
