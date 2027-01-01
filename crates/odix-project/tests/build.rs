//! Building projects: the same result as `convert`, snapshots of a project in use, and publishing.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use odix_core::{CaseFold, ContentType, Odix};
use odix_project::build::{build, current, BuildOptions, Built, Generation};
use odix_project::import::{import, ImportOptions};
use odix_project::{Edit, Error, Manifest, Mode, Project, Target, Uuid};
use odix_tools::convert::{convert_source, source_casefold, MdxSource, Options, ResourcePlan, Source};
use odix_tools::export::SourceMeta;
use odix_tools::job::{Job, NoJob};
use odix_tools::merge::{entry_hash, merge, MergeOptions};
use odix_tools::source_text::TextSource;

mod common;
use common::{add, files, ids, redirect, write, CancelAt, Dir};

const NAME: &str = "example.odixproj";

fn try_build(dir: &Path, name: &str, profile: &str, job: &dyn Job) -> odix_project::Result<Built> {
    build(&dir.join("p").join(name), &BuildOptions { profile: Some(profile.into()), out: None, check: false, ..Default::default() }, job)
}

fn draft(dir: &Path) -> Generation {
    try_build(dir, NAME, "draft", &NoJob).unwrap().generation
}

fn bytes(g: &Generation) -> (Vec<u8>, Option<Vec<u8>>) {
    (std::fs::read(&g.odix).unwrap(), g.zip.as_ref().map(|z| std::fs::read(z).unwrap()))
}

fn raw(o: &Odix, word: &str) -> Vec<String> {
    o.lookup(word).unwrap().iter().map(|h| String::from_utf8(o.entry_raw(h.entry_id).unwrap()).unwrap()).collect()
}

/// Imports and builds `sources`, and compares with what `convert_source` makes of them. Only
/// META `source.templates` may differ, and with it the header's checksums and later offsets.
fn same_as_convert(dir: &Path, sources: &[PathBuf], src: &dyn Source, expand_compact: bool, mut o: Options) {
    let (p, _) = import(sources, &dir.join("p"), &ImportOptions { expand_compact, ..Default::default() }, &NoJob).unwrap();
    let m = p.manifest().clone();
    let path = p.manifest_path().to_owned();
    // The writer stays open.
    let ours = build(&path, &BuildOptions { profile: Some("release".into()), out: None, check: false, ..Default::default() }, &NoJob).unwrap();
    assert!(ours.report.verify.is_some());
    o.uuid = Some(*m.dictionary.uuid.as_bytes());
    o.created = Some(m.dictionary.created.clone());
    o.expand_compact = expand_compact;
    let stem = sources[0].file_stem().unwrap().to_string_lossy();
    let theirs = convert_source(src, &stem, &ResourcePlan::BesideMdx(sources[0].clone()), &dir.join("c"), &o).unwrap();

    let what = format!("{} (expand {expand_compact})", sources[0].display());
    assert_eq!(ours.report.dangling_redirects, theirs.dangling_redirects, "{what}");
    let (x, y) = (Odix::open(&ours.generation.odix).unwrap(), Odix::open(&theirs.odix_path).unwrap());
    let mut meta = serde_json::to_value(&x.meta).unwrap();
    let mut wanted = serde_json::to_value(&y.meta).unwrap();
    assert_eq!(meta["source"].as_object_mut().unwrap().remove("templates").unwrap(), "given", "{what}");
    assert_eq!(wanted["source"].as_object_mut().unwrap().remove("templates").is_some(), o.given_templates.is_some(), "{what}");
    assert_eq!(meta, wanted, "{what}");
    assert_eq!((x.uuid(), x.sections.len(), x.header.entry_count, x.header.key_count, x.header.flags), (y.uuid(), y.sections.len(), y.header.entry_count, y.header.key_count, y.header.flags));
    let (a, b) = (std::fs::read(&ours.generation.odix).unwrap(), std::fs::read(&theirs.odix_path).unwrap());
    for (s, t) in x.sections.iter().zip(&y.sections) {
        let part = |f: &[u8], at: u64, len: u64| f[at as usize..(at + len) as usize].to_vec();
        assert_eq!((s.kind, s.flags), (t.kind, t.flags));
        assert!(&s.kind == b"META" || part(&a, s.offset, s.length) == part(&b, t.offset, t.length), "{what}: section {} differs", s.name());
    }
    assert_eq!(ours.generation.zip.map(|z| std::fs::read(z).unwrap()), theirs.zip_path.map(|z| std::fs::read(z).unwrap()), "{what}: the media");
}

#[test]
fn an_imported_mdx_builds_as_convert_makes_it() {
    let dir = Dir::new();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/data");
    let mut mdx: Vec<PathBuf> = std::fs::read_dir(data).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mdx")).collect();
    mdx.sort();
    assert_eq!(mdx.len(), 7);
    for (n, p) in mdx.iter().enumerate() {
        let src = MdxSource::open(p).unwrap();
        let o = Options { casefold: source_casefold(src.header()), ..Default::default() };
        same_as_convert(&dir.join(n.to_string()), std::slice::from_ref(p), &src, false, o);
    }
}

#[test]
fn imported_json_builds_as_convert_makes_it() {
    let dir = Dir::new();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/json");
    for templates in [true, false] {
        let d = dir.join(templates.to_string());
        let text = std::fs::read_to_string(data.join("words.txt")).unwrap();
        // The order of fields, the characters of numbers and escapes have to stay.
        write(&d, &[("s/w.txt", &format!("{text}\nodd\n{{ \"z\": 1.10, \"a\" : [1e400, -0, \"\\u00e9 \\/\"],\n\n \"note\":\"<x-y a=1 b='2'>n</x-y>\" }}\n</>\n"))]);
        std::fs::copy(data.join("words.meta.json"), d.join("s/w.meta.json")).unwrap();
        for folder in if templates { &["views", "templates"][..] } else { &["views"] } {
            std::fs::create_dir(d.join(format!("s/w.{folder}"))).unwrap();
            for f in std::fs::read_dir(data.join(format!("words.{folder}"))).unwrap() {
                let f = f.unwrap();
                std::fs::copy(f.path(), d.join(format!("s/w.{folder}")).join(f.file_name())).unwrap();
            }
        }
        let s = SourceMeta::read(&d.join("s/w.meta.json")).unwrap();
        let sources = [d.join("s/w.txt")];
        let src = TextSource::open(&sources, s.to_header()).unwrap();
        let views = odix_tools::views::read_dir(&d.join("s/w.views")).unwrap();
        let given_templates = if templates { Some(odix_tools::templates::read_dir(&d.join("s/w.templates")).unwrap()) } else { None };
        let o = Options { casefold: s.casefold, strip_chars: s.strip_chars, custom: s.custom, json: Some((s.json.unwrap(), views)), given_templates, ..Default::default() };
        same_as_convert(&d, &sources, &src, false, o);
    }
}

#[test]
fn imported_source_text_builds_as_convert_makes_it() {
    let dir = Dir::new();
    let made_up = [
        ("html", r#""content": "html", "casefold": "none", "strip_chars": ["-", " "], "custom": {"z": 1, "a": {}}"#, ["<link href=\"s.css\"><div><img src='1.png'>one </div> ", "<link href=\"s.css\"><div>two </div>", "<link href=\"s.css\"><div>three\r\n</div>"]),
        ("compact", r#""content": "html-compact", "casefold": "full", "compact_styles": {"1": ["<b>", "</b>"], "2": ["<img src=\"i.png\">", ""], "10": ["<i>", "</i>"]}"#, ["`1`one`2`x", "`1`two ", "`2`three`10`"]),
        ("markdown", r#""content": "markdown", "casefold": "turkic", "languages": ["tr", "en"], "licence": "CC0""#, ["**one**  \r\n", "![two](2.png) ", "three"]),
        ("text", r#""content": "text", "casefold": "full", "author": "Someone""#, ["a < b ", "two ", "three"]),
    ];
    for (name, meta, [a, b, c]) in made_up {
        for media in [false, true] {
            for expand in [false, true] {
                let d = dir.join(format!("{name}-{media}-{expand}"));
                let entries = [("Word", a), ("word", b), ("word", c), ("Words", "@@@LINK=word"), ("lost", "@@@LINK=nowhere"), ("round", "@@@LINK=about"), ("about", "@@@LINK=round"), ("word", a)];
                let text: String = entries.iter().map(|(k, t)| format!("{k}\r\n{t}\r\n</>\r\n")).collect();
                write(&d, &[("s/x.txt", &text), ("s/x.meta.json", &format!("{{\"title\": \" T \", {meta}}}"))]);
                if media {
                    write(&d, &[("s/s.css", "p{}"), ("s/b.JS", "1"), ("more/s.css", "loses"), ("more/snd/a.mp3", "mp3"), ("more/é.png", "png")]);
                    odix_tools::resources::pack(&[d.join("more")], &d.join("s/x.res.zip"), None).unwrap();
                }
                let s = SourceMeta::read(&d.join("s/x.meta.json")).unwrap();
                let sources = [d.join("s/x.txt")];
                let src = TextSource::open(&sources, s.to_header()).unwrap();
                let o = Options { casefold: s.casefold, strip_chars: s.strip_chars, languages: s.languages, author: s.author, licence: s.licence, custom: s.custom, ..Default::default() };
                same_as_convert(&d, &sources, &src, expand, o);
            }
        }
    }
}

/// A project with templates, media and user data. The entries' texts end in `state`.
fn full(dir: &Dir, state: &str) -> Project {
    let mut p = dir.project();
    let [a, b, r] = ids();
    let t = |w: &str| format!("<img src=\"{state}.png\">{w} ");
    p.db_mut().apply("add", &[add(a, "bank", &t("river")), add(b, "bank", &t("money")), redirect(r, "banks", Target::Headword("bank".into()))]).unwrap();
    write(&dir.join("p"), &[("templates/entry_header.html", state), ("user/n.txt", state), ("resources/a.txt", state), ("resources/z.txt", "last")]);
    p
}

/// What a build holds of [`full`]: the state its manifest, template, user item, media and entries had.
fn states(g: &Generation) -> [String; 5] {
    let o = Odix::open(&g.odix).unwrap();
    let mut media = String::new();
    odix_tools::resources::for_each_member(g.zip.as_ref().unwrap(), |n, d| {
        if n == "a.txt" {
            media = String::from_utf8(d.to_vec()).unwrap();
        }
        Ok(())
    })
    .unwrap();
    let text = raw(&o, "bank")[0].clone();
    let state = text.strip_prefix("<img src=\"res://").unwrap().split('.').next().unwrap().to_owned();
    [o.meta.title.clone(), o.templates().unwrap().entry_header.clone(), String::from_utf8(o.user_item("n.txt").unwrap().unwrap().into_owned()).unwrap(), media, state]
}

#[test]
fn an_unchanged_project_always_gives_the_same_bytes() {
    let dir = Dir::new();
    let mut p = full(&dir, "old");
    let first = bytes(&draft(&dir));
    assert!(first.1.is_some());
    assert_eq!(bytes(&draft(&dir)), first);

    // Entries edited while a build runs belong to the next one.
    struct EditAt<'a>(AtomicU64, u64, Mutex<&'a mut Project>);
    impl Job for EditAt<'_> {
        fn is_cancelled(&self) -> bool {
            if self.0.fetch_add(1, Ordering::Relaxed) == self.1 {
                self.2.lock().unwrap().db_mut().apply("during", &[add(Uuid::now_v7(), "zoo", "new")]).unwrap();
            }
            false
        }
    }
    let modified = p.db().modified().unwrap();
    let mut before = 0;
    for at in [0, 1, 2, 3, 4, 6, 8, 12, 16, 20] {
        let job = EditAt(AtomicU64::new(0), at, Mutex::new(&mut p));
        let g = try_build(&dir, NAME, "draft", &job).unwrap().generation;
        assert!(job.0.into_inner() > at, "the build has fewer checks");
        if bytes(&g) != first {
            assert_eq!(raw(&Odix::open(&g.odix).unwrap(), "zoo"), ["new"]);
            before += 1;
        }
        assert!(p.db_mut().undo().unwrap());
        drop(p);
        // The undo is a change of its own; put the date back.
        dir.sqlite().execute("UPDATE info SET value = ?1 WHERE key = 'modified'", [&modified]).unwrap();
        p = dir.open(Mode::Write).unwrap();
    }
    assert!((1..=3).contains(&before), "{before} builds began after the edit");

    // A stale list key only matters to lists.
    drop(p);
    dir.sqlite().execute("UPDATE entry SET norm_key = 'zzz' || seq", []).unwrap();
    assert_eq!(bytes(&draft(&dir)), first);
}

/// Runs `act` at the job's check number `at`, and every one after it when `always`.
struct At<F>(AtomicU64, u64, bool, F);

impl<F: Fn(u64) + Sync> Job for At<F> {
    fn is_cancelled(&self) -> bool {
        let n = self.0.fetch_add(1, Ordering::Relaxed);
        if n == self.1 || (self.2 && n > self.1) {
            (self.3)(n);
        }
        false
    }
}

#[test]
fn a_build_never_mixes_two_states_of_the_project() {
    let dir = Dir::new();
    drop(full(&dir, "old"));
    let folder = dir.join("p");
    let manifest = std::fs::read_to_string(folder.join(NAME)).unwrap();
    let set = |state: &str| {
        // Another length, so that a coarse clock doesn't matter.
        write(&folder, &[("templates/entry_header.html", state), ("user/n.txt", state), ("resources/a.txt", state), (NAME, &manifest.replace("\"Example\"", &format!("{state:?}")))]);
        let mut p = dir.open(Mode::Write).unwrap();
        let e = p.db().entries_of("bank").unwrap();
        let edits: Vec<Edit> = e.iter().map(|e| Edit::SetText { uid: e.uid, text: format!("<img src=\"{state}.png\">") }).collect();
        p.db_mut().apply(state, &edits).unwrap();
    };
    let mut seen = [0, 0];
    for at in 0..12 {
        set("old");
        let g = try_build(&dir, NAME, "draft", &At(AtomicU64::new(0), at, false, |_| set("newer"))).unwrap().generation;
        let s = states(&g);
        assert!(s.iter().all(|x| *x == s[0]), "check {at}: {s:?}");
        seen[(s[0] == "newer") as usize] += 1;
    }
    assert!(seen[0] > 0 && seen[1] > 0, "{seen:?}");

    // Files that never stand still stop the build by name; the last good one stays.
    let good = current(&folder, "draft").unwrap().unwrap();
    let keep = bytes(&good);
    for f in ["resources/a.txt", "user/n.txt", "templates/entry_header.html", NAME] {
        let grow = |n: u64| write(&folder, &[(f, &if f == NAME { manifest.replace("Example", &"x".repeat(n as usize + 1)) } else { "x".repeat(n as usize + 1) })]);
        match try_build(&dir, NAME, "draft", &At(AtomicU64::new(0), 0, true, grow)) {
            Err(Error::KeepsChanging(p)) => assert_eq!(p, [folder.join(f)]),
            r => panic!("{f}: {:?}", r.map(|b| b.generation)),
        }
        assert_eq!((current(&folder, "draft").unwrap().unwrap(), bytes(&good)), (good.clone(), keep.clone()));
    }
    // One that appears, and one that goes away before it is read.
    write(&folder, &[(NAME, &manifest)]);
    let g = try_build(&dir, NAME, "draft", &At(AtomicU64::new(0), 1, false, |_| write(&folder, &[("resources/b/new.txt", "n")]))).unwrap().generation;
    let member = |g: &Generation, name: &str| {
        let mut n = 0;
        odix_tools::resources::for_each_member(g.zip.as_ref().unwrap(), |m, _| {
            n += (m == name) as usize;
            Ok(())
        })
        .unwrap();
        n
    };
    assert_eq!(member(&g, "b/new.txt"), 1);
    let g = try_build(&dir, NAME, "draft", &At(AtomicU64::new(0), 2, false, |_| std::fs::remove_file(folder.join("resources/z.txt")).unwrap())).unwrap().generation;
    assert_eq!(member(&g, "z.txt"), 0);
}

#[test]
fn builds_are_numbered_and_replace_the_older_ones() {
    let dir = Dir::new();
    let p = full(&dir, "old");
    let profile = dir.join("p/build/draft");
    let names = || {
        let mut v: Vec<String> = std::fs::read_dir(&profile).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    };
    assert_eq!(current(&dir.join("p"), "draft").unwrap(), None);
    let g = draft(&dir);
    assert_eq!((g.number, current(&dir.join("p"), "draft").unwrap().as_ref()), (Some(1), Some(&g)));
    assert_eq!(names(), ["1"]);
    assert_eq!(files(&profile.join("1")).into_keys().collect::<Vec<_>>(), ["example.odix", "example.res.zip"]);

    // A reader may keep an old one. On Windows it stays until a later build.
    let reader = Odix::open(&g.odix).unwrap();
    let g = draft(&dir);
    assert_eq!(g.number, Some(2));
    assert_eq!(raw(&reader, "bank").len(), 2);
    assert!(names() == ["1", "2"] || names() == ["2"], "{:?}", names());
    drop(reader);
    assert_eq!((draft(&dir).number, names()), (Some(3), vec!["3".to_owned()]));

    // What a build leaves when it is stopped at each step of publishing.
    write(&profile, &[(".new/example.odix", "half"), (".new/example.odix.part", "half")]);
    assert_eq!(current(&dir.join("p"), "draft").unwrap().unwrap().number, Some(3), "before the rename");
    write(&profile, &[(".old-2/example.res.zip", "half gone"), ("007/x", "not ours"), ("notes/x", "not ours")]);
    std::fs::create_dir(profile.join("9")).unwrap();
    for f in ["example.odix", "example.res.zip"] {
        std::fs::copy(profile.join("3").join(f), profile.join("9").join(f)).unwrap();
    }
    assert_eq!(current(&dir.join("p"), "draft").unwrap().unwrap().number, Some(9), "after the rename, with the older one still there");
    assert_eq!((draft(&dir).number, names()), (Some(10), vec!["007".to_owned(), "10".into(), "notes".into()]));

    // No media any more: no ZIP that could be taken for this build's.
    std::fs::remove_dir_all(dir.join("p/resources")).unwrap();
    let g = draft(&dir);
    assert_eq!((g.number, &g.zip, files(&profile.join("11")).len()), (Some(11), &None, 1));
    assert!(Odix::open(&g.odix).unwrap().meta.resources.is_empty());

    // Profiles have their own numbers, and a folder of the author's choice has none.
    let r = try_build(&dir, NAME, "release", &NoJob).unwrap();
    assert_eq!((r.generation.number, r.report.verify.is_some()), (Some(1), true));
    assert!(matches!(try_build(&dir, NAME, "beta", &NoJob), Err(Error::Invalid(_))));
    let out = BuildOptions { profile: None, out: Some(dir.join("out/here")), check: false, ..Default::default() };
    let b = build(p.manifest_path(), &out, &NoJob).unwrap();
    assert_eq!((b.profile.as_str(), b.generation.number, &b.generation.odix), ("draft", None, &dir.join("out/here/example.odix")));
    assert_eq!(bytes(&b.generation), bytes(&g));
    assert!(matches!(build(p.manifest_path(), &out, &NoJob), Err(Error::Invalid(_))));
    assert_eq!(files(&dir.join("out")).into_keys().collect::<Vec<_>>(), ["here", "here/example.odix"]);
}

#[test]
fn one_build_at_a_time() {
    let dir = Dir::new();
    drop(full(&dir, "old"));
    let second = Mutex::new(None);
    let job = At(AtomicU64::new(0), 3, false, |_| *second.lock().unwrap() = try_build(&dir, NAME, "release", &NoJob).err());
    try_build(&dir, NAME, "draft", &job).unwrap();
    assert!(matches!(second.into_inner().unwrap(), Some(Error::Building(_))));
}

#[test]
fn a_cancelled_or_failed_build_changes_nothing() {
    let dir = Dir::new();
    drop(full(&dir, "old"));
    for older in [false, true] {
        let before = files(&dir);
        let mut n = 0;
        while let Err(e) = try_build(&dir, NAME, "release", &CancelAt::new(n)) {
            assert!(matches!(e, Error::Cancelled(_)), "check {n}: {e}");
            let now = files(&dir);
            let differ: Vec<_> = now.keys().chain(before.keys()).filter(|k| now.get(*k) != before.get(*k)).collect();
            assert!(differ.is_empty(), "check {n} (older build: {older}): {differ:?}");
            n += 1;
        }
        assert!(n > 20, "only {n} checks");
    }
    let before = files(&dir);
    let out = BuildOptions { profile: None, out: Some(dir.join("out")), check: false, ..Default::default() };
    assert!(matches!(build(&dir.join("p").join(NAME), &out, &CancelAt::new(9)), Err(Error::Cancelled(_))));
    assert!(files(&dir) == before);

    // A package that is missing stops a build; it isn't left out.
    let mut m = Manifest::new("other", "Other");
    m.resources[0].path = "missing".into();
    m.resources[0].kind = odix_project::manifest::ResourceKind::Zip;
    let empty = Dir::new();
    let p = Project::create(&empty.join("p"), m).unwrap();
    let e = build(p.manifest_path(), &BuildOptions::default(), &NoJob).err().unwrap();
    assert!(e.code() == "tools" && e.to_string().contains("missing"), "{e}");
    assert!(!empty.join("p/build").exists());
}

#[test]
fn redirects_and_order_reach_the_built_file() {
    let dir = Dir::new();
    let mut p = dir.project();
    let [a, b, c, one, all, gone] = ids();
    let edits = [add(a, "go", "1"), add(b, "go", "2"), add(c, "go", "3"), redirect(one, "went", Target::Entry(b)), redirect(all, "goes", Target::Headword("go".into())), redirect(gone, "gone", Target::Entry(c))];
    p.db_mut().apply("add", &edits).unwrap();
    let old = Odix::open(&draft(&dir).odix).unwrap();
    assert_eq!((raw(&old, "went"), raw(&old, "goes"), raw(&old, "gone")), (vec!["2".into()], vec!["1".into(), "2".into(), "3".into()], vec!["3".into()]));

    p.db_mut().apply("turn", &[Edit::Reorder { headword: "go".into(), order: vec![c, b, a] }]).unwrap();
    let new = Odix::open(&draft(&dir).odix).unwrap();
    assert_eq!(raw(&new, "go"), ["3", "2", "1"]);
    assert_eq!((raw(&new, "went"), raw(&new, "gone")), (vec!["2".into()], vec!["3".into()]));

    // A redirect to one entry follows it, and leads nowhere, not to its namesakes, once it is gone.
    p.db_mut().apply("rename", &[Edit::Rename { uid: b, headword: "leave".into() }, Edit::DeleteEntry { uid: c }]).unwrap();
    let r = try_build(&dir, NAME, "release", &NoJob).unwrap();
    let o = Odix::open(&r.generation.odix).unwrap();
    assert_eq!((raw(&o, "went"), raw(&o, "leave"), raw(&o, "goes"), raw(&o, "gone").len()), (vec!["2".into()], vec!["2".into()], vec!["1".into()], 0));
    assert_eq!(r.report.dangling_redirects, ["gone → a deleted entry"]);
}

#[test]
fn hashes_fit_the_built_file() {
    for content in [ContentType::Html, ContentType::HtmlCompact, ContentType::Markdown, ContentType::Text] {
        let dir = Dir::new();
        let mut p = dir.project();
        let mut m = p.manifest().clone();
        m.dictionary.content = content;
        if content == ContentType::HtmlCompact {
            m.dictionary.compact_styles.insert("1".into(), ["<b>".into(), "</b>".into()]);
        }
        p.save_manifest(m, &NoJob).unwrap();
        let [a, b, c] = ids();
        p.db_mut().apply("add", &[add(a, "a", "`1`one <a href=\"x\">"), add(b, "b", "ends with a space "), add(c, "c", "*c*")]).unwrap();
        write(&dir.join("p"), &[("templates/entry_footer.html", "</div>")]);
        let g = draft(&dir);
        let o = Odix::open(&g.odix).unwrap();
        let mut same = 0;
        for (id, uid) in [a, b, c].into_iter().enumerate() {
            let hash = format!("{:016x}", u64::from_be_bytes(p.db().entry(uid).unwrap().unwrap().body_hash));
            let stored = o.entry_raw(id as u32).unwrap();
            assert_eq!(hash, format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&stored)), "{content:?}: the built text");
            same += (hash == entry_hash(&o, id as u32).unwrap()) as usize;
        }
        assert_eq!(same == 3, content == ContentType::Html, "{content:?}: only for HTML is it the hash of an app's edit");
        // An edit from an app leaves the other entries, and the hashes it knows, alone.
        let hashes = [0, 1].map(|id| entry_hash(&o, id).unwrap());
        drop(o);
        // Plain text takes no HTML, so there the edit is source text.
        let edit = if content == ContentType::Text { "e.txt" } else { "e.jsonl" };
        write(&dir, &[("e.jsonl", r#"{"op":"replace","headword":"c","html":"new"}"#), ("e.txt", "c\nnew\n</>\n")]);
        let copy = dir.join("copy.odix");
        std::fs::copy(&g.odix, &copy).unwrap();
        assert_eq!(merge(&copy, &[dir.join(edit)], &MergeOptions::default(), &mut |_| {}).unwrap().replaced, 1);
        let o = Odix::open(&copy).unwrap();
        assert_eq!([0, 1].map(|id| entry_hash(&o, id).unwrap()), hashes, "{content:?}");
    }
}

#[test]
fn entries_without_a_key_do_not_stop_a_checked_build() {
    let dir = Dir::new();
    let mut p = dir.project();
    p.db_mut().apply("add", &[add(Uuid::now_v7(), "word", "w"), add(Uuid::now_v7(), "x", "blank"), redirect(Uuid::now_v7(), "y", Target::Headword("word".into()))]).unwrap();
    let mut m = p.manifest().clone();
    m.dictionary.casefold = CaseFold::None;
    p.save_manifest(m, &NoJob).unwrap();
    drop(p);
    // Only an import can bring these in.
    dir.sqlite().execute_batch("UPDATE entry SET headword = ' ' WHERE headword = 'x'; UPDATE redirect SET key = '' WHERE key = 'y'").unwrap();
    let r = try_build(&dir, NAME, "release", &NoJob).unwrap();
    assert_eq!((r.report.entries, r.report.verify.unwrap().lookup_failures), (2, 1));
}

#[test]
fn anchors_build_as_convert_makes_them() {
    let dir = Dir::new();
    let entries = [("Test", "<p id=\"a\">1</p>"), ("test", "<p id=\"b\">2</p>"), ("c#", "x"), ("one", "@@@LINK=test#a"), ("ONE", "@@@LINK=Test#b"), ("two", "@@@LINK=one"), ("three", "@@@LINK=one#b"), ("sharp", "@@@LINK=C#"), ("lost", "@@@LINK=nowhere#a"), ("te-st#a", "@@@LINK=te-st#a")];
    let text: String = entries.iter().map(|(k, t)| format!("{k}\r\n{t}\r\n</>\r\n")).collect();
    for (n, meta) in [r#""casefold": "full""#, r#""casefold": "none""#, r#""casefold": "full", "strip_chars": ["-"]"#].iter().enumerate() {
        let d = dir.join(n.to_string());
        write(&d, &[("s/x.txt", &text), ("s/x.meta.json", &format!("{{\"title\": \"T\", \"content\": \"html\", {meta}}}"))]);
        let s = SourceMeta::read(&d.join("s/x.meta.json")).unwrap();
        let sources = [d.join("s/x.txt")];
        let src = TextSource::open(&sources, s.to_header()).unwrap();
        same_as_convert(&d, &sources, &src, false, Options { casefold: s.casefold, strip_chars: s.strip_chars, ..Default::default() });
        let o = Odix::open(&current(&d.join("p"), "release").unwrap().unwrap().odix).unwrap();
        assert!(o.anchor_count() > 0);
    }
}
