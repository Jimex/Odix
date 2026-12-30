//! The kinds of record a source gives, and storing prepared records elsewhere before building.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use odix_core::{Odix, Templates};
use odix_tools::convert::{convert_source, prepare, source_casefold, Link, MdxSource, Options, Record, Report, ResourcePlan, Source};
use odix_tools::export::SourceMeta;
use odix_tools::job::NoJob;
use odix_tools::merge::{entry_hash, merge, read_changes, MergeOptions};
use odix_tools::odix_source::OdixSource;
use odix_tools::resources::{sum, sums, ZipPacker};

type Header<'a> = &'a [(&'a str, &'a str)];

/// Records held in memory, with MDict header attributes.
struct Records(Vec<(String, Record)>, BTreeMap<String, String>);

impl Records {
    fn new(header: Header, v: Vec<(&str, Record)>) -> Records {
        Records(v.into_iter().map(|(k, r)| (k.to_owned(), r)).collect(), header.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }
}

impl Source for Records {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.0[i].0
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.1
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> anyhow::Result<()>) -> anyhow::Result<()> {
        self.0.iter().enumerate().try_for_each(|(i, (_, r))| f(i, r.clone()))
    }
    fn file_name(&self) -> String {
        "records".into()
    }
}

fn options() -> Options {
    let mut o = Options { uuid: Some([7; 16]), created: Some("2026-01-01T00:00:00Z".into()), ..Default::default() };
    o.settings.level = 1;
    o
}

fn given(footer: &str) -> Options {
    Options { given_templates: Some(Templates { entry_footer: footer.into(), ..Default::default() }), ..options() }
}

fn build(src: &dyn Source, name: &str, dir: &Path, o: &Options) -> Odix {
    let r = convert_source(src, name, &ResourcePlan::Keep(vec![]), dir, o).unwrap();
    let v = r.verify.as_ref().unwrap();
    assert_eq!((v.lookup_failures, v.headword_mismatches, v.body_mismatches, v.redirect_failures), (0, 0, 0, 0), "{v:?}");
    Odix::open(&r.odix_path).unwrap()
}

fn raw(o: &Odix, id: u32) -> String {
    String::from_utf8(o.entry_raw(id).unwrap()).unwrap()
}

const UNTIDY: &str = "@@@LINK=x <img src=\"a.png\"> \r\n";

#[test]
fn finished_text_is_stored_as_it_is() {
    let dir = tempdir::Dir::new();
    let src = |r: fn(String) -> Record| Records::new(&[], vec![("a", r(UNTIDY.into())), ("b", r("b".into()))]);
    let o = build(&src(Record::Finished), "finished", dir.path(), &given("</div>"));
    assert_eq!(raw(&o, 0), UNTIDY);
    let o = build(&src(Record::Body), "body", dir.path(), &given("</div>"));
    assert_eq!(raw(&o, 0), "@@@LINK=x <img src=\"res://a.png\">");

    // Templates are never taken out of it.
    let e = convert_source(&src(Record::Finished), "x", &ResourcePlan::Keep(vec![]), dir.path(), &options()).unwrap_err();
    assert!(format!("{e:#}").contains("its templates must be given"), "{e:#}");
    let o = build(&src(Record::Finished), "off", dir.path(), &Options { templates: false, ..options() });
    assert_eq!(raw(&o, 0), UNTIDY);
}

#[test]
fn a_redirect_leads_to_every_entry_of_a_headword() {
    let dir = tempdir::Dir::new();
    let text = |s: &str| Record::Body(s.into());
    let src = Records::new(&[], vec![("bank", text("river")), ("bank", text("money")), ("pear", text("fruit")), ("banks", Record::Redirect("bank".into())), ("bancs", Record::Redirect("banks".into())), ("lost", Record::Redirect("nowhere".into()))]);
    let r = convert_source(&src, "x", &ResourcePlan::Keep(vec![]), dir.path(), &options()).unwrap();
    assert_eq!(r.dangling_redirects, ["lost → nowhere"]);
    let o = Odix::open(&r.odix_path).unwrap();
    for (word, n) in [("banks", 2), ("bancs", 2), ("lost", 0)] {
        assert_eq!(o.lookup(word).unwrap().len(), n, "{word}");
    }
}

/// Entries whose text ends in a space before the shared footer, as `prepare` leaves them.
#[test]
fn merge_leaves_untouched_entries_alone() {
    let dir = tempdir::Dir::new();
    let text = |s: &str| Record::Finished(s.into());
    let src = Records::new(&[], vec![("a", text("<div>one ")), ("b", text("<div>two ")), ("c", text("@@@LINK=a ")), ("d", text("<div>four "))]);
    let old = build(&src, "x", dir.path(), &given("</div>"));
    let hashes: Vec<String> = (0..4).map(|id| entry_hash(&old, id).unwrap()).collect();
    let path = dir.path().join("x.odix");
    drop(old);
    let patch = dir.path().join("p.jsonl");
    // The second change is of an entry the first merge didn't touch: its hash must still fit.
    for change in [r#"{"op":"replace","headword":"b","html":"new"}"#.to_owned(), format!(r#"{{"op":"replace","headword":"d","html":"new","base_hash":"{}"}}"#, hashes[3])] {
        std::fs::write(&patch, change).unwrap();
        let r = merge(&path, std::slice::from_ref(&patch), &MergeOptions::default(), &mut |_| {}).unwrap();
        assert_eq!((r.replaced, r.conflicts.len()), (1, 0), "{:?}", r.conflicts);
    }
    let new = Odix::open(&path).unwrap();
    assert_eq!((0..4).map(|id| raw(&new, id)).collect::<Vec<_>>(), ["<div>one ", "new", "@@@LINK=a ", "new"]);
    assert_eq!([entry_hash(&new, 0).unwrap(), entry_hash(&new, 2).unwrap()], [hashes[0].clone(), hashes[2].clone()]);
}

/// Prepared records kept somewhere else and built later with the templates found: what a project does.
fn through_prepare(src: &dyn Source, dir: &Path) {
    let o = Options { casefold: source_casefold(src.header()), ..options() };
    let direct = build(src, "x", dir, &o);
    let spill = dir.join("bodies.tmp");
    let p = prepare(src, &o, &spill, &mut Report::default(), &NoJob).unwrap();
    let mut v = Vec::new();
    for (i, link) in p.links.iter().enumerate() {
        let r = match link {
            Some(Link::Headword(k)) => Record::Redirect(k.clone()),
            Some(Link::Record(n)) => Record::Alias(*n),
            None => {
                let mut b = Vec::new();
                p.read_body(i, &mut b).unwrap();
                Record::Finished(String::from_utf8(b).unwrap())
            }
        };
        v.push((src.key(i).to_owned(), r));
    }
    assert_eq!(p.entries().len(), direct.entry_count() as usize);
    let templates = p.templates.clone();
    drop(p);
    assert!(!spill.exists(), "the temporary file is deleted with the result");

    std::fs::create_dir_all(dir.join("later")).unwrap();
    let o = Options { given_templates: Some(templates), source_note: direct.meta.source.clone(), ..o };
    let later = build(&Records(v, SourceMeta::from_odix(&direct, false).to_header()), "x", &dir.join("later"), &o);
    let mut meta = serde_json::to_value(&later.meta).unwrap();
    assert_eq!(meta["source"].as_object_mut().unwrap().remove("templates").unwrap(), "given");
    assert_eq!(meta, serde_json::to_value(&direct.meta).unwrap());
    let (a, b) = (std::fs::read(dir.join("x.odix")).unwrap(), std::fs::read(dir.join("later/x.odix")).unwrap());
    assert_eq!(direct.sections.len(), later.sections.len());
    for (s, t) in direct.sections.iter().zip(&later.sections) {
        let part = |f: &[u8], at: u64, len: u64| f[at as usize..(at + len) as usize].to_vec();
        assert_eq!(s.kind, t.kind);
        assert!(&s.kind == b"META" || part(&a, s.offset, s.length) == part(&b, t.offset, t.length), "section {:?} differs", s.kind);
    }
}

#[test]
fn building_from_prepared_records_gives_the_same_dictionary() {
    let dir = tempdir::Dir::new();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let mut mdx: Vec<PathBuf> = std::fs::read_dir(data).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mdx")).collect();
    mdx.sort();
    for (n, p) in mdx.iter().enumerate() {
        through_prepare(&MdxSource::open(p).unwrap(), &dir.path().join(n.to_string()));
    }
    let text = |s: &str| Record::MDict(s.into());
    let made_up: [(&str, Header, [&str; 3]); 4] = [
        ("html", &[("Title", "T"), ("KeyCaseSensitive", "Yes")], ["<link href=\"s.css\"><div><img src='1.png'>one </div> \r\n", "<link href=\"s.css\"><div>two </div>", "<link href=\"s.css\"><div>three </div>"]),
        ("compact", &[("Compact", "Yes"), ("StyleSheet", "1\r\n<b>\r\n</b>\r\n2\r\n<img src=\"i.png\">\r\n\r\n")], ["`1`one`2`x", "`1`two ", "`2`three"]),
        ("markdown", &[("Format", "Markdown")], ["**one**  \n\n", "two \n", "three"]),
        ("text", &[("Format", "Text")], ["a < b \n", "two ", "three"]),
    ];
    for (name, header, [a, b, c]) in made_up {
        through_prepare(&Records::new(header, vec![("Word", text(a)), ("word", text(b)), ("word", text(c)), ("Words", text("@@@LINK=word")), ("other", Record::Alias(2)), ("lost", text("@@@LINK=nowhere"))]), &dir.path().join(name));
    }
}

/// An `.odix` file gives its entries as they are stored, and its redirects by where they end.
#[test]
fn an_odix_file_as_a_source() {
    let dir = tempdir::Dir::new();
    let text = |t: &str| Record::MDict(t.into());
    let src = Records::new(&[("Title", "Made up")], vec![("a", text("<p>one</p>")), ("b", text("<p>two</p>")), ("b", text("<p>three</p>")), ("c", text("@@@LINK=b")), ("d", text("@@@LINK=c")), ("e", Record::Alias(2))]);
    convert_source(&src, "x", &ResourcePlan::Keep(Vec::new()), dir.path(), &Options::default()).unwrap();
    let s = OdixSource::open(&dir.path().join("x.odix")).unwrap();
    assert_eq!((s.pages, s.single, s.header()["Title"].as_str(), s.file_name().as_str()), (0, 1, "Made up", "x.odix"));
    let t = s.odix.templates().unwrap();
    let mut got = Vec::new();
    s.for_each_record(&mut |i, r| {
        got.push(match r {
            Record::Finished(x) => format!("{} = {}{x}{}", s.key(i), t.entry_header, t.entry_footer),
            Record::Redirect(to) => format!("{} → {to}", s.key(i)),
            _ => panic!("{}", s.key(i)),
        });
        Ok(())
    }).unwrap();
    assert_eq!(got, ["a = <p>one</p>", "b = <p>two</p>", "b = <p>three</p>", "c → b", "d → b", "e → b"]);
}

#[test]
fn patches_and_checksums() {
    let dir = tempdir::Dir::new();
    let p = |n: &str| dir.path().join(n);
    std::fs::write(p("e.json"), "// a comment\n\n{\"op\": \"unlink\", \"key\": \"a\"}\n").unwrap();
    assert_eq!(read_changes(&p("e.json")).unwrap().len(), 1);
    std::fs::write(p("app.json"), "{\n\"format\": \"dicttango-entry-edits\",\n\"edits\": []}").unwrap();
    assert!(read_changes(&p("app.json")).unwrap_err().to_string().contains("ODIX patch"));

    // A ZIP and a folder give the same sums.
    let files = [("a.css", "p{}"), ("img/b.png", "picture"), ("no.txt", "x")];
    let mut z = ZipPacker::create(&p("x.zip")).unwrap();
    std::fs::create_dir_all(p("f/img")).unwrap();
    for (n, t) in files {
        z.add(n, t.as_bytes()).unwrap();
        std::fs::write(p("f").join(n), t).unwrap();
    }
    z.finish(None).unwrap();
    let want = files[..2].iter().map(|(n, t)| (n.to_string(), sum(t.as_bytes()))).collect::<std::collections::HashMap<_, _>>();
    for from in ["x.zip", "f"] {
        let mut m = odix_tools::job::Meter::new(&NoJob, odix_tools::job::Phase::Resources, None).unwrap();
        assert_eq!(sums(&p(from), &|n| n != "no.txt", &mut m).unwrap(), want, "{from}");
    }
}

mod tempdir {
    use std::path::{Path, PathBuf};

    /// A folder under the system temp folder, deleted on drop.
    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Dir {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("odix-records-{}-{n}", std::process::id()));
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

fn mdict(s: &str) -> Record {
    Record::MDict(s.into())
}

/// `test` has two places, and `c#` is a headword whose `#` starts no anchor.
fn with_anchors() -> Records {
    Records::new(&[], vec![
        ("test", mdict("<p id=\"one\">1</p><p id=\"two\">2</p>")),
        ("c#", mdict("a language")),
        ("first", mdict("@@@LINK=test#one")),
        ("second", mdict("@@@LINK=TEST#two")),
        ("plain", mdict("@@@LINK=test")),
        ("sharp", mdict("@@@LINK=C#")),
        ("chain", mdict("@@@LINK=second")),
        ("bent", mdict("@@@LINK=second#one")),
        ("gone", mdict("@@@LINK=test#three")),
        ("lost", mdict("@@@LINK=nowhere#one")),
    ])
}

fn anchor(o: &Odix, word: &str) -> Option<String> {
    let hits = o.lookup(word).unwrap();
    assert!(!hits.is_empty(), "{word}");
    o.anchor(word, hits[0].entry_id).unwrap()
}

fn all_anchors(o: &Odix) -> Vec<(String, String, String)> {
    let mut v: Vec<_> = o.redirects().unwrap().into_iter().filter_map(|(k, id, a)| Some((k, o.headword(id).unwrap(), a?))).collect();
    v.sort();
    v
}

#[test]
fn redirects_lead_to_a_place() {
    let dir = tempdir::Dir::new();
    let r = convert_source(&with_anchors(), "x", &ResourcePlan::Keep(vec![]), dir.path(), &options()).unwrap();
    let v = r.verify.as_ref().unwrap();
    assert_eq!((v.lookup_failures, v.redirect_failures), (0, 0), "{v:?}");
    assert_eq!(r.dangling_redirects, ["lost → nowhere#one"]);
    assert_eq!(r.anchors_missing.len(), 1, "{:?}", r.anchors_missing);
    assert!(r.anchors_missing[0].starts_with("gone"), "{:?}", r.anchors_missing);
    let o = Odix::open(&r.odix_path).unwrap();
    let some = |s: &str| Some(s.to_owned());
    for (word, a) in [("first", some("one")), ("FIRST", some("one")), ("second", some("two")), ("plain", None), ("sharp", None), ("chain", some("two")), ("bent", some("one")), ("gone", some("three")), ("test", None), ("Test", None), ("c#", None)] {
        assert_eq!(anchor(&o, word), a, "{word}");
    }
    assert_eq!(o.lookup("lost").unwrap().len(), 0);
    assert_eq!((o.anchor_count(), all_anchors(&o).len()), (5, 5));
}

/// Without anchors the file has no trace of the feature.
#[test]
fn anchors_can_be_left_out() {
    let dir = tempdir::Dir::new();
    let ignore = Options { link_anchors: false, ..options() };
    let r = convert_source(&with_anchors(), "x", &ResourcePlan::Keep(vec![]), &dir.path().join("a"), &ignore).unwrap();
    assert_eq!((r.anchors, r.anchors_missing.len()), (0, 0));
    assert!(r.anchors_ignored >= 4, "{}", r.anchors_ignored);
    let o = Odix::open(&r.odix_path).unwrap();
    assert_eq!((anchor(&o, "first"), o.anchor_count()), (None, 0));
    assert!(o.sections.iter().all(|s| s.name() != "ANCH"));
    // The same bytes as from a source that never had them.
    let mut plain = with_anchors();
    for (_, r) in &mut plain.0 {
        if let Record::MDict(t) = r {
            if let Some(l) = t.strip_prefix("@@@LINK=").filter(|l| *l != "C#") {
                *t = format!("@@@LINK={}", l.split('#').next().unwrap());
            }
        }
    }
    let q = convert_source(&plain, "x", &ResourcePlan::Keep(vec![]), &dir.path().join("b"), &options()).unwrap();
    assert_eq!(std::fs::read(&r.odix_path).unwrap(), std::fs::read(&q.odix_path).unwrap());
}

/// Keys that only differ in case share a normalized key, but each has its own place.
#[test]
fn spellings_and_homographs_have_their_own_anchors() {
    let dir = tempdir::Dir::new();
    let src = Records::new(&[], vec![
        ("run", mdict("<b id='a'>1</b>")),
        ("run", mdict("<b id='b'>2</b>")),
        ("RUNS", mdict("@@@LINK=run#a")),
        ("runs", mdict("@@@LINK=run#b")),
        ("Run", mdict("@@@LINK=run#b")),
        ("late", Record::Anchored(Link::Record(1), "b".into())),
    ]);
    let o = build(&src, "x", dir.path(), &options());
    assert_eq!((anchor(&o, "RUNS").as_deref(), anchor(&o, "runs").as_deref()), (Some("a"), Some("b")));
    assert_eq!(anchor(&o, "run"), None, "the headword itself");
    let hits = o.lookup("late").unwrap();
    assert_eq!((hits.len(), o.headword(hits[0].entry_id).unwrap().as_str(), anchor(&o, "late").as_deref()), (1, "run", Some("b")));
}

/// `export` writes the anchors, and a build of the text and a merge keep them.
#[test]
fn anchors_survive_export_and_merge() {
    let dir = tempdir::Dir::new();
    let mut src = with_anchors();
    src.0.retain(|(k, _)| k != "lost");
    let o = build(&src, "x", dir.path(), &options());
    let before = all_anchors(&o);
    let txt = dir.path().join("t/x.txt");
    std::fs::create_dir_all(txt.parent().unwrap()).unwrap();
    let e = odix_tools::export::export_text(&o, &txt, &Default::default()).unwrap();
    assert_eq!((e.anchors, e.anchors_lost.len()), (5, 0));
    assert!(std::fs::read_to_string(&txt).unwrap().contains("first\r\n@@@LINK=test#one\r\n"));
    let s = SourceMeta::read(&dir.path().join("t/x.meta.json")).unwrap();
    let text = odix_tools::source_text::TextSource::open(std::slice::from_ref(&txt), s.to_header()).unwrap();
    let again = build(&text, "x", &dir.path().join("t"), &options());
    assert_eq!(all_anchors(&again), before);
    // An ODIX file as a source gives them too.
    let whole = build(&OdixSource::open(&dir.path().join("x.odix")).unwrap(), "y", dir.path(), &given(""));
    assert_eq!(all_anchors(&whole), before);
    drop((o, again, whole));

    let (path, patch) = (dir.path().join("x.odix"), dir.path().join("p.jsonl"));
    std::fs::write(&patch, concat!(
        r#"{"op":"redirect","key":"new","target":"test","anchor":"two"}"#, "\n",
        r#"{"op":"redirect","key":"plain","target":"test","anchor":"one"}"#, "\n",
        r#"{"op":"replace","headword":"c#","html":"changed"}"#, "\n")).unwrap();
    merge(&path, std::slice::from_ref(&patch), &MergeOptions::default(), &mut |_| {}).unwrap();
    let m = Odix::open(&path).unwrap();
    let mut after = before.clone();
    after.extend([("new", "two"), ("plain", "one")].map(|(k, a)| (k.to_owned(), "test".to_owned(), a.to_owned())));
    after.sort();
    assert_eq!(all_anchors(&m), after);
    drop(m);
    // A patch of source text may use `#` as a source does.
    let text = dir.path().join("p.txt");
    std::fs::write(&text, "first\n@@@LINK=test#two\n</>\n").unwrap();
    merge(&path, std::slice::from_ref(&text), &MergeOptions::default(), &mut |_| {}).unwrap();
    assert_eq!(anchor(&Odix::open(&path).unwrap(), "first").as_deref(), Some("two"));
    std::fs::write(&patch, r#"{"op":"redirect","key":"bad","target":"test","anchor":"a\nb"}"#).unwrap();
    assert!(merge(&path, std::slice::from_ref(&patch), &MergeOptions::default(), &mut |_| {}).is_err());
}
