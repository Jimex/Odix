//! What `project check` finds.

use odix_core::{CaseFold, ContentType};
use odix_project::check::{check, Check, DeadLink, MissingMedia};
use odix_project::manifest::{Resource, ResourceKind};
use odix_project::{Document, Edit, Error, Target};
use odix_tools::job::NoJob;

mod common;
use common::{add, files, ids, redirect, write, CancelAt, Dir};

#[test]
fn a_check_finds_what_an_author_must_repair() {
    let dir = Dir::new();
    let mut p = dir.project();
    let run = || check(&dir.join("p/example.odixproj"), &NoJob).unwrap();
    let [a, b, c, r1, r2, r3, r4, r5, r6] = ids();
    let edits = [
        add(a, "one", "<img src=\"i/A b.png\"><a href='sound://s.mp3?x'><a href=\"entry://two\"><a href=\"http://x.example/\"><a href=\"#n\">"),
        add(b, "two", "<img src=\"gone.png\"><img src=\"./gone.png\"><img src=\"i/a b.png\"><a href=\"../out.png\">"),
        add(c, "del", ""),
        redirect(r1, "ones", Target::Headword("ONE".into())),
        redirect(r2, "chain", Target::Headword("ones".into())),
        redirect(r3, "lost", Target::Headword("nowhere".into())),
        redirect(r4, "x", Target::Headword("y".into())),
        redirect(r5, "y", Target::Headword("x".into())),
        redirect(r6, "to del", Target::Entry(c)),
    ];
    p.db_mut().apply("add", &edits).unwrap();
    write(&dir.join("p"), &[("resources/i/A b.png", ""), ("templates/page_head.html", "<link href=\"s.css\">")]);
    odix_tools::resources::pack(&[{
        write(&dir, &[("m/s.mp3", "")]);
        dir.join("m")
    }], &dir.join("p/m.zip"), None)
    .unwrap();
    let mut m = p.manifest().clone();
    m.resources.push(Resource::new(ResourceKind::Zip, "m.zip"));
    p.save_manifest(m.clone(), &NoJob).unwrap();
    p.db_mut().apply("delete", &[Edit::DeleteEntry { uid: c }]).unwrap();

    let before = files(&dir);
    let found = run();
    let media = |path: &str, links, first: &str| MissingMedia { path: path.into(), links, first: first.into() };
    assert_eq!((found.entries, found.redirects), (2, 6));
    assert_eq!(found.nowhere, ["lost → nowhere", "to del → a deleted entry"]);
    assert_eq!(found.circles, ["x → y", "y → x"]);
    assert_eq!(found.missing_media, [media("gone.png", 2, "two"), media("i/a b.png", 1, "two"), media("res://../out.png", 1, "two"), media("s.css", 1, "templates/page_head.html")]);
    assert_eq!((found.without_key, found.stale, found.problems()), ((0, 0), false, 8));
    assert_eq!(files(&dir).keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>());

    // Plain text has no links; a hand edit makes the keys stale; a source that isn't there.
    drop(p);
    std::fs::remove_dir_all(dir.join("p/resources")).unwrap();
    std::fs::remove_file(dir.join("p/m.zip")).unwrap();
    (m.dictionary.content, m.dictionary.casefold) = (ContentType::Text, CaseFold::None);
    write(&dir.join("p"), &[("example.odixproj", &m.to_text())]);
    let c = dir.sqlite();
    c.execute_batch("UPDATE entry SET headword = ' ' WHERE headword = 'two'; UPDATE redirect SET key = 'a' || char(10) WHERE key = 'x'").unwrap();
    drop(c);
    let found = run();
    assert_eq!((found.missing_media.len(), &found.missing_sources[..], found.stale, found.without_key), (0, &["m.zip".to_owned()][..], true, (1, 0)));
    assert_eq!(found.nowhere, ["ones → ONE", "chain → ones", "lost → nowhere", "a\n → y", "y → x", "to del → a deleted entry"], "case matters now");
    assert_eq!(found.control_characters, ["a\n"]);
    assert!(matches!(check(&dir.join("p/example.odixproj"), &CancelAt::new(3)), Err(Error::Cancelled(_))));
    assert_eq!(Check::default().problems(), 0);
}

#[test]
fn links_to_words_nobody_has_are_counted_but_are_no_problem() {
    let dir = Dir::new();
    let mut p = dir.project();
    let [a, b, r1, r2] = ids();
    let html = "<a href=\"entry://Two#x\"><a href='bword://ones'><a href=\"entry://#here\"><a href=\"entry://\"><a href=\"entry://C%23#top\"><a href=\"entry://gone#a\"><a href='entry://gone/'><a href=\"entry://R&amp;D\">";
    let edits = [add(a, "one", html), add(b, "two", "<a href=\"entry://lost\"><a href=\"ENTRY://a%20b\">entry://not a link"), redirect(r1, "ones", Target::Headword("one".into())), redirect(r2, "lost", Target::Headword("nowhere".into()))];
    p.db_mut().apply("add", &edits).unwrap();
    write(&dir.join("p"), &[("templates/entry_header.html", "<a href=\"entry://{{headword}}\"><a href=\"entry://gone\">")]);
    let run = || check(&dir.join("p/example.odixproj"), &NoJob).unwrap();
    let dead = |word: &str, links, first: &str| DeadLink { word: word.into(), links, first: first.into() };
    let found = run();
    assert_eq!(found.dead_links, [dead("C#", 1, "one"), dead("R&D", 1, "one"), dead("a b", 1, "two"), dead("gone", 3, "templates/entry_header.html"), dead("lost", 1, "two")]);
    assert_eq!(found.problems(), 1, "only the redirect");

    let [c, d, e] = ids();
    p.db_mut().apply("add", &[add(c, "c#", ""), add(d, "r&d", ""), add(e, "Gone", "")]).unwrap();
    assert_eq!(run().dead_links, [dead("a b", 1, "two"), dead("lost", 1, "two")]);

    // Markdown has links of its own; plain text has none.
    let mut m = p.manifest().clone();
    p.db_mut().apply("change", &[Edit::SetText { uid: b, text: "[x](entry://new) <entry://two> [y]: entry://y <a href=\"entry://z\">".into() }]).unwrap();
    m.dictionary.content = ContentType::Markdown;
    p.save_manifest(m.clone(), &NoJob).unwrap();
    assert_eq!(run().dead_links, [dead("new", 1, "two"), dead("y", 1, "two"), dead("z", 1, "two")]);
    m.dictionary.content = ContentType::Text;
    p.save_manifest(m, &NoJob).unwrap();
    assert_eq!(run().dead_links, []);
}
