//! Changing many entries at once: `bulk.rs`.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use odix_core::CaseFold;
use odix_project::bulk::{find_headwords, find_texts, links_to, Found, Links, Renamed, Replacer};
use odix_project::import::{import, ImportOptions};
use odix_project::{Edit, EntryStatus, Mode, Project, Target, Uuid};
use odix_tools::job::NoJob;
use rand::{rngs::StdRng, Rng, SeedableRng};

mod common;
use common::{add, dump, redirect, write, CancelAt, Dir};

const TABLES: &[&str] = &["entry", "entry_body", "redirect", "entry_origin"];

fn project(dir: &Path, records: &[(&str, &str)]) -> Project {
    let text: String = records.iter().map(|(k, t)| format!("{k}\n{}\n</>\n", t.strip_prefix('@').map_or(t.to_string(), |l| format!("@@@LINK={l}")))).collect();
    write(dir, &[("s.txt", &text)]);
    import(&[dir.join("s.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap().0
}

fn uid(p: &Project, word: &str) -> Uuid {
    p.db().entries_of(word).unwrap()[0].uid
}

fn text(p: &Project, word: &str) -> String {
    p.db().text(uid(p, word)).unwrap().unwrap()
}

fn replacer(find: &str, with: &str, regex: bool) -> Replacer {
    Replacer::new(find, with, regex, false).unwrap()
}

fn redirects(p: &Project) -> Vec<String> {
    let mut out = Vec::new();
    p.db().for_each_redirect(&mut |r| {
        out.push(match r.target {
            Target::Headword(h) => format!("{} → {h}", r.key),
            Target::Entry(u) => format!("{} → [{}]", r.key, p.db().entry(u)?.unwrap().headword),
        });
        Ok(())
    }).unwrap();
    out
}

fn side(dir: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.join("p/data/project.db")).unwrap()
}

#[test]
fn replacements() {
    let r = |find, with, text| replacer(find, with, true).apply(text);
    let is = |s: &str, n| Some((s.to_owned(), n));
    // Literally, whatever it has in it.
    assert_eq!(replacer("a.b$", "$1\\n", false).apply("a.b$ A.B$ axb"), is("$1\\n $1\\n axb", 2));
    assert_eq!(Replacer::new("ab", "x", false, true).unwrap().apply("ab AB"), is("x AB", 1));
    assert_eq!(r("(a)(b)?", "[$1|$2|$0]", "ab a"), is("[a|b|ab] [a||a]", 2));
    // A digit after the number, which the regex crate would take for another group's name.
    assert_eq!(r("(a)", "$1a$10${1}0$$1", "a"), is("aaa0a0$1", 1));
    assert_eq!(r("(?P<x>a)", "${x}-$", "a"), is("a-$", 1));
    assert_eq!(r("a", r"\n\t\\\$1\d\", "a"), is("\n\t\\$1\\d\\", 1));
    assert_eq!(r("^b", "x", "a\r\nb\nb"), is("a\r\nx\nx", 2));
    assert_eq!(r("a$", "x", "a\r\na"), is("x\r\nx", 2));
    assert_eq!(r("é", "ü", "É1é"), is("ü1ü", 2));
    assert_eq!(r("a", "a", "a"), None, "nothing changes");
    assert_eq!(r("z", "a", "a"), None);
    for (find, with, why) in [("", "x", "nothing to look for"), ("(", "", "unclosed group"), ("a", "$1", "no group 1"), ("(a)", "${b}", "no group \"b\""), ("(a)", "$7", "no group 7")] {
        assert!(Replacer::new(find, with, true, false).err().unwrap().to_string().contains(why), "{find} {with}");
    }
}

#[test]
fn texts_are_found_and_replaced() {
    let dir = Dir::new();
    let mut p = project(&dir, &[("cat", "red red"), ("ant", "<a href=\"x.png\">Red</a>"), ("bee", "blue"), ("dog", "red")]);
    let r = replacer("red", "green", false);
    let (found, _) = find_texts(&p, &r, None, &NoJob).unwrap();
    let list = |f: &[Found]| f.iter().map(|f| (f.headword.clone(), f.times)).collect::<Vec<_>>();
    assert_eq!(list(&found), [("ant".into(), 1), ("cat".into(), 2), ("dog".into(), 1)]);
    let only: HashSet<Uuid> = [uid(&p, "dog"), uid(&p, "bee")].into();
    assert_eq!(list(&find_texts(&p, &r, Some(&only), &NoJob).unwrap().0), [("dog".into(), 1)]);

    let (before, revision) = (dump(&side(&dir), TABLES), p.db().revision().unwrap());
    assert_eq!(p.replace("Replace", &r, &found[..2], &NoJob).unwrap(), (2, 3));
    assert_eq!([text(&p, "ant"), text(&p, "cat"), text(&p, "dog")], ["<a href=\"res://x.png\">green</a>", "green green", "red"]);
    assert_eq!((p.db().revision().unwrap(), p.db().undo_label().unwrap().as_deref()), (revision + 1, Some("Replace")));
    // What was found is no longer there.
    let e = p.replace("Replace", &r, &found, &NoJob).unwrap_err();
    assert_eq!((e.code(), text(&p, "dog").as_str()), ("outdated", "red"), "{e}");
    let after = dump(&side(&dir), TABLES);
    p.db_mut().undo().unwrap();
    assert_eq!(dump(&side(&dir), TABLES), before);
    p.db_mut().redo().unwrap();
    assert_eq!(dump(&side(&dir), TABLES), after);
    let revision = p.db().revision().unwrap();
    p.replace("Replace", &r, &[], &NoJob).unwrap();
    assert_eq!((p.db().revision().unwrap(), p.db().undo_label().unwrap().as_deref()), (revision, Some("Replace")), "nothing, and no step");
    assert_eq!(find_texts(&p, &r, None, &NoJob).unwrap().0.len(), 1);

    let p = Project::open(&dir.join("p/s.odixproj"), Mode::Read).unwrap();
    assert_eq!(find_texts(&p, &r, None, &NoJob).unwrap().0.len(), 1, "without writing");
}

#[test]
fn a_headword_is_renamed_with_what_leads_to_it() {
    let dir = Dir::new();
    let mut p = project(&dir, &[
        ("ant", "I am <a href=\"entry://ant\">me</a>"),
        ("bee", "<a href=\"entry://Ant\">1</a> <A HREF='bword://ANT#legs'>2</a> <a href=\"entry://ant/\">3</a> <a href=\"entry://%61nt\">4</a> <a href=\" entry://ant \">5</a>"),
        ("cat", "<a href=\"entry://ants\">no</a> entry://ant <a href=\"http://ant\">no</a> <a href=\"ant\">no</a> <a data-href=\"entry://ant\">yes</a>"),
        ("dog", "nothing"), ("emmet", "@ant"), ("Black Ant", "@ANT"), ("pismire", "@emmet"),
    ]);
    // Importing writes `entry://` for this one.
    let (ant, bee) = (uid(&p, "ant"), uid(&p, "bee"));
    let bword = Edit::SetText { uid: bee, text: text(&p, "bee").replacen("'entry", "'bword", 1) };
    p.db_mut().apply("one", &[redirect(Uuid::now_v7(), "worker", Target::Entry(ant)), bword]).unwrap();
    write(&dir, &[("p/templates/body_footer.html", "<a href=\"entry://ant\">x</a>")]);
    let l = links_to(&p, "ANT", &NoJob).unwrap();
    assert_eq!((l.links, l.linking, l.redirects, l.entries, l.is_redirect), (7, 3, 2, 1, false));
    assert_eq!((l.first, l.templates), (vec!["ant".into(), "bee".into(), "cat".into()], vec!["body_footer".into()]));

    let before = dump(&side(&dir), TABLES);
    let done = p.rename("Rename", &[(ant, "black ant & co".into())], Links::Follow, &NoJob).unwrap();
    assert_eq!(done, Renamed { entries: 1, links: 7, linking: 3, redirects: 2, redirects_dropped: 0, shared: 0, templates: vec!["body_footer".into()] });
    assert_eq!(text(&p, "black ant & co"), "I am <a href=\"entry://black ant &amp; co\">me</a>");
    assert_eq!(text(&p, "bee"), "<a href=\"entry://black ant &amp; co\">1</a> <A HREF='bword://black ant &amp; co#legs'>2</a> <a href=\"entry://black ant &amp; co/\">3</a> <a href=\"entry://black%20ant%20%26%20co\">4</a> <a href=\"entry://black ant &amp; co\">5</a>");
    assert_eq!(text(&p, "cat"), "<a href=\"entry://ants\">no</a> entry://ant <a href=\"http://ant\">no</a> <a href=\"res://ant\">no</a> <a data-href=\"entry://black ant &amp; co\">yes</a>");
    assert_eq!(redirects(&p), ["emmet → black ant & co", "Black Ant → black ant & co", "pismire → emmet", "worker → [black ant & co]"]);
    let l = links_to(&p, "Black Ant & Co", &NoJob).unwrap();
    assert_eq!((l.links, l.redirects), (7, 2), "the new links are found again");
    let after = dump(&side(&dir), TABLES);
    p.db_mut().undo().unwrap();
    assert_eq!(dump(&side(&dir), TABLES), before);
    p.db_mut().redo().unwrap();
    assert_eq!(dump(&side(&dir), TABLES), after);

    // To what was only another name for it: the redirect would lead to itself.
    let done = p.rename("Rename", &[(ant, "Emmet".into())], Links::Follow, &NoJob).unwrap();
    assert_eq!((done.redirects, done.redirects_dropped), (1, 1));
    assert_eq!(redirects(&p), ["Black Ant → Emmet", "pismire → emmet", "worker → [Emmet]"]);

    // Only the spelling: links find it as before, and nothing else changes.
    let done = p.rename("Rename", &[(ant, "EMMET".into())], Links::Follow, &NoJob).unwrap();
    assert_eq!(done, Renamed { entries: 1, ..Default::default() });
    let done = p.rename("Rename", &[(ant, "gone".into())], Links::Keep, &NoJob).unwrap();
    assert_eq!(done, Renamed { entries: 1, ..Default::default() });
    // The links follow later.
    let done = p.relink("Links", "emmet", "gone", &NoJob).unwrap();
    assert_eq!((done.entries, done.links, done.redirects, links_to(&p, "gone", &NoJob).unwrap().links), (0, 7, 2, 7));
    assert_eq!(p.relink("Links", "a", " ", &NoJob).unwrap_err().code(), "invalid");
    assert_eq!(p.rename("Rename", &[(ant, " ".into())], Links::Follow, &NoJob).unwrap_err().code(), "invalid");
}

#[test]
fn fragments_and_special_characters() {
    let dir = Dir::new();
    let mut p = project(&dir, &[
        ("C", "c"), ("C#", "sharp"), ("R&D", "x"), ("50%", "half"),
        ("links", "<a href=\"entry://C#\">1</a><a href=\"entry://C%23\">2</a><a href=\"entry://C#top\">3</a><a href=\"entry://R&amp;D\">4</a><a href=\"entry://R&D#a&amp;b\">5</a><a href=\"entry://50%25\">6</a><a href=\"entry://50%\">7</a>"),
    ]);
    let mut go = |old: &str, new: &str| {
        let u = uid(&p, old);
        let done = p.rename("Rename", &[(u, new.into())], Links::Follow, &NoJob).unwrap();
        (done.links, text(&p, "links"))
    };
    let (n, t) = go("C", "D");
    assert_eq!((n, t.starts_with("<a href=\"entry://C#\">1</a><a href=\"entry://C%23\">2</a><a href=\"entry://D#top\">3</a>")), (1, true), "C# is another entry: {t}");
    let (n, t) = go("C#", "F#");
    assert_eq!((n, t.starts_with("<a href=\"entry://F%23\">1</a><a href=\"entry://F%23\">2</a>")), (2, true), "{t}");
    let (n, t) = go("R&D", "\"R\" <D>");
    assert_eq!((n, t.contains("<a href=\"entry://&quot;R&quot; &lt;D&gt;\">4</a><a href=\"entry://&quot;R&quot; &lt;D&gt;#a&amp;b\">5</a>")), (2, true), "{t}");
    let (n, t) = go("50%", "é 100%");
    assert_eq!((n, t.ends_with("<a href=\"entry://%C3%A9%20100%25\">6</a><a href=\"entry://é 100%25\">7</a>")), (2, true), "{t}");
}

#[test]
fn links_in_markdown() {
    let dir = Dir::new();
    let mut p = dir.project();
    let mut m = p.manifest().clone();
    m.dictionary.content = odix_core::ContentType::Markdown;
    p.save_manifest(m, &NoJob).unwrap();
    let ant = Uuid::now_v7();
    p.db_mut().apply("a", &[add(ant, "ant (red)", ""), add(Uuid::now_v7(), "x", "[a](entry://ant%20(red)) [b](<entry://ant (red)> \"t\") <bword://ant%20%28red%29>\n[c]: entry://ant%20(red)\n<a href=\"entry://ant (red)\">d</a> [e](entry://ant)")]).unwrap();
    assert_eq!(p.rename("r", &[(ant, "a (b".into())], Links::Follow, &NoJob).unwrap().links, 5);
    assert_eq!(text(&p, "x"), "[a](entry://a%20%28b) [b](<entry://a%20%28b> \"t\") <bword://a%20%28b>\n[c]: entry://a%20%28b\n<a href=\"entry://a (b\">d</a> [e](entry://ant)");
}

#[test]
fn many_headwords_and_shared_ones() {
    let dir = Dir::new();
    let mut p = project(&dir, &[("ant_1", "<a href=\"entry://bee_1\">b</a>"), ("bee_1", "<a href=\"entry://ant_1\">a</a>"), ("bee_1", "other"), ("cat_1", "<a href=\"entry://cat_1\">c</a> <a href=\"entry://dog_1\">d</a>"), ("dog_1", "d"), ("_1", "x"), ("CAT_1", "@dog_1")]);
    let r = replacer("_1$", "", true);
    let (found, unfit) = find_headwords(&p, &r, None).unwrap();
    assert_eq!((found.iter().map(|f| f.new.as_str()).collect::<Vec<_>>(), unfit), (vec!["ant", "bee", "bee", "cat", "dog"], 1));
    // One of the bees stays, and there is a redirect called cat_1: their links stay too.
    let renames: Vec<_> = found.iter().enumerate().filter(|f| f.0 != 1).map(|(_, f)| (f.uid, f.new.clone())).collect();
    let done = p.rename("r", &renames, Links::FollowIfFree, &NoJob).unwrap();
    assert_eq!(done, Renamed { entries: 4, links: 2, linking: 2, redirects: 1, shared: 2, ..Default::default() });
    assert_eq!([text(&p, "ant"), text(&p, "bee_1"), text(&p, "cat")], ["<a href=\"entry://bee_1\">b</a>", "<a href=\"entry://ant\">a</a>", "<a href=\"entry://cat_1\">c</a> <a href=\"entry://dog\">d</a>"]);
    assert_eq!(redirects(&p), ["CAT_1 → dog"]);

    // Entries that take each other's names: what a link meant decides, not who has the name now.
    let (a, d) = (uid(&p, "ant"), uid(&p, "dog"));
    let done = p.rename("r", &[(a, "dog".into()), (d, "ant".into())], Links::FollowIfFree, &NoJob).unwrap();
    assert_eq!((done.links, done.shared, done.redirects), (2, 0, 1));
    assert_eq!([text(&p, "bee_1"), text(&p, "cat")], ["<a href=\"entry://dog\">a</a>", "<a href=\"entry://cat_1\">c</a> <a href=\"entry://ant\">d</a>"]);
    // Another spelling of the same key still answers to it.
    p.db_mut().apply("a", &[add(Uuid::now_v7(), "ANT", "")]).unwrap();
    let last = uid(&p, "ANT");
    let done = p.rename("r", &[(d, "x".into()), (last, "Ant".into())], Links::FollowIfFree, &NoJob).unwrap();
    assert_eq!((done.entries, done.links, done.shared), (2, 0, 1));
}

fn decoded(s: &str) -> String {
    let mut parts = s.split('%');
    let mut out = parts.next().unwrap().as_bytes().to_vec();
    for p in parts {
        match p.get(..2).and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(b) => (out.push(b), out.extend(p[2..].bytes())).1,
            None => (out.push(b'%'), out.extend(p.bytes())).1,
        }
    }
    String::from_utf8(out).unwrap()
}

/// Whatever is renamed, a link that led to renamed entries leads to them afterwards, and all others
/// are as they were.
#[test]
fn links_lead_to_the_same_entries() {
    let words = ["ant", "Ant", "bee", "bee x", "cat", "ca#t", "ca", "é%", "R&D", "ox"];
    let re = regex::Regex::new("id=\"([^\"]+)\" href=\"[a-z]+://([^\"]*)\"").unwrap();
    for seed in 0..40 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let mut records = Vec::new();
        for i in 0..14 {
            let links: String = (0..4).map(|n| {
                let w = words[rng.gen_range(0..words.len())].replace('%', "%25").replace('#', "%23").replace('&', "&amp;");
                format!("<a id=\"{i}.{n}\" href=\"{}://{}{w}{}\">x</a>", ["entry", "bword"][rng.gen_range(0..2)], ["", " "][0], ["", "#f", "/"][rng.gen_range(0..3)])
            }).collect();
            records.push((words[rng.gen_range(0..words.len())], links));
        }
        let mut p = project(&dir, &records.iter().map(|(w, t)| (*w, t.as_str())).collect::<Vec<_>>());
        // For each link the entries it leads to, found without any of the code under test.
        let leads = |p: &Project| {
            let (mut by_key, mut out) = (BTreeMap::<String, HashSet<Uuid>>::new(), BTreeMap::new());
            let mut texts = Vec::new();
            p.db().for_each_entry(&mut |e| {
                by_key.entry(e.headword.to_lowercase()).or_default().insert(e.uid);
                texts.push(p.db().text(e.uid)?.unwrap());
                Ok(())
            }).unwrap();
            for t in &texts {
                for c in re.captures_iter(t) {
                    let word = |s: &str| by_key.get(&decoded(&s.replace("&amp;", "&")).to_lowercase()).cloned();
                    let plain = c[2].split('#').next().unwrap().trim_end_matches('/');
                    let to = word(&c[2]).or_else(|| word(plain)).or_else(|| word(plain.split("%23").next().unwrap()));
                    out.insert(c[1].to_owned(), (c[0].to_owned(), to.unwrap_or_default()));
                }
            }
            out
        };
        let before = leads(&p);
        let mut all = Vec::new();
        p.db().for_each_entry(&mut |e| { all.push((e.uid, e.headword)); Ok(()) }).unwrap();
        // Every entry of some headwords.
        let gone: Vec<&str> = ["ant", "cat", "ca", "é%"].into_iter().filter(|_| rng.gen_bool(0.6)).collect();
        let renames: Vec<_> = all.iter().filter(|e| gone.contains(&&*e.1.to_lowercase())).map(|e| (e.0, format!("new {}%&# {}", e.1.to_lowercase(), seed))).collect();
        let who: HashSet<Uuid> = renames.iter().map(|r| r.0).collect();
        let (dumped, mode) = (dump(&side(&dir), TABLES), [Links::Follow, Links::FollowIfFree][seed as usize % 2]);
        let done = p.rename("r", &renames, mode, &NoJob).unwrap();
        let after = leads(&p);
        let mut changed = 0;
        assert_eq!(before.len(), 14 * 4);
        for (id, (link, to)) in &before {
            assert_eq!(after[id].1, *to, "seed {seed}: {link} became {}", after[id].0);
            if to.is_empty() || !to.is_subset(&who) {
                assert_eq!(after[id].0, *link, "seed {seed}");
            } else {
                changed += 1;
            }
        }
        assert_eq!((done.entries, done.links, done.shared), (renames.len(), changed, 0), "seed {seed}");
        p.db_mut().undo().unwrap();
        assert_eq!(dump(&side(&dir), TABLES), dumped);
    }
}

#[test]
fn cancelled_or_refused_nothing_changes() {
    let dir = Dir::new();
    let mut p = project(&dir, &[("ant", "1 <a href=\"entry://ant\">a</a>"), ("bee", "2 <a href=\"entry://ant\">a</a> b"), ("cat", "@ant")]);
    let (before, r) = (dump(&side(&dir), TABLES), replacer("a", "b", false));
    let (ids, found) = ([uid(&p, "ant"), uid(&p, "bee")], find_texts(&p, &r, None, &NoJob).unwrap().0);
    let status: Vec<Edit> = ids.iter().map(|&uid| Edit::SetStatus { uid, status: EntryStatus::Done }).collect();
    type Try<'a> = Box<dyn FnMut(&mut Project, &CancelAt) -> bool + 'a>;
    let mut jobs: Vec<(&str, Try)> = vec![
        ("rename", Box::new(|p, j| p.rename("r", &[(ids[0], "x".into())], Links::Follow, j).is_err_and(|e| e.code() == "cancelled"))),
        ("replace", Box::new(|p, j| p.replace("r", &r, &found, j).is_err_and(|e| e.code() == "cancelled"))),
        ("status", Box::new(|p, j| p.db_mut().apply_with("s", &status, j).is_err_and(|e| e.code() == "cancelled"))),
        ("look", Box::new(|p, j| links_to(p, "ant", j).is_err_and(|e| e.code() == "cancelled"))),
    ];
    for (name, job) in &mut jobs {
        let mut checks = 0;
        while job(&mut p, &CancelAt::new(checks)) {
            assert_eq!(dump(&side(&dir), TABLES), before, "{name}");
            checks += 1;
        }
        assert!(checks > 0, "{name}");
        while p.db_mut().undo().unwrap() {}
        assert_eq!(dump(&side(&dir), TABLES), before, "{name}");
    }
    assert_eq!(p.rename("r", &[(ids[0], "x".into()), (Uuid::now_v7(), "y".into())], Links::Follow, &NoJob).unwrap_err().code(), "not-found");
    assert_eq!(text(&p, "ant"), "1 <a href=\"entry://ant\">a</a>");
    let mut p = { drop(p); Project::open(&dir.join("p/s.odixproj"), Mode::Read).unwrap() };
    assert_eq!(p.rename("r", &[(ids[0], "x".into())], Links::Follow, &NoJob).unwrap_err().code(), "read-only");
}

#[test]
fn by_the_projects_key_rules() {
    let dir = Dir::new();
    let mut p = project(&dir, &[("Ant", "a"), ("ant", "b"), ("x", "<a href=\"entry://Ant\">1</a><a href=\"entry://ant\">2</a><a href=\"entry://A-nt\">3</a>")]);
    let mut m = p.manifest().clone();
    (m.dictionary.casefold, m.dictionary.strip_chars) = (CaseFold::None, "-".into());
    p.save_manifest(m, &NoJob).unwrap();
    assert_eq!(links_to(&p, "Ant", &NoJob).unwrap().links, 2);
    let u = uid(&p, "Ant");
    p.rename("r", &[(u, "Bee".into())], Links::FollowIfFree, &NoJob).unwrap();
    assert_eq!(text(&p, "x"), "<a href=\"entry://Bee\">1</a><a href=\"entry://ant\">2</a><a href=\"entry://Bee\">3</a>");
}
