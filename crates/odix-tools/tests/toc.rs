//! Contents trees: which entries their nodes find, and what becomes of them in a rebuild.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rand::prelude::*;

use odix_core::{CaseFold, Odix};
use odix_tools::convert::{convert_source, Options, Report, ResourcePlan};
use odix_tools::export::{export_text, sidecar, ExportOptions, SourceMeta};
use odix_tools::merge::{merge, MergeOptions, MergeReport};
use odix_tools::source_text::TextSource;
use odix_tools::resources::{first_member, for_each_member, pack, read_member};
use odix_tools::toc::{find, Target, Toc};

fn options(toc: &str) -> Options {
    // With given templates, which are none, the entries stay as they are.
    let mut o = Options { toc: Some(Toc::parse(toc).unwrap()), given_templates: Some(Default::default()), ..Options::default() };
    o.settings.level = 1;
    o
}

fn build_as(dir: &Path, entries: &[(&str, &str)], o: &Options) -> Report {
    let txt = dir.join("x.txt");
    std::fs::write(&txt, entries.iter().map(|(k, t)| format!("{k}\n{t}\n</>\n")).collect::<String>()).unwrap();
    let r = convert_source(&TextSource::open(&[txt], BTreeMap::new()).unwrap(), "x", &ResourcePlan::Keep(vec![]), dir, o).unwrap();
    let v = r.verify.as_ref().unwrap();
    assert_eq!((v.toc_failures, v.redirect_failures, v.lookup_failures), (0, 0, 0), "{v:?}");
    r
}

fn build(dir: &Path, entries: &[(&str, &str)], toc: &str) -> Report {
    build_as(dir, entries, &options(toc))
}

/// The nodes in order, without the trees: title, the text of the entry, anchor.
fn nodes(path: &Path) -> Vec<(String, String, String)> {
    let o = Odix::open(path).unwrap();
    let t = o.toc().unwrap().unwrap();
    t.check(o.entry_count()).unwrap();
    let all = (0..t.node_count()).map(|i| t.node(i).unwrap()).filter(|n| n.depth > 0);
    all.map(|n| (n.title.into(), n.entry.map(|e| o.entry_html(e).unwrap()).unwrap_or_default(), n.anchor.unwrap_or_default().into())).collect()
}

fn check(path: &Path, want: &[(&str, &str, &str)]) {
    let got = nodes(path);
    let got: Vec<_> = got.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())).collect();
    assert_eq!(got, want);
}

fn section(path: &Path) -> Vec<u8> {
    let (o, file) = (Odix::open(path).unwrap(), std::fs::read(path).unwrap());
    let s = o.sections.iter().find(|s| s.name() == "TOCS").expect("no TOCS section");
    file[s.offset as usize..(s.offset + s.length) as usize].to_vec()
}

const WORDS: &[(&str, &str)] = &[
    ("bank", "<p id=\"r\">river</p>"),
    ("bank", "<p id=\"m\">money</p>"),
    ("Bank", "<p>a name</p>"),
    ("C", "<p id=\"x\">letter</p>"),
    ("C#", "<p id=\"x\">note</p>"),
    ("shore", "@@@LINK=bank#r"),
];

#[test]
fn nodes_find_their_entries() {
    let dir = tempdir::Dir::new();
    let toc = r#"{"title":"T","children":[
        {"entry":"bank"}, {"entry":"bank","index":1}, {"entry":"Bank"}, {"entry":"shore"}, {"entry":"shore","anchor":"m","index":1},
        {"entry":"C#"}, {"entry":"C##x"}, {"title":"see","entry":"c#x"}, {"title":"G","children":[{"entry":"none"},{"title":"N","entry":"none#a"}]},
        {"entry":"bank","index":2}, {"title":"money","entry":"bank","anchor":"m"}, {"entry":"C#x","anchor":"x"}]}"#;
    let r = build(dir.path(), WORDS, toc);
    let (river, money) = (WORDS[0].1, WORDS[1].1);
    check(&r.odix_path, &[
        ("bank", river, ""), ("bank", money, ""), ("Bank", WORDS[2].1, ""), ("bank", river, "r"), ("bank", money, "m"),
        ("C#", WORDS[4].1, ""), ("C#", WORDS[4].1, "x"), ("see", WORDS[3].1, "x"), ("G", "", ""), ("none", "", ""), ("N", "", ""),
        ("bank", river, ""), ("money", river, "m"), ("C#x", "", ""),
    ]);
    let t = r.toc.unwrap();
    assert_eq!((t.trees, t.nodes), (1, 14));
    assert_eq!(t.not_found, ["T › G › none → \"none\"", "T › G › N → \"none#a\"", "T › C#x → \"C#x\""]);
    assert_eq!(t.wrong_index, ["T › bank: \"bank\" has 2 entries, and no index 2"]);
    assert_eq!(t.anchors_missing, ["T › money → \"bank\" #m (the entry with \"index\": 1 has it)"]);
}

/// The resolver runs before there is a file; lookups in the file must find the same.
#[test]
fn nodes_lead_where_lookups_do() {
    let mut rng = StdRng::seed_from_u64(7);
    let (mut with_anchor, mut found, mut lost) = (0, 0, 0);
    for round in 0..150 {
        let dir = tempdir::Dir::new();
        let word = |rng: &mut StdRng| -> String {
            let n = rng.gen_range(1..=2);
            (0..n).map(|_| *["a", "A", "b", "B", "#", "-", "ß", "SS", "Ａ"].choose(rng).unwrap()).collect()
        };
        let mut words: Vec<(String, String)> = Vec::new();
        for i in 0..rng.gen_range(3..14) {
            let target = format!("@@@LINK={}{}", word(&mut rng), ["", "#p", "#q"].choose(&mut rng).unwrap());
            words.push((word(&mut rng), if i > 0 && rng.gen_bool(0.5) { target } else { format!("entry {i}") }));
        }
        let asked: Vec<String> = (0..60).map(|_| word(&mut rng) + ["", "", "#p", " # q"].choose(&mut rng).unwrap()).collect();
        let children: Vec<_> = asked.iter().map(|w| serde_json::json!({ "title": "x", "entry": w })).collect();
        let mut o = options(&serde_json::json!({ "children": children }).to_string());
        o.casefold = *[CaseFold::Full, CaseFold::None].choose(&mut rng).unwrap();
        o.strip_chars = ["", "-", "-#"].choose(&mut rng).unwrap().to_string();
        let list: Vec<(&str, &str)> = words.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let txt = dir.path().join("x.txt");
        std::fs::write(&txt, list.iter().map(|(k, t)| format!("{k}\n{t}\n</>\n")).collect::<String>()).unwrap();
        let r = convert_source(&TextSource::open(&[txt], BTreeMap::new()).unwrap(), "x", &ResourcePlan::Keep(vec![]), dir.path(), &o).unwrap();
        let v = r.verify.as_ref().unwrap();
        assert_eq!(v.toc_failures, 0, "round {round}: {list:?}: {v:?}");

        let odix = Odix::open(&r.odix_path).unwrap();
        let first = |w: &str| odix.lookup(w).unwrap().first().map(|h| h.entry_id);
        let t = odix.toc().unwrap().unwrap();
        for (w, n) in asked.iter().zip(t.children(0)) {
            let n = n.unwrap();
            let splits = w.rmatch_indices('#').map(|(p, _)| (w[..p].trim(), w[p + 1..].trim())).filter(|(a, b)| !a.is_empty() && !b.is_empty());
            let want = match first(w) {
                Some(id) => Some((id, odix.anchor(w, id).unwrap())),
                None => splits.into_iter().find_map(|(a, b)| Some((first(a)?, Some(b.to_owned())))),
            };
            assert_eq!(n.entry.map(|e| (e, n.anchor.map(str::to_owned))), want, "round {round}: {w:?} in {list:?}, {:?} {:?}", o.casefold, o.strip_chars);
            match want {
                Some((_, Some(_))) => with_anchor += 1,
                Some(_) => found += 1,
                None => lost += 1,
            }
        }
    }
    assert!(with_anchor > 500 && found > 1000 && lost > 500, "{with_anchor} {found} {lost}");
}

/// The apps' files are found in the apps' order, and one that can't be read is said to be.
#[test]
fn contents_files_of_the_apps_are_found() {
    let dir = tempdir::Dir::new();
    let d = dir.path();
    let (mdx, res) = (d.join("w.mdx"), d.join("res"));
    std::fs::create_dir_all(&res).unwrap();
    let json = |word: &str| format!("\u{feff}{{\"children\":[{{\"entry\":\"{word}\"}}]}}");
    let ncx = |word: &str| format!("<ncx><navMap><navPoint><content src=\"{word}\"/></navPoint></navMap></ncx>");
    let found = || {
        let t = find(&mdx)?;
        let word = t.trees.first().map(|t| match &t.children[0].target {
            Some(Target::Word(w, None)) => w.clone(),
            x => panic!("{x:?}"),
        });
        Some((word.unwrap_or_default(), t.found.unwrap(), t.unreadable))
    };
    assert!(found().is_none());

    // From the last to the first place, in the second of two packages and in any case.
    let zips = [d.join("w.res.zip"), d.join("w.res.1.zip")];
    std::fs::write(res.join("other.json"), "{}").unwrap();
    pack(std::slice::from_ref(&res), &zips[0], None).unwrap();
    for (name, text) in [("W.toc.ncx", ncx("4")), ("_Table_of_content.ncx", ncx("3")), ("w.toc.json", json("2")), ("_table_of_content.json", json("1"))] {
        std::fs::write(res.join(name), &text).unwrap();
        pack(std::slice::from_ref(&res), &zips[1], None).unwrap();
        let (word, at, bad) = found().unwrap();
        assert!(text.contains(&word) && !word.is_empty() && bad.is_none(), "{name}: {word}");
        assert!(at.starts_with(&format!("{name} in ")) && at.ends_with("w.res.1.zip"), "{at}");
    }
    // Beside the dictionary they win.
    for (name, text) in [("w.toc.ncx", ncx("b")), ("w.toc.json", json("a"))] {
        std::fs::write(d.join(name), &text).unwrap();
        let (word, at, _) = found().unwrap();
        assert!(text.contains(&word) && at == d.join(name).display().to_string());
    }
    // The first one counts, also when it is wrong.
    std::fs::write(d.join("w.toc.json"), "{\"children\": 1}").unwrap();
    let (word, _, bad) = found().unwrap();
    assert!(word.is_empty() && bad.unwrap().contains("line 1"));

    // Then the dictionary has no trees, and the report says why.
    let mut o = options(r#"{"children":[]}"#);
    o.toc = find(&mdx);
    let r = build_as(d, WORDS, &o);
    assert!(Odix::open(&r.odix_path).unwrap().toc().unwrap().is_none());
    let t = r.toc.unwrap();
    assert!(t.trees == 0 && t.unreadable.is_some() && t.found.unwrap().ends_with("w.toc.json"));
    // So does a damaged package.
    ["w.toc.json", "w.toc.ncx"].iter().for_each(|f| std::fs::remove_file(d.join(f)).unwrap());
    std::fs::write(&zips[0], "no ZIP").unwrap();
    assert!(found().unwrap().2.is_some());
}

/// One member is read as it is among all of them, from an MDD as from a folder.
#[test]
fn single_members_are_read() {
    let dir = tempdir::Dir::new();
    let mdd = dir.path().join("w.mdd");
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/Test_Link.mdx"), &mdd).unwrap();
    std::fs::create_dir(dir.path().join("f")).unwrap();
    std::fs::write(dir.path().join("f/É.txt"), "e").unwrap();
    for source in [mdd, dir.path().join("f")] {
        let mut all: Vec<(String, Vec<u8>)> = Vec::new();
        for_each_member(&source, |n, d| {
            if !all.iter().any(|a| a.0 == n) {
                all.push((n.into(), d.into()));
            }
            Ok(())
        })
        .unwrap();
        assert!(!all.is_empty());
        for (n, d) in &all {
            assert_eq!(read_member(&source, n).unwrap(), *d, "{n}");
        }
        assert!(read_member(&source, "none").is_err());
        let (name, data) = &all[0];
        let (at, n, d) = first_member(std::slice::from_ref(&source), &["none".into(), name.to_lowercase()]).unwrap().unwrap();
        assert!(at == source && n.to_lowercase() == name.to_lowercase() && d == read_member(&source, &n).unwrap() && !data.is_empty());
    }
}

#[test]
fn export_and_build_make_the_same_section() {
    let dir = tempdir::Dir::new();
    for (n, toc) in [
        r#"{"title":"T","slug":"t","children":[{"entry":"bank","index":1},{"title":"G","slug":"g","expanded":true,"children":[{"entry":"shore"},{"entry":"C#"},{"entry":"gone"}]},{"title":" a　b\n c ","entry":"Bank"}]}"#,
        r#"{"trees":[{"title":"One","children":[{"entry":"C"}]},{"title":"Two","children":[{"entry":"C","anchor":"x"}]}]}"#,
    ].iter().enumerate() {
        let r = build(dir.path(), WORDS, toc);
        let first = section(&r.odix_path);
        let odix = Odix::open(&r.odix_path).unwrap();
        // What `--like` takes.
        assert_eq!(section(&build_as(&sub(&dir, "like"), WORDS, &Options { toc: Toc::from_odix(&odix).unwrap(), ..options("{}") }).odix_path), first);
        let out = dir.path().join(format!("back{n}/back.txt"));
        let e = export_text(&odix, &out, &ExportOptions::default()).unwrap();
        assert_eq!(e.toc, Some((sidecar(&out, "toc.json"), n + 1)));
        let text = std::fs::read_to_string(sidecar(&out, "toc.json")).unwrap();
        let src = TextSource::open(std::slice::from_ref(&out), SourceMeta::read(&e.meta_path).unwrap().to_header()).unwrap();
        let again = convert_source(&src, "again", &ResourcePlan::Keep(vec![]), dir.path(), &options(&text)).unwrap();
        assert_eq!(section(&again.odix_path), first, "{text}");
    }
    // Trees without nodes make no section.
    let r = build(dir.path(), WORDS, r#"{"title":"T"}"#);
    let o = Odix::open(&r.odix_path).unwrap();
    assert!(o.toc().unwrap().is_none() && Toc::from_odix(&o).unwrap().is_none());
    let e = export_text(&o, &dir.path().join("none.txt"), &ExportOptions::default()).unwrap();
    assert!(e.toc.is_none() && !dir.path().join("none.toc.json").exists());
}

fn sub(dir: &tempdir::Dir, name: &str) -> PathBuf {
    let d = dir.path().join(name);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(path: &Path, name: &str, patch: &str) -> MergeReport {
    let p = path.with_file_name(name);
    std::fs::write(&p, patch).unwrap();
    merge(path, &[p], &MergeOptions::default(), &mut |w| panic!("{w}")).unwrap()
}

const TREE: &str = r#"{"title":"T","slug":"t","children":[{"title":"one","entry":"bank"},{"title":"two","entry":"bank","index":1,"anchor":"m"},{"title":"C","entry":"C","expanded":true,"children":[{"title":"s","slug":"s","entry":"shore"}]}]}"#;

#[test]
fn a_merge_keeps_nodes_on_their_entries() {
    let dir = tempdir::Dir::new();
    let (river, money, letter) = (WORDS[0].1, WORDS[1].1, WORDS[3].1);
    let fresh = || build(dir.path(), WORDS, TREE).odix_path;

    // New entries move the ids, and nothing else changes.
    let x = fresh();
    let before = section(&x);
    let r = run(&x, "p.jsonl", "{\"op\":\"add\",\"headword\":\"aaa\",\"html\":\"1\"}\n{\"op\":\"add\",\"headword\":\"bank\",\"html\":\"2\"}\n");
    check(&x, &[("one", river, ""), ("two", money, "m"), ("C", letter, ""), ("s", river, "r")]);
    assert!(section(&x) != before);
    assert!(r.build.unwrap().toc.unwrap().remarks().is_empty());
    let o = Odix::open(&x).unwrap();
    let t = o.toc().unwrap().unwrap();
    assert!(t.by_slug("s").unwrap().unwrap().number == 4 && t.node(3).unwrap().expanded);
    drop(o);

    // A replaced entry keeps its nodes; a removed one leaves headings.
    let x = fresh();
    run(&x, "p.jsonl", "{\"op\":\"replace\",\"headword\":\"bank\",\"index\":1,\"html\":\"new\"}\n");
    check(&x, &[("one", river, ""), ("two", "new", "m"), ("C", letter, ""), ("s", river, "r")]);
    let r = run(&x, "p.jsonl", "{\"op\":\"delete\",\"headword\":\"bank\",\"index\":0}\n");
    check(&x, &[("one", "", ""), ("two", "new", "m"), ("C", letter, ""), ("s", "", "")]);
    assert_eq!(r.build.unwrap().toc.unwrap().not_found, ["T › one", "T › C › s"]);
}

#[test]
fn nodes_follow_a_headword_that_source_text_replaces() {
    let dir = tempdir::Dir::new();
    let letter = WORDS[3].1;
    let x = build(dir.path(), WORDS, TREE).odix_path;
    run(&x, "p.txt", "bank\n1\n</>\nbank\n2\n</>\nbank\n3\n</>\n");
    check(&x, &[("one", "1", ""), ("two", "2", "m"), ("C", letter, ""), ("s", "1", "r")]);
    // There is no second one now, so its node leads to the first. Two patches in one merge.
    let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    std::fs::write(&a, "bank\nx\n</>\nbank\ny\n</>\n").unwrap();
    std::fs::write(&b, "bank\nz\n</>\n").unwrap();
    merge(&x, &[a, b], &MergeOptions::default(), &mut |w| panic!("{w}")).unwrap();
    check(&x, &[("one", "z", ""), ("two", "z", "m"), ("C", letter, ""), ("s", "z", "r")]);
    // An entry that became a redirect is gone, and so is a deleted one.
    run(&x, "p.txt", "bank\n@@@LINK=C\n</>\nC\n@@@DELETE\n</>\nC#\n@@@LINK=Bank\n</>\n");
    check(&x, &[("one", "", ""), ("two", "", ""), ("C", "", ""), ("s", "", "")]);
}

mod tempdir {
    use std::path::{Path, PathBuf};

    /// A folder under the system temp folder, deleted on drop.
    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Dir {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("odix-toc-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
