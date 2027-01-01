//! Redirects to a place in an entry: `@@@LINK=word#anchor`.
//!
//! `#` is an ordinary character in keys, so it starts an anchor only where nothing has the whole
//! target as its key but something has the part before it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use anyhow::Result;
use rayon::prelude::*;
use regex::{Captures, Regex};

use odix_build::job::{self, Job};
use odix_core::resource::percent_decode;
use odix_core::text::decode_entity;
use odix_core::{NormProfile, Odix};

use crate::convert::Link;

/// The anchors of the redirects that have one, by record.
pub type Anchors = BTreeMap<usize, String>;

/// The ways a target can be a word and an anchor, the longest word first: `C##x` is `x` in `C#`.
pub(crate) fn ways(target: &str) -> impl Iterator<Item = (&str, &str)> {
    target.rmatch_indices('#').map(|(p, _)| (target[..p].trim_end(), target[p + 1..].trim_start())).filter(|(w, a)| !w.is_empty() && !a.is_empty())
}

/// Takes the anchors off the targets of the redirects `maybe`, which are `@@@LINK=` text with a `#`,
/// and returns them. `key` gives the key of a record. A target that something has as its key, by the
/// rules lookups use, stays whole, and so does one where nothing has the word either.
pub fn split<'a>(key: &(dyn Fn(usize) -> &'a str + Sync), links: &mut [Option<Link>], maybe: &[usize], norm: &NormProfile, job: &dyn Job) -> Result<Anchors> {
    let target = |l: &Option<Link>| match l {
        Some(Link::Headword(t)) => t.clone(),
        _ => String::new(),
    };
    let mut wanted: HashSet<String> = HashSet::new();
    for &i in maybe {
        job::check(job)?;
        let t = target(&links[i]);
        wanted.extend(ways(&t).map(|(w, _)| norm.normalize(w)));
        wanted.insert(norm.normalize(&t));
    }
    // Which of these are keys, and of which records: the first, and whether there are others.
    let found: Vec<(String, usize)> = (0..links.len()).into_par_iter().filter_map(|i| Some((norm.normalize(key(i)), i)).filter(|k| wanted.contains(&k.0))).collect();
    let mut known: HashMap<String, (usize, bool)> = HashMap::new();
    for (k, i) in found {
        known.entry(k).and_modify(|e| e.1 = true).or_insert((i, false));
    }
    let mut out = Anchors::new();
    for &i in maybe {
        job::check(job)?;
        // A redirect can't lead to itself.
        let has = |word: &str| known.get(&norm.normalize(word)).is_some_and(|&(first, more)| more || first != i);
        let t = target(&links[i]);
        if has(&t) {
            continue;
        }
        let found = ways(&t).find(|w| has(w.0));
        if let Some((word, anchor)) = found {
            links[i] = Some(Link::Headword(word.to_owned()));
            out.insert(i, anchor.to_owned());
        }
    }
    Ok(out)
}

/// The ids elements have in this text: `id` and `name` in HTML, and `{#id}` in Markdown.
fn ids(text: &str) -> impl Iterator<Item = Cow<'_, str>> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(?i)[\s"'/](?:id|name)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))|\{#([^}\s]+)\}"#).unwrap());
    re.captures_iter(text).filter_map(|c| (1..=4).find_map(|n| c.get(n))).map(|m| unescape(m.as_str()))
}

fn unescape(s: &str) -> Cow<'_, str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let re = RE.get_or_init(|| Regex::new("&([A-Za-z]+|#[0-9]+|#[xX][0-9A-Fa-f]+);").unwrap());
    re.replace_all(s, |c: &Captures| decode_entity(&c[1]).map_or_else(|| c[0].to_owned(), String::from))
}

/// Which of these anchors are the id of an element in the text, as they are written or with `%XX`
/// decoded, as browsers look for them.
pub fn found_in(text: &str, anchors: &[&str]) -> Vec<bool> {
    let ids: HashSet<Cow<str>> = ids(text).collect();
    anchors.iter().map(|a| ids.contains(*a) || percent_decode(a).is_some_and(|d| ids.contains(d.as_str()))).collect()
}

/// Whether each of these entries, with its header and footer, has its anchor, as [`found_in`] finds it.
pub fn present(odix: &Odix, wanted: &[(u32, &str)], job: &dyn Job) -> Result<Vec<bool>> {
    let mut order: Vec<usize> = (0..wanted.len()).collect();
    order.sort_by_key(|&n| wanted[n].0);
    let mut out = vec![false; wanted.len()];
    for these in order.chunk_by(|a, b| wanted[*a].0 == wanted[*b].0) {
        job::check(job)?;
        let html = odix.entries_fragment(&[wanted[these[0]].0])?;
        let anchors: Vec<&str> = these.iter().map(|&n| wanted[n].1).collect();
        these.iter().zip(found_in(&html, &anchors)).for_each(|(&n, f)| out[n] = f);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use odix_build::job::NoJob;

    #[test]
    fn anchors_are_split_off_only_where_the_word_is_known() {
        let keys = ["test", "C", "C#", "a", "b", "c", "d", "e", "f", "g", "h#x", "i", "Straße"];
        let to = |t: &str| Some(Link::Headword(t.to_owned()));
        // What each redirect from record 3 on leads to.
        let targets = ["test#one", "C#", "C##x", "c#x", "nothing#x", "test#", "#x", "h#x", "TEST # two#three"];
        let mut links = vec![None, None, None];
        links.extend(targets.iter().take(7).map(|t| to(t)));
        links.extend([to("test#h"), to("strasse#x"), None]);
        let maybe: Vec<usize> = (3..12).collect();
        let norm = NormProfile::new(odix_core::CaseFold::Full, false, "");
        let found = split(&|i| keys[i], &mut links, &maybe, &norm, &NoJob).unwrap();
        let word = |i: usize| match &links[i] {
            Some(Link::Headword(t)) => t.as_str(),
            _ => "",
        };
        let got: Vec<(&str, Option<&str>)> = maybe.iter().map(|&i| (word(i), found.get(&i).map(String::as_str))).collect();
        assert_eq!(
            got,
            [
                ("test", Some("one")),
                ("C#", None),
                ("C#", Some("x")),
                ("c", Some("x")),
                ("nothing#x", None),
                // Nothing says that this isn't a word that is missing.
                ("test#", None),
                ("#x", None),
                ("test", Some("h")),
                ("strasse", Some("x")),
            ]
        );
        assert_eq!(ways("TEST # two#three").collect::<Vec<_>>(), [("TEST # two", "three"), ("TEST", "two#three")]);
        // A redirect whose own key is its whole target doesn't lead to itself.
        let mut links = vec![None, to("x#y")];
        let found = split(&|i| ["x", "x#y"][i], &mut links, &[1], &norm, &NoJob).unwrap();
        assert_eq!((&links[1], &found[&1][..]), (&to("x"), "y"));
    }

    #[test]
    fn ids_are_found_as_html_and_markdown_write_them() {
        let found: Vec<_> = ids(r##"<p id="a"><a name='b c'><i class=x ID = d><b data-id="no" id="e&amp;f&#33;"> ## H {#g} id="text" "##).collect();
        assert_eq!(found, ["a", "b c", "d", "e&f!", "g", "text"]);
    }
}
