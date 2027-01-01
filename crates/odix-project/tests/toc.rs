//! Contents trees in a project: a build has those that `convert` makes, and they follow the entries.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rand::prelude::*;

use odix_core::{CaseFold, Odix};
use odix_project::build::{build, BuildOptions};
use odix_project::check::{check, check_with, CheckOptions, DeadLink};
use odix_project::import::{import, ImportOptions, ImportReport};
use odix_project::update::{compare, Relation};
use odix_project::{snapshot, ContentsNode, Edit, Error, Mode, NodeTarget, Project, Target, Uuid};
use odix_tools::convert::{convert, convert_source, Options, Report, ResourcePlan};
use odix_tools::export::SourceMeta;
use odix_tools::job::NoJob;
use odix_tools::merge::{merge, MergeOptions};
use odix_tools::source_text::TextSource;
use odix_tools::toc::{self, Toc};

mod common;
use common::{add, dump, files, ids, redirect, write, CancelAt, Dir};

const TABLES: &[&str] = &["toc_node", "entry", "entry_body", "redirect", "change_set", "change_item", "info"];

fn section(path: &Path) -> Option<Vec<u8>> {
    let (o, file) = (Odix::open(path).unwrap(), std::fs::read(path).unwrap());
    o.sections.iter().find(|s| s.name() == "TOCS").map(|s| file[s.offset as usize..(s.offset + s.length) as usize].to_vec())
}

/// Builds a project that may be open, and checks the result.
fn built(manifest: &Path, out: &Path) -> (PathBuf, Report) {
    let _ = std::fs::remove_dir_all(out);
    let b = build(manifest, &BuildOptions { out: Some(out.into()), check: true, ..Default::default() }, &NoJob).unwrap();
    assert!(b.report.verify.is_some());
    (b.generation.odix, b.report)
}

/// The nodes of a built project in order, without the trees: title, the text of the entry, anchor.
fn nodes(p: &Project, dir: &Dir) -> Vec<(String, String, String)> {
    let o = Odix::open(&built(p.manifest_path(), &dir.join("b")).0).unwrap();
    let Some(t) = o.toc().unwrap() else { return Vec::new() };
    t.check(o.entry_count()).unwrap();
    let all = (0..t.node_count()).map(|i| t.node(i).unwrap()).filter(|n| n.depth > 0);
    all.map(|n| (n.title.into(), n.entry.map(|e| o.entry_html(e).unwrap()).unwrap_or_default(), n.anchor.unwrap_or_default().into())).collect()
}

fn is(p: &Project, dir: &Dir, want: &[(&str, &str, &str)]) {
    let got = nodes(p, dir);
    assert_eq!(got.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())).collect::<Vec<_>>(), want);
}

fn set(p: &mut Project, json: &str) -> (toc::TocReport, bool) {
    p.set_toc(&Toc::parse(json).unwrap(), &NoJob).unwrap()
}

fn same(p: &Project, json: &str) {
    let got: serde_json::Value = serde_json::from_str(&p.toc().unwrap().unwrap().to_json().unwrap()).unwrap();
    assert_eq!(got, serde_json::from_str::<serde_json::Value>(json).unwrap());
}

fn edit(p: &mut Project, e: Edit) {
    assert!(p.db_mut().apply("edit", &[e]).unwrap());
}

/// A project with two entries of one headword, another entry, and a redirect with an anchor.
fn example(dir: &Dir) -> (Project, [Uuid; 3]) {
    let mut p = dir.project();
    let [a, b, c, r] = ids();
    let edits = [add(a, "bank", "<p id=\"r\">river</p>"), add(b, "bank", "money"), add(c, "cat", "pet"), redirect(r, "shore", Target::Entry(a)), Edit::SetAnchor { uid: r, anchor: Some("r".into()) }];
    p.db_mut().apply("add", &edits).unwrap();
    (p, [a, b, c])
}

/// The trees as a file, and the nodes of a build.
type State = (Option<String>, Vec<(String, String, String)>);

const RIVER: &str = "<p id=\"r\">river</p>";

#[test]
fn an_import_keeps_the_trees_that_a_build_of_the_source_has() {
    let mut rng = StdRng::seed_from_u64(11);
    let (mut found, mut lost) = (0, 0);
    for round in 0..40 {
        let dir = Dir::new();
        let word = |rng: &mut StdRng| -> String {
            let n = rng.gen_range(1..=2);
            (0..n).map(|_| *["a", "A", "b", "B", "#", "-", "ß", "SS", "Ａ"].choose(rng).unwrap()).collect()
        };
        let mut text = String::new();
        for i in 0..rng.gen_range(3..14) {
            let body = if i > 0 && rng.gen_bool(0.5) { format!("@@@LINK={}{}", word(&mut rng), ["", "#p", "#q"].choose(&mut rng).unwrap()) } else { format!("entry {i}") };
            text += &format!("{}\n{body}\n</>\n", word(&mut rng));
        }
        let node = |rng: &mut StdRng| {
            let mut n = serde_json::json!({ "entry": word(rng) + ["", "", "#p", " # q"].choose(rng).unwrap() });
            let mut field = |name: &str, p: f64, v: serde_json::Value| {
                if rng.gen_bool(p) {
                    n[name] = v;
                }
            };
            field("title", 0.5, "x  y".into());
            field("index", 0.3, 1.into());
            field("anchor", 0.2, "z".into());
            field("expanded", 0.2, true.into());
            n
        };
        let trees: Vec<_> = (0..rng.gen_range(1..3)).map(|t| {
            let children: Vec<_> = (0..20).map(|i| {
                let mut n = node(&mut rng);
                n["slug"] = format!("s{t}-{i}").into();
                n["children"] = (0..rng.gen_range(0..3)).map(|_| node(&mut rng)).collect::<Vec<_>>().into();
                n
            }).collect();
            serde_json::json!({ "title": format!("T{t}"), "children": children })
        }).collect();
        let json = serde_json::json!({ "trees": trees }).to_string();
        let casefold = ["full", "none"].choose(&mut rng).unwrap();
        let strip = ["", "-", "-#"].choose(&mut rng).unwrap();
        write(&dir, &[("s/x.txt", &text), ("s/x.toc.json", &json), ("s/x.meta.json", &format!("{{\"title\":\"X\",\"content\":\"html\",\"casefold\":\"{casefold}\",\"strip_chars\":{:?}}}", strip.chars().map(String::from).collect::<Vec<_>>()))]);
        let s = SourceMeta::read(&dir.join("s/x.meta.json")).unwrap();
        let src = TextSource::open(&[dir.join("s/x.txt")], s.to_header()).unwrap();
        let o = Options { toc: Some(Toc::parse(&json).unwrap()), casefold: s.casefold, strip_chars: s.strip_chars, ..Default::default() };
        assert_eq!(o.casefold == CaseFold::None, *casefold == "none");
        let theirs = convert_source(&src, "x", &ResourcePlan::Keep(vec![]), &dir.join("c"), &o).unwrap();

        let (mut p, rep) = import(&[dir.join("s/x.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap();
        let (ours, report) = built(p.manifest_path(), &dir.join("b"));
        assert_eq!(section(&ours), section(&theirs.odix_path), "round {round}: {text}\n{json}");
        let (t, r) = (theirs.toc.unwrap(), rep.toc.unwrap());
        // Whether an anchor is in its entry is seen only by a check; an index that no entry has is gone.
        assert_eq!((t.trees, t.nodes, &t.not_found, &t.wrong_index), (r.trees, r.nodes, &r.not_found, &r.wrong_index));
        let b = report.toc.unwrap();
        assert_eq!((&b.not_found, &b.anchors_missing), (&t.not_found, &t.anchors_missing));
        found += t.nodes - t.not_found.len();
        lost += t.not_found.len();

        // The same trees again change nothing, and what is written out says the same.
        let revision = p.db().revision().unwrap();
        assert!(!set(&mut p, &json).1 && p.db().revision().unwrap() == revision);
        let out = p.toc().unwrap().unwrap();
        assert!(!p.set_toc(&Toc::parse(&out.to_json().unwrap()).unwrap(), &NoJob).unwrap().1, "round {round}: {}", out.to_json().unwrap());
    }
    assert!(found > 500 && lost > 200, "{found} {lost}");
}

#[test]
fn trees_come_with_an_mdx_as_convert_takes_them() {
    let dir = Dir::new();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/data/Test_Link.mdx");
    std::fs::create_dir(dir.join("s")).unwrap();
    let mdx = dir.join("s/w.mdx");
    std::fs::copy(data, &mdx).unwrap();
    let word = odix_core::Odix::open(&convert(&mdx, &dir.join("c0"), &Options::default()).unwrap().odix_path).unwrap().headword(0).unwrap();
    let ncx = format!("<ncx><docTitle><text>Book</text></docTitle><navMap><navPoint><navLabel><text>One</text></navLabel><content src=\"{word}\"/><navPoint><content src=\"no such word\"/></navPoint></navPoint></navMap></ncx>");
    write(&dir, &[("r/_table_of_content.ncx", &ncx), ("r/a.png", "png")]);
    odix_tools::resources::pack(&[dir.join("r")], &dir.join("s/w.res.zip"), None).unwrap();
    let run = |to: &str| -> (Project, ImportReport, Report) {
        let (p, r) = import(std::slice::from_ref(&mdx), &dir.join(to), &ImportOptions::default(), &NoJob).unwrap();
        let theirs = convert(&mdx, &dir.join(format!("{to}-c")), &Options { toc: toc::find(&mdx), ..Default::default() }).unwrap();
        (p, r, theirs)
    };
    let (p, r, theirs) = run("p1");
    let (odix, _) = built(p.manifest_path(), &dir.join("b1"));
    assert!(section(&odix).is_some() && section(&odix) == section(&theirs.odix_path));
    let t = r.toc.unwrap();
    assert_eq!((t.trees, t.nodes, &t.not_found[..]), (1, 2, &["Book › One › no such word → \"no such word\"".to_owned()][..]));
    assert!(t.found.unwrap().starts_with("_table_of_content.ncx in "));
    assert!(odix_tools::resources::member_names(&dir.join("b1/w.res.zip")).unwrap().contains(&"_table_of_content.ncx".into()), "the file stays");

    // One that can't be read stops neither.
    write(&dir, &[("s/w.toc.json", "[")]);
    let (p, r, theirs) = run("p2");
    assert!(r.warnings.iter().any(|w| w.contains("w.toc.json can't be read")), "{:?}", r.warnings);
    assert!(theirs.toc.unwrap().unreadable.is_some() && section(&theirs.odix_path).is_none());
    assert_eq!((p.toc().unwrap().is_none(), section(&built(p.manifest_path(), &dir.join("b2")).0)), (true, None));
    // But one beside a source text does, as in a build of it.
    write(&dir, &[("s/x.txt", "a\n1\n</>\n"), ("s/x.toc.json", "[")]);
    assert!(import(&[dir.join("s/x.txt")], &dir.join("p3"), &ImportOptions::default(), &NoJob).err().unwrap().to_string().contains("x.toc.json"));
    assert!(!dir.join("p3").exists());
}

#[test]
fn trees_follow_their_entries() {
    let dir = Dir::new();
    let (mut p, [a, b, c]) = example(&dir);
    let json = r#"{"title":"T","slug":"t","children":[{"entry":"bank"},{"title":"$","entry":"bank","index":1,"expanded":true,"children":[{"entry":"shore"},{"entry":"cow","index":1,"anchor":"x"}]},{"entry":"cat","slug":"cat"}]}"#;
    let (r, changed) = set(&mut p, json);
    assert!(changed);
    assert_eq!((r.trees, r.nodes, &r.not_found[..]), (1, 5, &["T › $ › cow → \"cow\"".to_owned()][..]));
    assert_eq!(p.db().toc_counts().unwrap(), (1, 5));
    is(&p, &dir, &[("bank", RIVER, ""), ("$", "money", ""), ("bank", RIVER, "r"), ("cow", "", ""), ("cat", "pet", "")]);
    // The redirect is now the entry and the place it leads to.
    same(&p, &json.replace(r#"{"entry":"shore"}"#, r#"{"entry":"bank","anchor":"r"}"#));

    // Renamed and given another order.
    edit(&mut p, Edit::Rename { uid: c, headword: "Cat".into() });
    edit(&mut p, Edit::Reorder { headword: "bank".into(), order: vec![b, a] });
    is(&p, &dir, &[("bank", RIVER, ""), ("$", "money", ""), ("bank", RIVER, "r"), ("cow", "", ""), ("Cat", "pet", "")]);
    let out = p.toc().unwrap().unwrap();
    assert!(!p.set_toc(&Toc::parse(&out.to_json().unwrap()).unwrap(), &NoJob).unwrap().1);

    // A word is found as soon as something has it; its index counts.
    let [d, e] = ids();
    edit(&mut p, add(d, "cow", "moo"));
    is(&p, &dir, &[("bank", RIVER, ""), ("$", "money", ""), ("bank", RIVER, "r"), ("cow", "moo", "x"), ("Cat", "pet", "")]);
    edit(&mut p, add(e, "cow", "<b id=\"x\">2</b>"));
    is(&p, &dir, &[("bank", RIVER, ""), ("$", "money", ""), ("bank", RIVER, "r"), ("cow", "<b id=\"x\">2</b>", "x"), ("Cat", "pet", "")]);

    // A deleted entry leaves a heading, even when another has its headword, and comes back.
    edit(&mut p, Edit::DeleteEntry { uid: a });
    is(&p, &dir, &[("bank", "", ""), ("$", "money", ""), ("bank", "", ""), ("cow", "<b id=\"x\">2</b>", "x"), ("Cat", "pet", "")]);
    let t = p.toc().unwrap().unwrap();
    assert_eq!((t.incomplete.len(), t.trees[0].children[0].title.as_deref(), &t.trees[0].children[0].target), (2, Some("bank"), &None));
    assert!(p.db_mut().undo().unwrap());
    is(&p, &dir, &[("bank", RIVER, ""), ("$", "money", ""), ("bank", RIVER, "r"), ("cow", "<b id=\"x\">2</b>", "x"), ("Cat", "pet", "")]);

    // Without trees there is no section, and a build is what it was before there were any.
    assert!(p.set_toc(&Toc::default(), &NoJob).unwrap().1);
    assert!(p.toc().unwrap().is_none() && section(&built(p.manifest_path(), &dir.join("b")).0).is_none());
    assert!(!p.set_toc(&Toc::default(), &NoJob).unwrap().1);
}

#[test]
fn trees_are_undone_with_everything_else() {
    let dir = Dir::new();
    let (mut p, [a, _, c]) = example(&dir);
    let state = |p: &Project| -> State { (p.toc().unwrap().map(|t| t.to_json().unwrap()), nodes(p, &dir)) };
    let side = dir.sqlite();
    let rows = || dump(&side, &["toc_node", "entry", "entry_body", "redirect"]);
    let mut states = vec![(state(&p), rows())];
    let [d] = ids();
    let steps: [&dyn Fn(&mut Project); 7] = [
        &|p| drop(set(p, r#"{"title":"T","children":[{"entry":"cat","children":[{"entry":"bank"},{"title":"x"}]}]}"#)),
        &|p| edit(p, add(d, "dog", "bark")),
        &|p| drop(set(p, r#"{"trees":[{"title":"A","children":[{"entry":"dog","children":[{"entry":"cat"},{"entry":"cow"}]}]},{"title":"B","children":[{"entry":"bank"}]}]}"#)),
        &|p| edit(p, Edit::DeleteEntry { uid: a }),
        &|p| edit(p, Edit::Rename { uid: c, headword: "puss".into() }),
        &|p| drop(set(p, r#"{"children":[{"entry":"puss"}]}"#)),
        &|p| assert!(p.set_toc(&Toc::default(), &NoJob).unwrap().1),
    ];
    for s in steps {
        s(&mut p);
        states.push((state(&p), rows()));
    }
    let bare = |r: &[String]| r.iter().filter(|r| !r.starts_with("toc_node")).cloned().collect::<Vec<_>>();
    let is = |p: &Project, want: &(State, Vec<String>)| {
        assert_eq!(state(p), want.0);
        // The rows of nodes may have other numbers, which nothing refers to.
        assert_eq!((bare(&rows()), rows().len()), (bare(&want.1), want.1.len()));
    };
    for _ in 0..2 {
        for want in states.iter().rev().skip(1) {
            assert!(p.undo(false, &NoJob).unwrap());
            is(&p, want);
        }
        // The step that made the entries is still there.
        for want in &states[1..] {
            assert!(p.redo(false, &NoJob).unwrap());
            is(&p, want);
        }
        assert!(!p.redo(false, &NoJob).unwrap());
    }
    // A step that changes only the trees names no entries.
    assert!(p.db().step_entries(false).unwrap().is_empty());
}

/// Every node in order: its depth, its uid and what it says.
type Listed = Vec<(u16, Uuid, ContentsNode)>;

fn listed(p: &Project) -> Listed {
    p.db().contents().unwrap().into_iter().map(|r| (r.depth, r.uid, r.node)).collect()
}

fn heading(title: &str) -> ContentsNode {
    ContentsNode { title: Some(title.into()), ..Default::default() }
}

/// Where the nodes below the one at `i` end.
fn end(all: &Listed, i: usize) -> usize {
    (i + 1..all.len()).find(|&j| all[j].0 <= all[i].0).unwrap_or(all.len())
}

#[test]
fn single_nodes_are_changed_as_in_a_list() {
    let mut rng = StdRng::seed_from_u64(7);
    for round in 0..12 {
        let dir = Dir::new();
        let (mut p, entries) = example(&dir);
        // One of the trees has neighbours that are numbered next to each other, as an older version did it.
        set(&mut p, r#"{"trees":[{"title":"A","children":[{"title":"1"},{"title":"2"},{"title":"3","children":[{"entry":"cat"}]}]},{"title":"B","children":[{"entry":"bank"}]}]}"#);
        if round % 2 == 0 {
            dir.sqlite().execute_batch("UPDATE toc_node SET ord = ord >> 32").unwrap();
        }
        let mut want = listed(&p);
        let (mut states, mut slugs) = (vec![want.clone()], 0);
        for _ in 0..120 {
            let any = |rng: &mut StdRng, want: &Listed| (!want.is_empty()).then(|| rng.gen_range(0..want.len()));
            let content = |rng: &mut StdRng, slugs: &mut i32| {
                let target = match rng.gen_range(0..4) {
                    0 => None,
                    1 => Some(NodeTarget::Word("later".into(), [None, Some(1)][rng.gen_range(0..2)])),
                    _ => Some(NodeTarget::Entry(*entries.choose(rng).unwrap())),
                };
                *slugs += 1;
                ContentsNode { title: (target.is_none() || rng.gen()).then(|| format!("t{slugs}")), anchor: target.as_ref().filter(|_| rng.gen()).map(|_| "r".into()), target, slug: rng.gen_bool(0.3).then(|| format!("s{slugs}")), expanded: rng.gen() }
            };
            // Where a node goes: below `parent`, in front of one of its children or last.
            let place = |rng: &mut StdRng, list: &Listed, parent: Option<usize>| -> (Option<Uuid>, usize) {
                let (from, to, depth) = parent.map_or((0, list.len(), 0), |i| (i + 1, end(list, i), list[i].0 + 1));
                let children: Vec<usize> = (from..to).filter(|&j| list[j].0 == depth).collect();
                match children.choose(rng) {
                    Some(&c) if rng.gen_bool(0.7) => (Some(list[c].1), c),
                    _ => (None, to),
                }
            };
            let e = match (rng.gen_range(0..10), any(&mut rng, &want)) {
                (0, _) | (_, None) => {
                    let uid = Uuid::now_v7();
                    let (before, at) = place(&mut rng, &want, None);
                    want.insert(at, (0, uid, heading("tree")));
                    Edit::AddNode { uid, parent: None, before, node: heading(" tree\n") }
                }
                (1..=4, Some(i)) => {
                    let (uid, node) = (Uuid::now_v7(), content(&mut rng, &mut slugs));
                    let (parent, depth) = (want[i].1, want[i].0 + 1);
                    let (before, at) = place(&mut rng, &want, Some(i));
                    want.insert(at, (depth, uid, node.clone()));
                    Edit::AddNode { uid, parent: Some(parent), before, node }
                }
                (5..=6, Some(i)) => {
                    let node = if want[i].0 == 0 { heading("other") } else { content(&mut rng, &mut slugs) };
                    want[i].2 = node.clone();
                    Edit::SetNode { uid: want[i].1, node }
                }
                (7..=8, Some(i)) => {
                    let (moved, was) = (want[i].1, want[i].0);
                    let gone: Listed = want.splice(i..end(&want, i), []).collect();
                    let parent = if was == 0 { None } else { any(&mut rng, &want) };
                    let (before, at) = place(&mut rng, &want, parent);
                    let (up, depth) = parent.map_or((None, 0), |j| (Some(want[j].1), want[j].0 + 1));
                    want.splice(at..at, gone.into_iter().map(|(d, u, n)| (d - was + depth, u, n)));
                    Edit::MoveNode { uid: moved, parent: up, before }
                }
                (_, Some(i)) => {
                    let uid = want[i].1;
                    want.splice(i..end(&want, i), []);
                    Edit::DeleteNode { uid }
                }
            };
            let changed = p.db_mut().apply("edit", std::slice::from_ref(&e)).unwrap();
            assert_eq!(listed(&p), want, "round {round}: {e:?}");
            assert_eq!(changed, states.last() != Some(&want), "round {round}: {e:?}");
            if changed {
                assert!(p.db().step_entries(false).unwrap().is_empty() && !p.db().step_contents(false).unwrap().is_empty());
                states.push(want.clone());
            }
        }
        // Each was one step.
        for want in states.iter().rev().skip(1) {
            assert!(p.undo(false, &NoJob).unwrap());
            assert_eq!(listed(&p), *want);
        }
        for want in &states[1..] {
            assert!(p.redo(false, &NoJob).unwrap());
            assert_eq!(listed(&p), *want);
        }
        // A build has all of it but trees without nodes.
        let want = states.last().unwrap();
        let full = |i: usize| want[i].0 > 0 || end(want, i) > i + 1;
        let titles: Vec<String> = (0..want.len()).filter(|&i| want[i].0 > 0 && full(i)).map(|i| match &want[i].2 {
            ContentsNode { title: Some(t), .. } => t.clone(),
            ContentsNode { target: Some(NodeTarget::Entry(u)), .. } => p.db().entry(*u).unwrap().unwrap().headword,
            _ => "later".into(),
        }).collect();
        assert_eq!(nodes(&p, &dir).into_iter().map(|n| n.0).collect::<Vec<_>>(), titles);
    }
}

#[test]
fn nodes_that_cannot_be_are_refused() {
    let dir = Dir::new();
    let (mut p, [a, ..]) = example(&dir);
    let [t, g, n, x, other] = ids();
    let word = |w: &str| ContentsNode { target: Some(NodeTarget::Word(w.into(), None)), ..Default::default() };
    let entry = ContentsNode { target: Some(NodeTarget::Entry(a)), anchor: Some("r".into()), ..Default::default() };
    let add = |uid, parent, node: &ContentsNode| Edit::AddNode { uid, parent, before: None, node: node.clone() };
    let slug = |s: &str| ContentsNode { slug: Some(s.into()), ..heading("s") };
    p.db_mut().apply("tree", &[add(t, None, &heading("T")), add(g, Some(t), &slug("g")), add(n, Some(g), &entry), add(other, None, &heading("U"))]).unwrap();
    let before = listed(&p);
    let mut no = |e: Edit, why: &str| {
        let e = p.db_mut().apply("no", &[e]).unwrap_err();
        assert!(e.to_string().contains(why), "{e}");
        assert_eq!(listed(&p), before);
    };
    no(add(x, None, &entry), "a contents tree itself can't");
    no(Edit::SetNode { uid: t, node: word("cat") }, "a contents tree itself can't");
    no(add(x, Some(t), &ContentsNode::default()), "needs a title or an entry");
    no(add(x, Some(t), &heading(" \n ")), "needs a title or an entry");
    no(add(x, Some(t), &word(" ")), "is empty");
    no(add(x, Some(t), &word("a\nb")), "control character");
    no(add(x, Some(t), &ContentsNode { anchor: Some("r".into()), ..heading("x") }), "an anchor needs an entry");
    no(add(x, Some(t), &ContentsNode { anchor: Some(" r".into()), ..word("cat") }), "anchor");
    no(add(x, Some(t), &slug("a b")), "can't be a slug");
    no(add(x, Some(t), &slug("g")), "another contents node has the slug \"g\"");
    no(Edit::SetNode { uid: n, node: slug("g") }, "another contents node has the slug");
    no(add(x, Some(t), &ContentsNode { target: Some(NodeTarget::Entry(x)), ..Default::default() }), &x.to_string());
    no(add(g, Some(t), &heading("x")), "there already is a contents node");
    no(add(x, Some(x), &heading("x")), "below itself");
    no(Edit::AddNode { uid: x, parent: Some(t), before: Some(n), node: heading("x") }, &n.to_string());
    no(Edit::MoveNode { uid: g, parent: Some(n), before: None }, "below itself");
    no(Edit::MoveNode { uid: g, parent: Some(g), before: None }, "below itself");
    no(Edit::MoveNode { uid: g, parent: None, before: None }, "and a node no tree");
    no(Edit::MoveNode { uid: t, parent: Some(other), before: None }, "can't become a node");
    no(Edit::DeleteNode { uid: x }, &x.to_string());

    // 32 levels are the most, also for a node that has some below it.
    let mut up = n;
    for _ in 3..=32 {
        let uid = Uuid::now_v7();
        edit(&mut p, add(uid, Some(up), &heading("deep")));
        up = uid;
    }
    let err = |p: &mut Project, e: Edit| p.db_mut().apply("no", &[e]).unwrap_err().to_string();
    assert!(err(&mut p, add(x, Some(up), &heading("x"))).contains("32 levels"));
    edit(&mut p, add(x, Some(t), &heading("x")));
    assert!(err(&mut p, Edit::MoveNode { uid: g, parent: Some(x), before: None }).contains("32 levels"));
    edit(&mut p, Edit::MoveNode { uid: n, parent: Some(x), before: None });
    nodes(&p, &dir);

    // A node keeps an entry that was deleted until it gets another one, and its slug while it is changed.
    edit(&mut p, Edit::DeleteEntry { uid: a });
    let row = p.db().contents().unwrap().into_iter().find(|r| r.uid == n).unwrap();
    assert_eq!((row.headword.as_deref(), row.deleted, &row.node), (Some("bank"), true, &entry));
    edit(&mut p, Edit::SetNode { uid: n, node: ContentsNode { title: Some("River".into()), slug: Some("n".into()), ..entry.clone() } });
    assert!(err(&mut p, Edit::SetNode { uid: g, node: entry.clone() }).contains(&a.to_string()));
    edit(&mut p, Edit::SetNode { uid: n, node: ContentsNode { slug: Some("n".into()), ..word("cat") } });
    assert_eq!(p.db().node_of_slug("n").unwrap().unwrap(), (n, ContentsNode { slug: Some("n".into()), ..word("cat") }));
    assert!(p.db().node_of_slug("N").unwrap().is_none());
    // A tree that has nothing in it is kept, but not built or exported.
    assert_eq!(p.toc().unwrap().unwrap().incomplete, ["U: a tree without nodes, which was left out"]);
    drop(p);
    let mut p = dir.open(Mode::Read).unwrap();
    assert!(matches!(p.db_mut().apply("no", &[Edit::DeleteNode { uid: t }]), Err(Error::ReadOnly)));
}

#[test]
fn cancelling_leaves_the_trees_as_they_were() {
    let dir = Dir::new();
    let (mut p, _) = example(&dir);
    let tree = |n: usize| Toc::parse(&serde_json::json!({ "children": vec![serde_json::json!({ "entry": "bank", "children": [{ "entry": "cat" }] }); n] }).to_string()).unwrap();
    p.set_toc(&tree(3), &NoJob).unwrap();
    let side = dir.sqlite();
    let every = |p: &mut Project, f: &dyn Fn(&mut Project, &CancelAt) -> odix_project::Result<()>| {
        let before = dump(&side, TABLES);
        for n in 0.. {
            match f(p, &CancelAt::new(n)) {
                Ok(()) => {
                    assert!(n > 5 && dump(&side, TABLES) != before);
                    return;
                }
                Err(Error::Cancelled(_)) => assert_eq!(dump(&side, TABLES), before, "check {n}"),
                Err(e) => panic!("check {n}: {e}"),
            }
        }
    };
    every(&mut p, &|p, job| p.set_toc(&tree(4), job).map(|_| ()));
    every(&mut p, &|p, job| p.undo(false, job).map(|_| ()));
    every(&mut p, &|p, job| p.redo(false, job).map(|_| ()));
    drop(p);
    let mut p = dir.open(Mode::Read).unwrap();
    assert!(matches!(p.set_toc(&tree(1), &NoJob), Err(Error::ReadOnly)));
}

#[test]
fn a_check_finds_nodes_and_links_that_lead_nowhere() {
    let dir = Dir::new();
    let (mut p, [_, b, _]) = example(&dir);
    let [d] = ids();
    edit(&mut p, add(d, "see", "<a href=\"toc://t\"><a href='toc://gone'><a href=\"TOC://gone/\"><a href=\"toc://T\"><a href=\"toc://{{headword}}\">toc://text"));
    write(&dir.join("p"), &[("templates/entry_footer.html", "<a href=\"toc://foot\">")]);
    set(&mut p, r#"{"title":"T","children":[{"title":"G","slug":"t","children":[{"entry":"cow"},{"entry":"bank","index":1}]},{"title":"R","entry":"bank","anchor":"r"},{"title":"Q","entry":"bank","anchor":"q"}]}"#);
    edit(&mut p, Edit::DeleteEntry { uid: b });
    let found = check_with(p.manifest_path(), &CheckOptions { anchors: true }, &NoJob).unwrap();
    assert_eq!(found.contents_nowhere, ["T › G › cow → \"cow\"", "T › G › bank"]);
    let link = |word: &str, links, first: &str| DeadLink { word: word.into(), links, first: first.into() };
    assert_eq!(found.contents_links, [link("T", 1, "see"), link("foot", 1, "templates/entry_footer.html"), link("gone", 2, "see")]);
    assert_eq!((&found.contents_anchors[..], found.missing_anchors.len(), found.dead_links.len()), (&["T › Q → bank#q".to_owned()][..], 0, 0));
    assert_eq!(found.problems(), 5);
    // The anchors are only looked for when that is asked.
    assert!(check(p.manifest_path(), &NoJob).unwrap().contents_anchors.is_empty());
    // Without trees every such link is one.
    p.set_toc(&Toc::default(), &NoJob).unwrap();
    let found = check(p.manifest_path(), &NoJob).unwrap();
    assert_eq!((found.contents_nowhere.len(), found.contents_links.len()), (0, 4));
}

#[test]
fn a_newer_source_leaves_the_trees_alone() {
    let dir = Dir::new();
    write(&dir, &[("x.txt", "cat\n1\n</>\ndog\n2\n</>\n"), ("n/x.txt", "cat\n3\n</>\n"), ("n/x.toc.json", r#"{"children":[{"entry":"cat"}]}"#)]);
    let (mut p, r) = import(&[dir.join("x.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap();
    assert!(r.toc.is_none());
    let c = compare(&p, &[dir.join("n/x.txt")], Relation::Newer(None), &NoJob).unwrap();
    assert!(c.warnings.iter().any(|w| w.contains("contents trees")), "{:?}", c.warnings);
    p.update(&c, false, &NoJob).unwrap();
    assert!(p.toc().unwrap().is_none());
    set(&mut p, r#"{"children":[{"entry":"dog"}]}"#);
    let c = compare(&p, &[dir.join("n/x.txt")], Relation::Newer(None), &NoJob).unwrap();
    assert!(c.warnings.iter().all(|w| !w.contains("contents trees")), "{:?}", c.warnings);
    drop(c);
    // A snapshot has them too.
    let s = snapshot::take(p.manifest_path(), true).unwrap().unwrap();
    p.set_toc(&Toc::default(), &NoJob).unwrap();
    p.restore(&s.name, &NoJob).unwrap();
    same(&p, r#"{"children":[{"entry":"dog"}]}"#);
}

#[test]
fn a_database_of_format_4() {
    let dir = Dir::new();
    drop(example(&dir));
    let bare = |sql: Option<String>| sql.map(|s| s.lines().flat_map(|l| l.split("--").next()).collect::<String>().split_whitespace().collect::<String>());
    let schema = |c: &rusqlite::Connection| -> BTreeMap<String, Option<String>> { c.prepare("SELECT name, sql FROM sqlite_schema").unwrap().query_map([], |r| Ok((r.get(0)?, bare(r.get(1)?)))).unwrap().map(Result::unwrap).collect() };
    let new = schema(&dir.sqlite());
    dir.sqlite().execute_batch("DROP TABLE toc_node; PRAGMA user_version = 4;").unwrap();
    // It is read, checked and built as it is.
    let p = dir.open(Mode::Read).unwrap();
    assert_eq!((p.toc().unwrap().is_none(), p.db().toc_counts().unwrap(), nodes(&p, &dir).len()), (true, (0, 0), 0));
    assert_eq!(check(p.manifest_path(), &NoJob).unwrap().problems(), 0);
    drop(p);
    let mut p = dir.open(Mode::Write).unwrap();
    assert!(snapshot::list(&dir.join("p")).unwrap()[0].kept);
    assert_eq!(schema(&dir.sqlite()), new);
    // The redirect still has its anchor, and trees can be set.
    set(&mut p, r#"{"children":[{"entry":"shore"}]}"#);
    is(&p, &dir, &[("bank", RIVER, "r")]);
}

#[test]
fn damaged_trees_are_refused() {
    let dir = Dir::new();
    let (mut p, _) = example(&dir);
    set(&mut p, r#"{"children":[{"title":"a","children":[{"title":"b"}]}]}"#);
    drop(p);
    let good = files(&dir.join("p/data"))["project.db"].clone();
    let refused = |sql: &str| {
        dir.sqlite().execute_batch(sql).unwrap();
        let p = dir.open(Mode::Read).unwrap();
        let (a, b) = (p.toc().unwrap_err(), build(p.manifest_path(), &BuildOptions { out: Some(dir.join("x")), ..Default::default() }, &NoJob).err().unwrap());
        assert_eq!((a.code(), b.code()), ("corrupt", "corrupt"), "{sql}");
        drop(p);
        ["project.db-wal", "project.db-shm"].iter().for_each(|f| drop(std::fs::remove_file(dir.join("p/data").join(f))));
        std::fs::write(dir.join("p/data/project.db"), &good).unwrap();
    };
    refused("UPDATE toc_node SET parent = (SELECT uid FROM toc_node WHERE title = 'b') WHERE title = 'a'");
    let mut deep = String::new();
    for i in 0..40 {
        deep += &format!("INSERT INTO toc_node (uid, parent, ord) SELECT CAST(zeroblob(15) || x'{:02x}' AS BLOB), (SELECT uid FROM toc_node ORDER BY id DESC LIMIT 1), 0;", i + 1);
    }
    refused(&deep);
}

/// The files of `examples/cli/ContentsTrees`, as its README tells them.
#[test]
fn the_examples_work() {
    let dir = Dir::new();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/cli/ContentsTrees");
    let file = |name: &str| Toc::read(&examples.join(name)).unwrap();
    let garden = examples.join("01-contents-file/garden.txt");
    let (mut p, r) = import(std::slice::from_ref(&garden), &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap();
    let r = r.toc.unwrap();
    assert_eq!((r.trees, r.nodes, r.remarks().iter().filter(|(_, l)| !l.is_empty()).count()), (2, 19, 0));
    let problems = |p: &Project| check(p.manifest_path(), &NoJob).unwrap().problems();
    assert_eq!(problems(&p), 0);
    let first = nodes(&p, &dir);
    let of = |title: &str| first.iter().find(|n| n.0 == title).unwrap();
    assert!(of("The bed of a pond").1.contains("pond") && of("Picking beans").2 == "pick" && of("Herbs").1.is_empty());

    // The same trees again change nothing; those with mistakes are taken, and each is reported.
    let (_, changed) = p.set_toc(&file("01-contents-file/garden.toc.json"), &NoJob).unwrap();
    assert!(!changed);
    let (r, _) = p.set_toc(&file("01-contents-file/mistakes.toc.json"), &NoJob).unwrap();
    assert_eq!((r.nodes, r.not_found.len(), r.wrong_index.len(), r.unknown_fields.len()), (4, 1, 1, 1));
    assert_eq!(check_with(p.manifest_path(), &CheckOptions { anchors: true }, &NoJob).unwrap().contents_anchors.len(), 1);
    let (r, _) = p.set_toc(&file("01-contents-file/garden.ncx"), &NoJob).unwrap();
    assert_eq!((r.trees, r.nodes, r.not_found.len()), (1, 3, 0));
    p.set_toc(&file("03-project/seasons.toc.json"), &NoJob).unwrap();
    assert_eq!(problems(&p), 3);

    // A merge: one entry has another text, one is gone.
    let o = Options { toc: Some(file("01-contents-file/garden.toc.json")), ..Options::default() };
    let b = convert_source(&TextSource::open(&[garden], BTreeMap::new()).unwrap(), "garden", &ResourcePlan::Keep(vec![]), &dir.join("m"), &o).unwrap();
    let m = merge(&b.odix_path, &[examples.join("02-merge/patch.txt")], &MergeOptions::default(), &mut |w| panic!("{w}")).unwrap();
    assert_eq!((m.replaced, m.added, m.deleted, m.build.unwrap().toc.unwrap().not_found.len()), (1, 1, 1, 1));
}
