//! Contents trees (`TOCS`): what a dictionary's author offers for browsing, apart from the keys.
//!
//! Everything is fixed-width but the strings, so nothing is parsed or kept: each call reads the
//! records it needs from the mapped file. Layout (integers little-endian):
//!
//! ```text
//! u32 × 5   trees, nodes, slugs, entry links, bytes of strings; then 4 reserved bytes
//! trees     u32 root node, u32 name
//! nodes     32 bytes each, depth first: u32 parent, first child, next sibling, entry, title,
//!           anchor, slug; u16 depth, u16 flags
//! slugs     u32 slug, u32 node, in byte order of the slugs
//! links     u32 entry, u32 node, in order
//! strings   varint length and UTF-8 each; the fields above hold offsets into this area
//! ```

use crate::error::{corrupt, Result};
use crate::varint;

/// "None" in every field that is a node, an entry or a string.
pub const NONE: u32 = u32::MAX;
pub const HEADER_LEN: usize = 24;
pub const TREE_LEN: usize = 8;
pub const NODE_LEN: usize = 32;
pub const PAIR_LEN: usize = 8;

/// The deepest level of a node; a tree's root is level 0. Readers may walk a tree recursively.
pub const MAX_DEPTH: u16 = 32;

/// Node flag: the node is open when the tree is first shown.
pub const EXPANDED: u16 = 1;

/// Whether this can be a slug, the name of a node in `toc://` links.
pub fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The `TOCS` section of a file.
#[derive(Clone, Copy, Debug)]
pub struct Toc<'a> {
    data: &'a [u8],
    trees: u32,
    nodes: u32,
    slugs: u32,
    links: u32,
    nodes_at: usize,
    slugs_at: usize,
    links_at: usize,
    strings: &'a [u8],
}

/// A tree: its name, and its root node, which stands for the tree itself and isn't shown in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tree<'a> {
    pub root: u32,
    /// Empty when the author gave none: then the application uses a word of its own.
    pub name: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node<'a> {
    pub number: u32,
    pub parent: Option<u32>,
    pub first_child: Option<u32>,
    pub next_sibling: Option<u32>,
    /// The entry it opens; a heading has none.
    pub entry: Option<u32>,
    pub title: &'a str,
    /// The id of an element in the entry.
    pub anchor: Option<&'a str>,
    pub slug: Option<&'a str>,
    pub depth: u16,
    pub expanded: bool,
}

fn some(v: u32) -> Option<u32> {
    (v != NONE).then_some(v)
}

impl<'a> Toc<'a> {
    /// Reads the header and checks that the tables are inside the section.
    pub fn parse(data: &'a [u8]) -> Result<Toc<'a>> {
        if data.len() < HEADER_LEN {
            return corrupt("TOCS too short");
        }
        let n = |i: usize| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
        let (trees, nodes, slugs, links, strings) = (n(0), n(1), n(2), n(3), n(4));
        // In u64, because a phone may have 32-bit addresses.
        let nodes_at = HEADER_LEN as u64 + trees as u64 * TREE_LEN as u64;
        let slugs_at = nodes_at + nodes as u64 * NODE_LEN as u64;
        let links_at = slugs_at + slugs as u64 * PAIR_LEN as u64;
        let strings_at = links_at + links as u64 * PAIR_LEN as u64;
        let end = strings_at + strings as u64;
        if end > data.len() as u64 {
            return corrupt("TOCS tables out of range");
        }
        Ok(Toc { data, trees, nodes, slugs, links, nodes_at: nodes_at as usize, slugs_at: slugs_at as usize, links_at: links_at as usize, strings: &data[strings_at as usize..end as usize] })
    }

    pub fn tree_count(&self) -> u32 {
        self.trees
    }

    /// All nodes, the roots of the trees too.
    pub fn node_count(&self) -> u32 {
        self.nodes
    }

    fn u32_at(&self, o: usize) -> u32 {
        u32::from_le_bytes(self.data[o..o + 4].try_into().unwrap())
    }

    fn string(&self, offset: u32) -> Result<&'a str> {
        let mut pos = offset as usize;
        let len = varint::read_usize(self.strings, &mut pos)?;
        match pos.checked_add(len).and_then(|end| self.strings.get(pos..end)).map(std::str::from_utf8) {
            Some(Ok(s)) => Ok(s),
            _ => corrupt("TOCS: bad string"),
        }
    }

    /// Bytes of the strings, at the end of the section.
    pub fn string_bytes(&self) -> usize {
        self.strings.len()
    }

    pub fn tree(&self, i: u32) -> Result<Tree<'a>> {
        if i >= self.trees {
            return corrupt(format!("TOCS: no tree {i}"));
        }
        let o = HEADER_LEN + i as usize * TREE_LEN;
        Ok(Tree { root: self.u32_at(o), name: self.string(self.u32_at(o + 4))? })
    }

    pub fn trees(&self) -> impl Iterator<Item = Result<Tree<'a>>> {
        let t = *self;
        (0..t.trees).map(move |i| t.tree(i))
    }

    pub fn node(&self, i: u32) -> Result<Node<'a>> {
        if i >= self.nodes {
            return corrupt(format!("TOCS: no node {i}"));
        }
        let o = self.nodes_at + i as usize * NODE_LEN;
        let field = |n: usize| self.u32_at(o + n * 4);
        let text = |n: usize| some(field(n)).map(|s| self.string(s)).transpose();
        let (parent, first_child, next_sibling) = (some(field(0)), some(field(1)), some(field(2)));
        // Depth first: so a walk in any direction ends, whatever the file holds.
        if parent.is_some_and(|p| p >= i) || first_child.is_some_and(|c| c <= i) || next_sibling.is_some_and(|s| s <= i) {
            return corrupt(format!("TOCS: node {i} is out of order"));
        }
        let last = field(7);
        Ok(Node {
            number: i,
            parent,
            first_child,
            next_sibling,
            entry: some(field(3)),
            title: self.string(field(4))?,
            anchor: text(5)?,
            slug: text(6)?,
            depth: last as u16,
            expanded: (last >> 16) as u16 & EXPANDED != 0,
        })
    }

    /// The nodes directly below this one, in order. Ends after an error.
    pub fn children(&self, i: u32) -> impl Iterator<Item = Result<Node<'a>>> {
        let t = *self;
        let mut next = t.node(i).map(|n| n.first_child);
        std::iter::from_fn(move || {
            let n = match std::mem::replace(&mut next, Ok(None)) {
                Ok(i) => t.node(i?),
                Err(e) => return Some(Err(e)),
            };
            if let Ok(n) = &n {
                next = Ok(n.next_sibling);
            }
            Some(n)
        })
    }

    /// The node and those above it, the root first.
    pub fn path(&self, i: u32) -> Result<Vec<Node<'a>>> {
        let mut out = vec![self.node(i)?];
        while let Some(p) = out[out.len() - 1].parent {
            out.push(self.node(p)?);
        }
        out.reverse();
        Ok(out)
    }

    /// A record of one of the two indexes.
    fn pair(&self, table: usize, i: u32) -> (u32, u32) {
        let o = table + i as usize * PAIR_LEN;
        (self.u32_at(o), self.u32_at(o + 4))
    }

    /// The node a `toc://` link with this slug opens.
    pub fn by_slug(&self, slug: &str) -> Result<Option<Node<'a>>> {
        let (mut lo, mut hi) = (0, self.slugs);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let (s, node) = self.pair(self.slugs_at, mid);
            match self.string(s)?.as_bytes().cmp(slug.as_bytes()) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return self.node(node).map(Some),
            }
        }
        Ok(None)
    }

    /// The nodes that open this entry, in order.
    pub fn by_entry(&self, entry: u32) -> impl Iterator<Item = Result<Node<'a>>> {
        let t = *self;
        let (mut lo, mut hi) = (0, t.links);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if t.pair(t.links_at, mid).0 < entry {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        (lo..t.links).map(move |i| t.pair(t.links_at, i)).take_while(move |p| p.0 == entry).map(move |p| t.node(p.1))
    }

    /// Checks all of it, for a verify command and for tools that walk every node: the nodes fit
    /// together, the indexes are in order and complete, and every entry exists.
    pub fn check(&self, entry_count: u32) -> Result<()> {
        let bad = |i: u32, what: &str| corrupt(format!("TOCS: node {i} {what}"));
        let roots: Vec<Tree> = self.trees().collect::<Result<_>>()?;
        let mut tree = 0;
        let (mut slugs, mut links) = (0u32, 0u32);
        // The last node of each level on the way to the present one.
        let mut open: Vec<Node> = Vec::new();
        for i in 0..self.nodes {
            let n = self.node(i)?;
            let d = n.depth as usize;
            if d > open.len() || n.depth > MAX_DEPTH {
                return bad(i, "has a wrong depth");
            }
            if open.last().is_some_and(|last| last.first_child != (d == open.len()).then_some(i)) {
                return bad(i - 1, "has a wrong first child");
            }
            if open[(d + 1).min(open.len())..].iter().any(|x| x.next_sibling.is_some()) || open.get(d).is_some_and(|x| x.next_sibling != (d > 0).then_some(i)) {
                return bad(i, "is not where its siblings are");
            }
            open.truncate(d);
            if n.parent != open.last().map(|p| p.number) {
                return bad(i, "has a wrong parent");
            }
            if d == 0 {
                if roots.get(tree).is_none_or(|t| t.root != i || t.name != n.title) || n.entry.is_some() || n.anchor.is_some() {
                    return bad(i, "is not the root of a tree");
                }
                tree += 1;
            }
            if let Some(e) = n.entry {
                links += 1;
                if e >= entry_count {
                    return bad(i, "leads to an entry that isn't there");
                }
            }
            if let Some(s) = n.slug {
                slugs += 1;
                if !is_slug(s) {
                    return bad(i, "has a slug that isn't one");
                }
            }
            open.push(n);
        }
        if open.last().is_some_and(|last| last.first_child.is_some()) || open.iter().any(|x| x.next_sibling.is_some()) {
            return corrupt("TOCS: the last node isn't the end of its tree");
        }
        if tree != roots.len() {
            return corrupt("TOCS: a tree without nodes");
        }
        // As many as there are nodes with one, in order without repeats, and each right: so all.
        if slugs != self.slugs || links != self.links {
            return corrupt("TOCS: an index is incomplete");
        }
        let mut before = None;
        for i in 0..self.slugs {
            let (s, node) = self.pair(self.slugs_at, i);
            let s = self.string(s)?;
            if before.is_some_and(|b: &str| b.as_bytes() >= s.as_bytes()) || self.node(node)?.slug != Some(s) {
                return corrupt("TOCS: the index of slugs is wrong");
            }
            before = Some(s);
        }
        let mut before = None;
        for i in 0..self.links {
            let p = self.pair(self.links_at, i);
            if before.is_some_and(|b| b >= p) || self.node(p.1)?.entry != Some(p.0) {
                return corrupt("TOCS: the index of entries is wrong");
            }
            before = Some(p);
        }
        Ok(())
    }
}
