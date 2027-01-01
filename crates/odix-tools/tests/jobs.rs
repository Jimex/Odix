//! Long jobs: progress, cancelling at any point, aliases of one entry, and reproducible builds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use odix_core::{Odix, Templates};
use odix_tools::convert::{convert_source, convert_source_with, Options, Record, ResourcePlan, Source};
use odix_tools::job::{Cancelled, Job, NoJob, Phase, Progress};
use odix_tools::merge::{merge, merge_with, MergeOptions};
use odix_tools::toc::Toc;

/// Records held in memory.
struct Records(Vec<(String, Record)>, BTreeMap<String, String>);

impl Records {
    fn new(v: Vec<(&str, Record)>) -> Records {
        Records(v.into_iter().map(|(k, r)| (k.to_owned(), r)).collect(), BTreeMap::new())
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

/// Records what a job reports, and cancels it after a number of checks.
#[derive(Default)]
struct Watch {
    seen: Mutex<Vec<Progress>>,
    checks: AtomicU64,
    cancel_after: Option<u64>,
}

impl Watch {
    fn cancelling_after(n: u64) -> Watch {
        Watch { cancel_after: Some(n), ..Default::default() }
    }
}

impl Job for Watch {
    fn is_cancelled(&self) -> bool {
        let n = self.checks.fetch_add(1, Ordering::Relaxed);
        self.cancel_after.is_some_and(|c| n >= c)
    }
    fn progress(&self, p: Progress) {
        self.seen.lock().unwrap().push(p);
    }
}

fn body(s: &str) -> Record {
    Record::Body(s.into())
}

fn options() -> Options {
    let mut o = Options::default();
    o.settings.level = 1;
    o.given_templates = Some(Templates::default());
    o
}

/// Two entries `bank`, reached by a redirect to the headword and by an alias of the second.
fn banks() -> Records {
    Records::new(vec![
        ("bank", body("<p>of a river</p>")),
        ("bank", body("<p>for money</p>")),
        ("apple", body("@@@LINK=pear")),
        ("banks", Record::MDict("@@@LINK=bank".into())),
        ("moneybank", Record::Alias(1)),
        ("piggybank", Record::Alias(4)),
    ])
}

fn found(o: &Odix, word: &str) -> Vec<String> {
    let mut v: Vec<String> = o.lookup(word).unwrap().iter().map(|h| o.entry_html(h.entry_id).unwrap()).collect();
    v.sort();
    v
}

/// Every file under `dir`, by name.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                out.insert(p.clone(), Vec::new());
                dirs.push(p);
            } else {
                let b = std::fs::read(&p).unwrap();
                out.insert(p, b);
            }
        }
    }
    out
}

const RIVER: &str = "<p>of a river</p>";
const MONEY: &str = "<p>for money</p>";

#[test]
fn an_alias_leads_to_one_homograph() {
    let dir = tempdir::Dir::new();
    let r = convert_source(&banks(), "x", &ResourcePlan::Sources(vec![]), dir.path(), &options()).unwrap();
    let v = r.verify.as_ref().unwrap();
    assert_eq!((v.lookup_failures, v.body_mismatches, v.redirect_failures), (0, 0, 0), "{v:?}");
    let o = Odix::open(&r.odix_path).unwrap();
    assert_eq!(found(&o, "banks"), [MONEY, RIVER]);
    assert_eq!(found(&o, "moneybank"), [MONEY]);
    assert_eq!(found(&o, "piggybank"), [MONEY], "an alias of an alias");
    assert_eq!(found(&o, "apple"), ["@@@LINK=pear"], "a body is never read as a redirect");
}

#[test]
fn a_bad_alias_is_reported() {
    let dir = tempdir::Dir::new();
    let run = |v| convert_source(&Records::new(v), "x", &ResourcePlan::Sources(vec![]), dir.path(), &options());
    let e = run(vec![("a", body("x")), ("b", Record::Alias(9))]).unwrap_err().to_string();
    assert!(e.contains("alias of record 9"), "{e}");
    let r = run(vec![("a", body("x")), ("b", Record::Alias(2)), ("c", Record::Alias(1))]).unwrap();
    assert_eq!((r.redirect_loops.len(), r.redirect_keys), (2, 0));
}

/// A merge keeps an alias on its entry, and a redirect to a headword on all its entries.
#[test]
fn merge_keeps_aliases_of_one_homograph() {
    let dir = tempdir::Dir::new();
    let run = |patch: &str| {
        let r = convert_source(&banks(), "x", &ResourcePlan::Sources(vec![]), dir.path(), &options()).unwrap();
        let p = dir.path().join("p.jsonl");
        std::fs::write(&p, patch).unwrap();
        let mut o = MergeOptions::default();
        o.convert.settings.level = 1;
        let m = merge(&r.odix_path, &[p], &o, &mut |w| panic!("{w}")).unwrap();
        (Odix::open(&r.odix_path).unwrap(), m)
    };
    let (o, _) = run(r#"{"op":"add","headword":"bank","html":"<p>of a plane</p>"}"#);
    assert_eq!(found(&o, "banks"), [MONEY, "<p>of a plane</p>", RIVER]);
    assert_eq!(found(&o, "moneybank"), [MONEY]);
    drop(o);

    // Which homograph comes first is the order of the entries in the file.
    let money = 1;
    let (o, _) = run(&format!(r#"{{"op":"replace","headword":"bank","index":{money},"html":"<p>new</p>"}}"#));
    assert_eq!((found(&o, "moneybank"), found(&o, "banks")), (vec!["<p>new</p>".into()], vec!["<p>new</p>".into(), RIVER.into()]));
    drop(o);

    let (o, m) = run(&format!(r#"{{"op":"delete","headword":"bank","index":{money}}}"#));
    assert_eq!(m.redirects_removed, 2, "both aliases go with their entry");
    assert!(found(&o, "moneybank").is_empty() && found(&o, "piggybank").is_empty());
    assert_eq!(found(&o, "banks"), [RIVER]);
}

#[test]
fn progress_runs_through_the_phases() {
    let dir = tempdir::Dir::new();
    let res = tempdir::Dir::new();
    std::fs::write(res.path().join("a.css"), "p{}").unwrap();
    let w = Watch::default();
    convert_source_with(&banks(), "x", &ResourcePlan::Sources(vec![res.path().into()]), dir.path(), &options(), &w).unwrap();
    let seen = w.seen.into_inner().unwrap();
    assert!(seen.windows(2).all(|p| p[0].phase <= p[1].phase), "{seen:?}");
    assert!(seen.windows(2).all(|p| p[0].phase != p[1].phase || p[0].done <= p[1].done), "{seen:?}");
    for phase in [Phase::Read, Phase::FullText, Phase::Compress, Phase::Write, Phase::Verify] {
        let last = seen.iter().rfind(|p| p.phase == phase).unwrap();
        assert_eq!(Some(last.done), last.total, "{last:?}");
    }
    assert!(seen.iter().any(|p| p.phase == Phase::Resources && p.done == 1), "{seen:?}");
}

/// Cancels a job at its first check, its second and so on until it runs to its end. Each time
/// the folder must be as it was: the old files whole, nothing new left behind.
fn cancel_everywhere(dir: &Path, run: impl Fn(&dyn Job) -> anyhow::Result<()>) {
    let before = files(dir);
    let mut n = 0;
    loop {
        match run(&Watch::cancelling_after(n)) {
            Ok(()) => break,
            Err(e) => assert!(e.is::<Cancelled>(), "check {n}: {e:?}"),
        }
        let after = files(dir);
        assert!(after == before, "check {n} left {:?} instead of {:?}", after.keys(), before.keys());
        n += 1;
    }
    assert!(n > 20, "only {n} checks");
    assert!(files(dir) != before, "the job that ran to its end changed nothing");
}

#[test]
fn a_cancelled_build_changes_nothing() {
    let dir = tempdir::Dir::new();
    let res = tempdir::Dir::new();
    std::fs::write(res.path().join("a.css"), "p{}").unwrap();
    std::fs::write(res.path().join("b.mp3"), "mp3").unwrap();
    let plan = ResourcePlan::Sources(vec![res.path().into()]);
    convert_source(&banks(), "x", &plan, dir.path(), &options()).unwrap();
    assert_eq!(files(dir.path()).len(), 2);
    cancel_everywhere(dir.path(), |job| convert_source_with(&banks(), "x", &plan, dir.path(), &options(), job).map(|_| ()));
}

/// Entries in JSON are checked in a phase of their own, which can be cancelled at each of them.
#[test]
fn a_build_of_json_can_be_watched_and_cancelled() {
    let dir = tempdir::Dir::new();
    let words = Records::new(vec![("bank", body("{ \"n\": 1 }")), ("river", body("{\"n\":2}")), ("banks", Record::MDict("@@@LINK=bank".into()))]);
    let views = |v: &str| odix_core::view::Views([("entry.html".to_owned(), v.to_owned())].into());
    let o = |v: &str| Options { json: Some((Default::default(), views(v))), ..options() };
    let run = |v: &str, job: &dyn Job| convert_source_with(&words, "x", &ResourcePlan::Sources(vec![]), dir.path(), &o(v), job);
    run("old", &NoJob).unwrap();
    let w = Watch::default();
    run("old", &w).unwrap();
    let seen = w.seen.into_inner().unwrap();
    assert!(seen.windows(2).all(|p| p[0].phase <= p[1].phase), "{seen:?}");
    let last = seen.iter().rfind(|p| p.phase == Phase::Check).unwrap();
    assert_eq!((last.done, last.total), (2, Some(2)));
    cancel_everywhere(dir.path(), |job| run("{{ entry.n }}", job).map(|_| ()));
    // Wrong entries don't hide that the job was cancelled, and leave the files alone as well.
    let before = files(dir.path());
    for n in 0.. {
        let e = run("{{ entry.none }}", &Watch::cancelling_after(n)).unwrap_err();
        assert!(files(dir.path()) == before, "check {n}");
        if !e.is::<Cancelled>() {
            assert!(format!("{e:#}").contains("2 entries are wrong"), "{e:#}");
            break;
        }
    }
}

#[test]
fn a_cancelled_merge_changes_nothing() {
    let dir = tempdir::Dir::new();
    let r = convert_source(&banks(), "x", &ResourcePlan::Sources(vec![]), dir.path(), &options()).unwrap();
    let p = dir.path().join("p.jsonl");
    std::fs::write(&p, r#"{"op":"add","headword":"cat","html":"<p>cat</p>"}"#).unwrap();
    let mut o = MergeOptions::default();
    o.convert.settings.level = 1;
    cancel_everywhere(dir.path(), |job| merge_with(&r.odix_path, std::slice::from_ref(&p), &o, &mut |w| panic!("{w}"), job).map(|_| ()));
}

/// Contents trees are resolved and checked in between, which can be cancelled at each node.
#[test]
fn a_cancelled_job_with_contents_trees_changes_nothing() {
    let dir = tempdir::Dir::new();
    let toc = Toc::parse(r#"{"children":[{"entry":"bank","index":1},{"title":"x","children":[{"entry":"banks","anchor":"none"},{"entry":"gone"}]}]}"#).unwrap();
    let with = Options { toc: Some(toc), ..options() };
    let run = |o: &Options, job: &dyn Job| convert_source_with(&banks(), "x", &ResourcePlan::Sources(vec![]), dir.path(), o, job);
    let r = run(&options(), &NoJob).unwrap();
    cancel_everywhere(dir.path(), |job| run(&with, job).map(|_| ()));
    let p = dir.path().join("p.jsonl");
    std::fs::write(&p, r#"{"op":"delete","headword":"bank","index":1}"#).unwrap();
    let mut o = MergeOptions::default();
    o.convert.settings.level = 1;
    cancel_everywhere(dir.path(), |job| merge_with(&r.odix_path, std::slice::from_ref(&p), &o, &mut |w| panic!("{w}"), job).map(|_| ()));
    assert_eq!(Odix::open(&r.odix_path).unwrap().toc().unwrap().unwrap().node_count(), 5);
}

/// So does one into entries in JSON, with changes that are conflicts beside the others.
#[test]
fn a_cancelled_merge_of_json_changes_nothing() {
    let dir = tempdir::Dir::new();
    let words = Records::new(vec![("bank", body("{\"n\":1}")), ("river", body("{\"n\":2}")), ("banks", Record::MDict("@@@LINK=bank".into()))]);
    let views = odix_core::view::Views([("entry.html".to_owned(), "{{ entry.n }}".to_owned())].into());
    let r = convert_source(&words, "x", &ResourcePlan::Sources(vec![]), dir.path(), &Options { json: Some((Default::default(), views)), ..options() }).unwrap();
    let p = dir.path().join("p.jsonl");
    std::fs::write(&p, "{\"op\":\"add\",\"headword\":\"cat\",\"json\":\"{ \\\"n\\\": 3 }\"}\n{\"op\":\"replace\",\"headword\":\"river\",\"json\":\"{}\"}\n").unwrap();
    let mut o = MergeOptions::default();
    o.convert.settings.level = 1;
    cancel_everywhere(dir.path(), |job| merge_with(&r.odix_path, std::slice::from_ref(&p), &o, &mut |w| panic!("{w}"), job).map(|m| assert_eq!((m.added, m.wrong), (1, 1))));
    let o = Odix::open(&r.odix_path).unwrap();
    assert_eq!((found(&o, "cat"), found(&o, "river"), found(&o, "banks")), (vec!["3".to_owned()], vec!["2".to_owned()], vec!["1".to_owned()]));
}

/// The same source, settings, UUID and dates give the same bytes, however many threads there are.
#[test]
fn builds_are_reproducible() {
    // About 1 MB of made-up text, enough to train a dictionary.
    let mut seed = 1u64;
    let mut word = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        format!("w{:x} ", (seed >> 40) % 5000)
    };
    let mut v = Vec::new();
    for i in 0..3000 {
        let text: String = (0..60).map(|_| word()).collect();
        v.push((format!("head {}", i % 2500), body(&format!("<div class=\"e\"><p>{text}</p></div>"))));
    }
    let src = Records(v, BTreeMap::new());
    let res = tempdir::Dir::new();
    std::fs::write(res.path().join("a.css"), "p{}".repeat(500)).unwrap();
    std::fs::write(res.path().join("b.mp3"), "mp3").unwrap();
    let mut o = options();
    o.settings.level = 3;
    o.settings.dict_size = 16 * 1024;
    o.settings.sample_fraction = 1.0;
    o.verify = false;
    o.uuid = Some([7; 16]);
    o.created = Some("2026-01-01T00:00:00Z".into());

    let build = |threads: usize| {
        let dir = tempdir::Dir::new();
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        let r = pool.install(|| convert_source_with(&src, "x", &ResourcePlan::Sources(vec![res.path().into()]), dir.path(), &o, &NoJob)).unwrap();
        assert!(r.build.dict_bytes > 0, "no dictionary was trained");
        (std::fs::read(&r.odix_path).unwrap(), std::fs::read(r.zip_path.unwrap()).unwrap())
    };
    let first = build(1);
    for threads in [2, 5, 8] {
        let next = build(threads);
        assert!(first.0 == next.0, "the .odix differs with {threads} threads");
        assert!(first.1 == next.1, "the resource ZIP differs with {threads} threads");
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
            let p = std::env::temp_dir().join(format!("odix-jobs-{}-{n}", std::process::id()));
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
