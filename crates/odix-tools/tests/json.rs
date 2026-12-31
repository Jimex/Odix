//! Entries in JSON, from source text to the page and back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use odix_core::format::{self, sec, JsonMeta, SectionEntry};
use odix_core::view::Views;
use odix_core::view::json::normalize;
use odix_core::{ContentType, Found, HostPage, Odix};
use odix_tools::convert::{convert_source, Options, Record, Report, ResourcePlan, Source};
use odix_tools::export::{export_text, SourceMeta};
use odix_tools::merge::{merge, MergeOptions, MergeReport};
use odix_tools::source_text::TextSource;

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/json")
}

/// Entries given in the test, as source text would give them.
struct Texts(Vec<(String, String)>, BTreeMap<String, String>);

impl Source for Texts {
    fn header(&self) -> &BTreeMap<String, String> {
        &self.1
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.0[i].0
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> anyhow::Result<()>) -> anyhow::Result<()> {
        self.0.iter().enumerate().try_for_each(|(i, x)| f(i, Record::MDict(x.1.clone())))
    }
    fn file_name(&self) -> String {
        "test".into()
    }
}

fn views(entry: &str) -> Views {
    Views([("entry.html".to_owned(), entry.to_owned())].into())
}

/// The options that `odix-cli build` makes of the files beside `text`.
fn options(text: &Path) -> (SourceMeta, Options) {
    let m = SourceMeta::read(&text.with_extension("meta.json")).unwrap();
    let mut o = Options { given_templates: Some(odix_tools::templates::read_dir(&text.with_extension("templates")).unwrap()), ..Default::default() };
    o.settings.level = 3;
    o.settings.fts = m.fts;
    o.uuid = Some([7; 16]);
    o.created = Some("2026-01-01T00:00:00Z".into());
    o.source_note = Some(serde_json::json!({}));
    o.json = Some((m.json.clone().unwrap(), odix_tools::views::read_dir(&text.with_extension("views")).unwrap()));
    (m, o)
}

fn build_text(text: &Path, dir: &Path, change: impl FnOnce(&mut Options)) -> (Odix, Report) {
    let (m, mut o) = options(text);
    change(&mut o);
    let src = TextSource::open(&[text.to_path_buf()], m.to_header()).unwrap();
    let r = convert_source(&src, "words", &ResourcePlan::Sources(vec![]), dir, &o).unwrap();
    let v = r.verify.as_ref().unwrap();
    assert_eq!((v.lookup_failures, v.body_mismatches, v.headword_mismatches, v.redirect_failures), (0, 0, 0, 0), "{:?}", v.examples);
    let odix = Odix::open(&r.odix_path).unwrap();
    odix.verify().unwrap();
    (odix, r)
}

fn words(dir: &Path) -> (Odix, Report) {
    build_text(&data().join("words.txt"), dir, |_| {})
}

fn build(dir: &Path, entries: &[(&str, &str)], json: JsonMeta, v: Views) -> anyhow::Result<(Odix, Report)> {
    let src = Texts(entries.iter().map(|(k, b)| (k.to_string(), b.to_string())).collect(), BTreeMap::new());
    let r = convert_source(&src, "t", &ResourcePlan::Sources(vec![]), dir, &Options { json: Some((json, v)), ..Default::default() })?;
    Ok((Odix::open(&r.odix_path)?, r))
}

fn ids(o: &Odix, word: &str) -> Vec<u32> {
    o.lookup(word).unwrap().iter().map(|h| h.entry_id).collect()
}

/// The file with one section replaced, or left out: what a damaged file or one of another program is.
fn with_section(file: &Path, kind: format::SectionType, new: Option<&[u8]>, out: &Path) {
    let b = std::fs::read(file).unwrap();
    let mut h = format::Header::parse(&b).unwrap();
    let t = h.section_table_offset as usize;
    let parts: Vec<(SectionEntry, Vec<u8>)> = (0..h.section_count as usize)
        .map(|i| SectionEntry::parse(&b[t + i * format::SECTION_ENTRY_LEN..][..format::SECTION_ENTRY_LEN]))
        .map(|s| if s.kind == kind { (s.clone(), new.map(<[u8]>::to_vec)) } else { let d = b[s.offset as usize..(s.offset + s.length) as usize].to_vec(); (s, Some(d)) })
        .filter_map(|(s, d)| Some((s, d?)))
        .collect();
    let mut body = Vec::new();
    let mut table = Vec::new();
    let first = format::align_up((format::HEADER_LEN + parts.len() * format::SECTION_ENTRY_LEN) as u64);
    for (mut s, d) in parts {
        body.resize(format::align_up(body.len() as u64) as usize, 0);
        (s.offset, s.length, s.checksum) = (first + body.len() as u64, d.len() as u64, xxhash_rust::xxh3::xxh3_64(&d));
        body.extend_from_slice(&d);
        table.extend_from_slice(&s.to_bytes());
        h.section_count = (table.len() / format::SECTION_ENTRY_LEN) as u32;
    }
    h.section_table_offset = format::HEADER_LEN as u64;
    h.crc = format::header_crc(&h.to_bytes(), &table);
    let mut all = h.to_bytes().to_vec();
    all.extend_from_slice(&table);
    all.resize(first as usize, 0);
    all.extend_from_slice(&body);
    std::fs::write(out, all).unwrap();
}

fn view_section(v: &Views) -> Vec<u8> {
    zstd::bulk::compress(&odix_core::views::serialize(v), 3).unwrap()
}

#[test]
fn stored_as_the_author_wrote_it() {
    let dir = tempdir::Dir::new("json-stored");
    let (o, r) = words(dir.path());
    assert_eq!(o.meta.content, ContentType::Json);
    let src = TextSource::open(&[data().join("words.txt")], BTreeMap::new()).unwrap();
    let (mut n, mut left) = (0, (0..o.entry_count()).collect::<Vec<_>>());
    src.for_each_record(&mut |i, rec| {
        let Record::MDict(text) = rec else { panic!() };
        if !text.starts_with("@@@LINK=") {
            let want = normalize(&text).unwrap();
            let at = left.iter().position(|&id| o.headword(id).unwrap() == src.key(i) && o.entry_raw(id).unwrap() == want.as_bytes());
            left.remove(at.unwrap_or_else(|| panic!("{} isn't stored as it was written", src.key(i))));
            n += 1;
        }
        Ok(())
    })
    .unwrap();
    assert!(left.is_empty() && n == 12);
    assert_eq!(r.build.remarks, ["1 headwords have the same entry more than once: [\"twin\"]"]);

    // The table of hashes in the document.
    let table = [
        ("{}", "1349cde127705c16"), ("{\"a\":1}", "c5e3762ffc8453c6"), ("{ \"a\" : 1 }\n", "c5e3762ffc8453c6"), ("{\"a\":1.1}", "44fb9b37cf9ae1ca"), ("{\"a\":1.10}", "79a1b1777276755f"),
        ("{\"a\":\"é\"}", "6eb1cbd073e2514e"), ("{\"a\":\"\\u00e9\"}", "e3eee6e53f35ffa3"), ("{\"a\":\"\\u00E9\"}", "4de1569503a406b4"), ("{\"a\":1,\"b\":2}", "3ff4022eda96ecf8"), ("{\"b\":2,\"a\":1}", "89d97decbadaf830"),
    ];
    let named: Vec<(String, &str)> = table.iter().enumerate().map(|(i, t)| (format!("w{i}"), t.0)).collect();
    let e: Vec<(&str, &str)> = named.iter().map(|(k, b)| (k.as_str(), *b)).collect();
    let (o, _) = build(&dir.path().join("h"), &e, JsonMeta::default(), views("x")).unwrap();
    for (i, (_, hash)) in table.iter().enumerate() {
        assert_eq!(o.entry_hash(ids(&o, &format!("w{i}"))[0]).unwrap(), *hash, "{i}");
        assert_eq!(odix_tools::merge::entry_hash(&o, ids(&o, &format!("w{i}"))[0]).unwrap(), *hash);
    }
}

#[test]
fn pages() {
    let dir = tempdir::Dir::new("json-pages");
    let (o, _) = words(dir.path());
    // Every entry in one file, which was read through once by eye.
    let all: Vec<String> = (0..o.entry_count()).map(|id| format!("== {}\n{}\n", o.headword(id).unwrap(), o.entry_html_checked(id).unwrap())).collect();
    let want = data().join("words.html");
    if std::env::var_os("ODIX_WRITE_EXPECTED").is_some() {
        std::fs::write(&want, all.concat()).unwrap();
    }
    assert_eq!(all.concat(), std::fs::read_to_string(&want).unwrap().replace("\r\n", "\n"));
    for id in 0..o.entry_count() {
        assert_eq!(o.entry_html(id).unwrap(), o.entry_html_checked(id).unwrap());
        o.check_entry(id).unwrap();
    }

    // The entry header and footer, links and a redirect to a place work as they do for HTML.
    let run = ids(&o, "operate");
    assert_eq!((ids(&o, "RUN"), ids(&o, "ran"), run.len()), (run.clone(), run.clone(), 1));
    let anchor = o.anchor("operate", run[0]).unwrap().unwrap();
    assert_eq!(anchor, "run-v-2");
    let host: HostPage = serde_json::from_str(r#"{"links":{"resource":"/res/","entry":"/word/"}}"#).unwrap();
    let page = o.page_content(&run).unwrap().assemble(&host);
    for s in [
        "<link rel=\"stylesheet\" href=\"/res/words.css\">", "id=\"run-v-2\"", "href=\"/word/jog\"", "src=\"/res/images/running.jpg\"", "href=\"/res/audio/run-uk.mp3\"",
        &format!("<article id=\"e{}\" title=\"run\">", run[0]), "</article>", "odix:entries",
    ] {
        assert!(page.contains(s), "{s} isn't in {page}");
    }
    let odd = o.page(&ids(&o, "a<b & \"c\"")).unwrap();
    assert!(odd.contains("title=\"a&lt;b &amp; &quot;c&quot;\"") && odd.contains("<p>&lt;x&gt;: 1 &lt; 2 &amp; &quot;3&quot;</p><p>half: 0.50</p><p>big: 12345678901234567890123</p><p>ok: true</p>"), "{odd}");
}

#[test]
fn search_finds_the_strings() {
    let dir = tempdir::Dir::new("json-search");
    let (o, _) = words(dir.path());
    let find = |q: &str| -> Vec<String> {
        let mut v: Vec<String> = o.search(q, 50).unwrap().iter().map(|h| o.headword(h.0).unwrap()).collect();
        v.sort();
        v
    };
    for (q, want) in [
        ("kilometres", &["run"][..]), ("\"morning run\"", &["run"]), ("经营", &["run"]), ("sprint", &["run"]), ("\"to run slowly\"", &["jog"]), ("colour", &["gray", "grey"]),
        ("metal", &["lead"]), ("\"heavy metal & soft\"", &["lead"]), ("\"first see run\"", &["lead"]), ("level", &["deep"]),
        // Ids, file names, tags, names of fields and numbers.
        ("jpg", &[]), ("mp3", &[]), ("\"jog 1\"", &[]), ("href", &[]), ("entry", &[]), ("definition", &[]), ("1984", &[]), ("true", &[]),
    ] {
        assert_eq!(find(q), want, "{q}");
    }
    let text = |w: &str| o.entry_text(ids(&o, w)[0]).unwrap();
    assert_eq!(text("jog"), "verb to run slowly, as in run running for fun");
    assert_eq!(text("bare"), "");
}

#[test]
fn other_views_change_nothing_else() {
    let dir = tempdir::Dir::new("json-views");
    let text = data().join("words.txt");
    let (a, _) = words(&dir.path().join("a"));
    let (same, _) = words(&dir.path().join("same"));
    let bytes = |d: &str| std::fs::read(dir.path().join(d).join("words.odix")).unwrap();
    assert_eq!(bytes("a"), bytes("same"), "two builds of the same source, with the same UUID and dates");
    let (b, _) = build_text(&text, &dir.path().join("b"), |o| {
        o.json.as_mut().unwrap().1.0.insert("entry.html".into(), "<h1>{{ headword }}</h1><i id=\"run-v-2\"></i>".into());
    });
    let differ: Vec<String> = a.sections.iter().zip(&b.sections).filter(|(x, y)| (x.kind, x.checksum) != (y.kind, y.checksum)).map(|(x, _)| x.name()).collect();
    assert_eq!((differ, a.sections.len()), (vec!["VIEW".to_owned()], b.sections.len()));
    for id in 0..a.entry_count() {
        assert_eq!(a.entry_ref(id).unwrap(), b.entry_ref(id).unwrap());
        assert!(a.entry_html(id).unwrap() != b.entry_html(id).unwrap() && a.entry_html(id).unwrap() == same.entry_html(id).unwrap());
    }
}

#[test]
fn an_entry_that_fails_leaves_the_page_whole() {
    let dir = tempdir::Dir::new("json-fails");
    let (_, r) = words(dir.path());
    let file = |n: &str| dir.path().join(n);
    // Views that fail with some entries: those that no build accepts.
    let some = file("some.odix");
    with_section(&r.odix_path, sec::VIEW, Some(&view_section(&views("{% if headword == 'run' %}{{ entry.none }}{% elif headword == 'jog' %}{% include 'entry.html' %}{% else %}fine{% endif %}"))), &some);
    let o = Odix::open(&some).unwrap();
    let page: Vec<u32> = ["bare", "run", "jog", "gray"].iter().map(|w| ids(&o, w)[0]).collect();
    let html = o.entries_fragment(&page).unwrap();
    assert_eq!((html.matches(">fine</article>").count(), html.matches("data-odix-error=").count()), (2, 2), "{html}");
    assert!(html.contains("doesn&#39;t exist") && html.contains("recursion") && html.contains("<dt>definition</dt><dd>to move quickly on foot</dd>"), "{html}");
    assert!(o.entry_html_checked(page[1]).unwrap_err().is_of_entry());
    // The text for search doesn't need the views.
    assert_eq!(o.search("kilometres", 5).unwrap().len(), 1);

    // `check_entry` also finds what only the lists of META say is wrong.
    let mut m = serde_json::to_value(&o.meta).unwrap();
    m["json"]["markup"] = serde_json::json!(["/**"]);
    with_section(&r.odix_path, sec::META, Some(&serde_json::to_vec(&m).unwrap()), &file("lists.odix"));
    let r2 = odix_core::Renderer::new(&o.meta, o.views().unwrap().as_ref(), odix_core::view::Limits::READER).unwrap();
    let mut used = vec![false; r2.fields().unwrap().len()];
    assert!(r2.check("bare", "{}", &mut used).is_ok());
    assert!(r2.check("bare", "{ }", &mut used).unwrap_err().to_string().contains("normal form"));
    let o = Odix::open(file("lists.odix")).unwrap();
    assert!(o.entry_html_checked(page[3]).is_ok());
    assert!(o.check_entry(page[3]).unwrap_err().to_string().contains("is in markup"));

    // Views that can't be read as views: every entry in its plain form.
    let none = file("none.odix");
    with_section(&r.odix_path, sec::VIEW, Some(&view_section(&views("{{ headword|safe }}"))), &none);
    let html = Odix::open(&none).unwrap().entries_fragment(&page).unwrap();
    assert!(html.matches("data-odix-error=\"entry.html: line 1: the filter safe isn&#39;t in the rules\"").count() == 4, "{html}");

    // A damaged section is an error of the file, and nothing crashes.
    let good = view_section(&options(&data().join("words.txt")).1.json.unwrap().1);
    let huge = zstd::bulk::compress(&vec![0u8; 20 << 20], 1).unwrap();
    for bad in [&b"not zstd"[..], &[], &good[..good.len() / 2], &zstd::bulk::compress(b"\xff\xff\xff\xff", 1).unwrap(), &huge] {
        with_section(&r.odix_path, sec::VIEW, Some(bad), &file("bad.odix"));
        let e = Odix::open(file("bad.odix")).unwrap().entry_html(0).unwrap_err().to_string();
        assert!(e.contains("corrupt ODIX file: VIEW"), "{e}");
    }
    with_section(&r.odix_path, sec::VIEW, None, &file("bad.odix"));
    assert_eq!(Odix::open(file("bad.odix")).err().unwrap().to_string(), "corrupt ODIX file: missing VIEW section");
    // Rules of a later version.
    let o = Odix::open(&r.odix_path).unwrap();
    for (key, value) in [("rules", "odix-json-2"), ("views", "odix-view-2")] {
        let mut m = serde_json::to_value(&o.meta).unwrap();
        m["json"][key] = value.into();
        with_section(&r.odix_path, sec::META, Some(&serde_json::to_vec(&m).unwrap()), &file("later.odix"));
        let e = Odix::open(file("later.odix")).err().unwrap().to_string();
        assert!(e.starts_with("unsupported ODIX file") && e.contains(value), "{e}");
    }
}

#[test]
fn threads_share_a_dictionary() {
    let dir = tempdir::Dir::new("json-threads");
    let (o, _) = words(dir.path());
    let one: Vec<String> = (0..o.entry_count()).map(|id| o.entry_html(id).unwrap()).collect();
    std::thread::scope(|s| {
        for t in 0..8 {
            let (o, one) = (&o, &one);
            s.spawn(move || {
                for n in 0..1000 {
                    let id = (n * 7 + t) % o.entry_count();
                    assert_eq!(o.entry_html(id).unwrap(), one[id as usize]);
                }
            });
        }
    });
}

/// While one thread renders an entry that takes long, another gets its entries at once.
#[test]
fn nobody_waits_for_anothers_rendering() {
    let dir = tempdir::Dir::new("json-wait");
    let slow = format!("{{\"l\":[{}]}}", vec!["1"; 900].join(","));
    let v = views("{% for a in entry.l %}{% for b in entry.l %}{% endfor %}{% endfor %}x");
    let (o, _) = build(dir.path(), &[("quick", "{}"), ("slow", &slow)], JsonMeta::default(), v).unwrap();
    let (quick, slow) = (ids(&o, "quick")[0], ids(&o, "slow")[0]);
    o.entry_html(quick).unwrap();
    let (done, mut meanwhile) = (std::sync::atomic::AtomicBool::new(false), 0);
    std::thread::scope(|s| {
        s.spawn(|| {
            assert_eq!(o.entry_html(slow).unwrap(), "x");
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            assert_eq!(o.entry_html(quick).unwrap(), "x");
            meanwhile += 1;
        }
    });
    assert!(meanwhile > 50, "only {meanwhile} entries while the slow one was made");
}

#[test]
fn export_and_build_give_the_same_file() {
    let dir = tempdir::Dir::new("json-export");
    let (a, r) = words(&dir.path().join("a"));
    let text = dir.path().join("t/words.txt");
    let x = export_text(&a, &text, &Default::default()).unwrap();
    assert_eq!(x.views_dir.unwrap().1, ["entry.html", "nodes.html", "senses.html"]);
    assert!(x.unsafe_bodies.is_empty());
    let (_, again) = build_text(&text, &dir.path().join("b"), |_| {});
    assert_eq!(std::fs::read(&r.odix_path).unwrap(), std::fs::read(&again.odix_path).unwrap());
}

/// Random entries with random white space: the normal form is the entry without it, another JSON
/// library reads the same values in both, and an export gives back the stored text.
#[test]
fn random_entries_come_back() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) as usize % n
    };
    /// Adds a value to `tight`, and with white space to `loose`.
    fn value(depth: usize, next: &mut dyn FnMut(usize) -> usize, tight: &mut String, loose: &mut String) {
        let both = |s: &str, next: &mut dyn FnMut(usize) -> usize, tight: &mut String, loose: &mut String| {
            tight.push_str(s);
            loose.push_str(s);
            (0..next(3)).for_each(|_| loose.push_str([" ", "\t", "\n", "\r\n"][next(4)]));
        };
        let kind = if depth == 0 { 1 } else { next(if depth > 4 { 6 } else { 9 }) };
        if kind < 6 && depth > 0 {
            let s = ["1.10", "-0", "1E+3", "12345678901234567890", "true", "null", "\"\"", "\" a  \\\" \\\\\"", "\"\\u00e9\\u00E9é\\n\\/\"", "\"</>\"", "\"@@@LINK=x\"", "\"{ [ , : \""][next(12)];
            return both(s, next, tight, loose);
        }
        let object = depth == 0 || kind < 8;
        both(if object { "{" } else { "[" }, next, tight, loose);
        for i in 0..next(5) {
            if i > 0 {
                both(",", next, tight, loose);
            }
            if object {
                both(&format!("\"f {i}\""), next, tight, loose);
                both(":", next, tight, loose);
            }
            value(depth + 1, next, tight, loose);
        }
        both(if object { "}" } else { "]" }, next, tight, loose);
    }
    let texts: Vec<(String, String)> = (0..3000)
        .map(|_| {
            let (mut tight, mut loose) = (String::new(), String::new());
            value(0, &mut next, &mut tight, &mut loose);
            assert_eq!(normalize(&loose).unwrap(), tight);
            let read = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
            assert_eq!(read(&loose), read(&tight));
            (tight, loose)
        })
        .collect();
    let dir = tempdir::Dir::new("json-random");
    let names: Vec<String> = (0..texts.len()).map(|i| format!("w{i:05}")).collect();
    let entries: Vec<(&str, &str)> = names.iter().zip(&texts).map(|(n, t)| (n.as_str(), t.1.as_str())).collect();
    let (o, _) = build(dir.path(), &entries, JsonMeta::default(), views("{{ entry|tojson }}")).unwrap();
    let text = dir.path().join("x.txt");
    export_text(&o, &text, &Default::default()).unwrap();
    let mut n = 0;
    TextSource::open(&[text], BTreeMap::new()).unwrap().for_each_record(&mut |i, rec| {
        assert_eq!(rec, Record::MDict(texts[i].0.clone()));
        assert_eq!(o.entry_raw(i as u32)?, texts[i].0.as_bytes());
        // What `tojson` writes for a script is the same data.
        let read = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
        assert_eq!(read(&o.entry_html(i as u32)?), read(&texts[i].0));
        n += 1;
        Ok(())
    }).unwrap();
    assert_eq!(n, texts.len());
}

/// Tags of the author's own stay as they are written, from the source to the page, and only where a
/// view asks for markup.
#[test]
fn markup_stays_as_it_is_written() {
    let dir = tempdir::Dir::new("json-markup");
    let own = "<handwriting data-word='字' DATA-n=\\\"a>b\\\">\\n  <canvas id=strokeCanvas></canvas>走</handwriting> & <x-Note hidden>go</x-Note><script>if(a<b)hid()</script>";
    let body = format!("{{ \"m\": \"{own}\" }}");
    let html = own.replace("\\\"", "\"").replace("\\n", "\n");
    let json = |markup: &[&str]| JsonMeta { markup: markup.iter().map(|s| s.to_string()).collect(), ..Default::default() };
    let (as_markup, _) = build(dir.path(), &[("a", &body)], json(&["/m"]), views("{{ entry.m|markup }}")).unwrap();
    assert_eq!(as_markup.entry_html(0).unwrap(), html);
    assert_eq!(as_markup.entry_raw(0).unwrap(), format!("{{\"m\":\"{own}\"}}").as_bytes());
    // Search reads the text between the tags, not values, scripts or names.
    let text = as_markup.entry_text(0).unwrap();
    assert_eq!(text.split_whitespace().collect::<Vec<_>>(), ["走", "&", "go"]);
    // Another view changes neither the entry nor its hash.
    let other = tempdir::Dir::new("json-markup-text");
    let (as_text, _) = build(other.path(), &[("a", &body)], json(&["/m"]), views("{{ entry.m }}<script>f({{ entry.m|tojson }})</script>")).unwrap();
    let page = as_text.entry_html(0).unwrap();
    assert!(page.starts_with("&lt;handwriting data-word=&#39;字&#39;") && page.matches("<").count() == 2 && page.matches("</script").count() == 1, "{page}");
    assert_eq!(as_text.entry_hash(0).unwrap(), as_markup.entry_hash(0).unwrap());
}

/// A number is compared by its value, but stored, hashed and shown with the author's characters.
#[test]
fn numbers_stay_as_they_are_written() {
    let dir = tempdir::Dir::new("json-numbers");
    let written = ["1.10", "1.1", "1.100", "11e-1", "1e3", "1000", "1E+3", "10", "-0", "0.10000000000000000001", "12345678901234567890123"];
    let bodies: Vec<String> = written.iter().map(|n| format!("{{ \"n\" : {n} }}")).collect();
    let words: Vec<String> = (0..written.len()).map(|i| format!("w{i:02}")).collect();
    let entries: Vec<(&str, &str)> = words.iter().zip(&bodies).map(|(w, b)| (w.as_str(), b.as_str())).collect();
    let (compares, _) = build(dir.path(), &entries, JsonMeta::default(), views("{{ entry.n }} {{ entry.n == 1.1 }} {{ entry.n > 2 }} {{ entry.n == 1e3 }}")).unwrap();
    let other = tempdir::Dir::new("json-numbers-plain");
    let (plain, _) = build(other.path(), &entries, JsonMeta::default(), views("{{ entry.n }}")).unwrap();
    let mut hashes = Vec::new();
    for (i, n) in written.iter().enumerate() {
        let id = i as u32;
        assert_eq!(compares.entry_raw(id).unwrap(), format!("{{\"n\":{n}}}").as_bytes());
        assert_eq!(compares.entry_html(id).unwrap(), format!("{n} {} {} {}", i < 4, (4..8).contains(&i) || i == 10, (4..7).contains(&i)));
        assert_eq!(plain.entry_html(id).unwrap(), *n);
        // What a view does with a number changes no hash.
        assert_eq!(compares.entry_hash(id).unwrap(), plain.entry_hash(id).unwrap());
        hashes.push(compares.entry_hash(id).unwrap());
    }
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), written.len(), "equal values written another way are other entries");

    // A comparison without an answer stops the build, and names the entry and the line.
    let e = build(dir.path(), &[("a", "{\"n\":2}"), ("b", "{\"n\":\"2\"}")], JsonMeta::default(), views("<p>\n{{ entry.n > 1.5 }}")).err().unwrap();
    let e = format!("{e:#}");
    assert!(e.contains("entry \"b\"") && e.contains("a text and a number have no order") && e.contains("entry.html:2"), "{e}");
}

#[test]
fn what_a_build_refuses() {
    let dir = tempdir::Dir::new("json-refused");
    let fine = [("a", "{\"t\":\"x\"}")];
    build(dir.path(), &fine, JsonMeta::default(), views("{{ entry.t }}")).unwrap();
    let before = std::fs::read(dir.path().join("t.odix")).unwrap();
    let list = |s: &str| vec![s.to_owned()];
    let both = JsonMeta { markup: list("/t"), words: list("/*"), ..Default::default() };
    let markup = JsonMeta { markup: list("/t"), ..Default::default() };
    let pointer = JsonMeta { words: list("t"), ..Default::default() };
    for (body, json, view, want) in [
        ("{\n  \"t\": \"x\",\n}", &JsonMeta::default(), "x", "line 3, column 1"),
        ("[1]", &JsonMeta::default(), "x", "must be an object"),
        ("<b>x</b>", &JsonMeta::default(), "x", "must be an object"),
        ("{\"t\":\"x\"}", &both, "x", "/t is in markup"),
        ("{\"t\":\"<script>\"}", &markup, "x", "<script> isn't closed"),
        ("{\"t\":\"x\"}", &pointer, "x", "must start with /"),
        ("{\"t\":\"x\"}", &JsonMeta::default(), "{{ entry.no }}", "entry.html:1"),
        ("{\"t\":\"x\"}", &JsonMeta::default(), "{{ entry.t|safe }}", "the filter safe"),
        ("{\"t\":\"x\"}", &JsonMeta::default(), "{% include 'entry.html' %}", "recursion"),
    ] {
        let e = format!("{:#}", build(dir.path(), &[("a", "{\"t\":\"x\"}"), ("bad one", body)], json.clone(), views(view)).err().unwrap_or_else(|| panic!("{body} was built")));
        assert!(e.contains(want) && (want.contains("filter") || want.contains("must start") || e.contains("entry \"")), "{body}: {e}");
    }
    assert_eq!(std::fs::read(dir.path().join("t.odix")).unwrap(), before, "the old file stays");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temporary files are left");

    // The first 20 wrong entries are named in their order, whatever is wrong with them.
    let many: Vec<String> = (0..200).map(|i| format!("w{i:03}")).collect();
    let bodies = |wrong: std::ops::Range<usize>| -> Vec<(&str, &str)> {
        many.iter().enumerate().map(|(i, w)| (w.as_str(), if !wrong.contains(&i) { "{\"t\":\"x\"}" } else { ["{}", "{\"t\":}", "{\"t\":[]}"][i % 3] })).collect()
    };
    let error = |wrong| format!("{:#}", build(dir.path(), &bodies(wrong), JsonMeta::default(), views("{{ entry.t }}")).err().unwrap());
    let named = |e: &str| e.lines().filter_map(|l| Some(l.split_once("entry \"")?.1.split_once('"')?.0.to_owned())).collect::<Vec<_>>();
    for _ in 0..5 {
        let e = error(3..150);
        assert!(e.contains("the first 20:"), "{e}");
        assert_eq!(named(&e), many[3..23], "{e}");
    }
    let e = error(7..10);
    assert!(e.contains("3 entries are wrong:") && e.contains("line 1, column 6"), "{e}");
    assert_eq!(named(&e), many[7..10], "{e}");
    assert_eq!(named(&error(199..200)), many[199..], "one");

    let unused = JsonMeta { no_search: list("/id"), words: list("/t"), ..Default::default() };
    let (_, r) = build(dir.path(), &fine, unused, views("x")).unwrap();
    assert_eq!(r.build.remarks, ["no_search has \"/id\", which names nothing in any entry"]);
}

/// Every row of the table in the design: what became of the entries of one build in the next.
#[test]
fn an_entry_is_found_again() {
    let dir = tempdir::Dir::new("json-identity");
    let old = [("run", "{\"n\":1}"), ("gray", "{\"see\":\"colour\"}"), ("grey", "{\"see\":\"colour\"}"), ("lead", "{\"n\":\"metal\"}"), ("lead", "{\"n\":\"first\"}"), ("same", "{}"), ("same", "{}"), ("walk", "{\"w\":1}"), ("case", "{}")];
    let new = [("run", "{\"n\":2}"), ("gray", "{ \"see\": \"colour\" }"), ("grey", "{\"see\":\"colour\"}"), ("lead", "{\"n\":\"new\"}"), ("lead", "{\"n\":\"metal\"}"), ("lead", "{\"n\":\"first\"}"), ("same", "{}"), ("same", "{}"), ("Walk", "{\"w\":1}"), ("case", "{\"x\":1}"), ("case", "{\"x\":2}")];
    let (a, _) = build(&dir.path().join("a"), &old, JsonMeta::default(), views("x")).unwrap();
    let (b, _) = build(&dir.path().join("b"), &new, JsonMeta::default(), views("{{ headword }}")).unwrap();
    let entries = |o: &Odix, w: &str| -> Vec<u32> { (0..o.entry_count()).filter(|&id| o.headword(id).unwrap() == w).collect() };
    let r = |w: &str, n: usize| a.entry_ref(entries(&a, w)[n]).unwrap();
    for id in 0..a.entry_count() {
        assert_eq!(a.find_entry(&a.entry_ref(id).unwrap()).unwrap(), Found::Found(id));
    }
    assert_eq!((r("same", 1).occurrence, r("same", 1).hint, r("lead", 1).occurrence, r("lead", 1).hint), (1, 1, 0, 1));
    for (word, n, want) in [
        ("gray", 0, Found::Found(entries(&b, "gray")[0])),
        ("grey", 0, Found::Found(entries(&b, "grey")[0])),
        ("lead", 0, Found::Found(entries(&b, "lead")[1])),
        ("lead", 1, Found::Found(entries(&b, "lead")[2])),
        ("same", 1, Found::Found(entries(&b, "same")[1])),
        ("run", 0, Found::Changed(entries(&b, "run")[0])),
        ("case", 0, Found::Changed(entries(&b, "case")[0])),
        // Another headword, though the key is the same.
        ("walk", 0, Found::Gone),
    ] {
        assert_eq!(b.find_entry(&r(word, n)).unwrap(), want, "{word} {n}");
    }
    // One of two equal entries is gone, and one that changed had a place that isn't there any more.
    let (c, _) = build(&dir.path().join("c"), &[("same", "{}"), ("lead", "{\"n\":3}")], JsonMeta::default(), views("x")).unwrap();
    assert_eq!(c.find_entry(&r("same", 1)).unwrap(), Found::Found(entries(&c, "same")[0]));
    assert_eq!(c.find_entry(&r("lead", 1)).unwrap(), Found::Changed(entries(&c, "lead")[0]));
}

fn patch(file: &Path, name: &str, text: &str, o: &MergeOptions) -> anyhow::Result<MergeReport> {
    let p = file.with_file_name(name);
    std::fs::write(&p, text)?;
    merge(file, &[p], o, &mut |w| panic!("{w}"))
}

fn lines(changes: &[serde_json::Value]) -> String {
    changes.iter().map(|c| format!("{c}\n")).collect()
}

/// The entries of a headword as they are stored, in the file's order.
fn stored(o: &Odix, word: &str) -> Vec<String> {
    (0..o.entry_count()).filter(|&id| o.headword(id).unwrap() == word).map(|id| o.entry_source(id).unwrap()).collect()
}

/// A merge makes the same file as a build of the source with the changes made by hand, whether the
/// changes come as JSON Lines or as source text. So nothing else in the file changes.
#[test]
fn a_merge_equals_a_build_of_the_changed_source() {
    let dir = tempdir::Dir::new("json-merge");
    let source = std::fs::read_to_string(data().join("words.txt")).unwrap().replace("\r\n", "\n");
    let bare = "{ \"senses\": [ { \"id\": \"b-1\", \"definition\": \"with \\u003cb>nothing</b>\", \"frequency\": 1.10 } ] }";
    let added = "{\n  \"senses\": []\n}";
    let records: Vec<&str> = source.split_inclusive("</>\n").collect();
    let of = |w: &str| *records.iter().find(|r| r.starts_with(&format!("{w}\n"))).unwrap();
    // `jog` is deleted, `bare` changed, `amble` added, and `ran` leads to it.
    let by_hand = source.replacen(of("jog"), "", 1).replacen(of("bare"), &format!("bare\n{bare}\n</>\n"), 1).replacen(of("ran"), "", 1) + &format!("amble\n{added}\n</>\nran\n@@@LINK=amble\n</>\n");
    for e in ["", ".meta.json", ".views", ".templates"] {
        let (from, to) = (data().join(format!("words{}", if e.is_empty() { ".txt" } else { e })), dir.path().join(format!("w{}", if e.is_empty() { ".txt" } else { e })));
        if from.is_dir() {
            std::fs::create_dir(&to).unwrap();
            for f in std::fs::read_dir(&from).unwrap().map(|f| f.unwrap()) {
                std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
            }
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
    std::fs::write(dir.path().join("w.txt"), by_hand).unwrap();
    let (want, _) = build_text(&dir.path().join("w.txt"), &dir.path().join("want"), |_| {});

    let (o, _) = words(&dir.path().join("hashes"));
    let hash = |w: &str| o.entry_hash(ids(&o, w)[0]).unwrap();
    let changes = lines(&[
        serde_json::json!({"op": "delete", "headword": "jog", "base_hash": hash("jog")}),
        serde_json::json!({"op": "replace", "headword": "bare", "json": bare, "base_hash": hash("bare"), "index": 7}),
        serde_json::json!({"op": "add", "headword": "amble", "json": added}),
        serde_json::json!({"op": "unlink", "key": "ran"}),
        serde_json::json!({"op": "redirect", "key": "ran", "target": "amble"}),
    ]);
    let text = format!("jog\n@@@DELETE\n</>\nbare\n{bare}\n</>\namble\n{added}\n</>\nran\n@@@LINK=amble\n</>\n");
    for (name, changes) in [("p.jsonl", &changes), ("p.txt", &text)] {
        let (_, r) = words(&dir.path().join(name.replace('.', "-")));
        let file = r.odix_path;
        let mut mo = MergeOptions::default();
        mo.convert.settings.level = 3;
        let m = patch(&file, name, changes, &mo).unwrap();
        assert_eq!((m.replaced, m.added, m.deleted, m.not_found.len(), m.conflicts.len()), (1, 1, 1, 0, 0), "{m:?}");
        let got = Odix::open(&file).unwrap();
        got.verify().unwrap();
        let differ: Vec<String> = want.sections.iter().zip(&got.sections).filter(|(x, y)| (x.kind, x.checksum) != (y.kind, y.checksum)).map(|(x, _)| x.name()).collect();
        assert_eq!((differ, got.sections.len()), (vec!["META".to_owned()], want.sections.len()), "{name}");
        let meta = |o: &Odix| {
            let mut m = serde_json::to_value(&o.meta).unwrap();
            m["source"].as_object_mut().unwrap().remove("merges");
            m.as_object_mut().unwrap().remove("modified");
            m
        };
        assert_eq!((meta(&got), got.header.uuid), (meta(&want), want.header.uuid));
        (0..got.entry_count()).for_each(|id| got.check_entry(id).unwrap());
    }
}

/// Many edits at once, made from what the file says of its entries, reach just these entries: also
/// where several are equal and others of the headword were changed or deleted before.
#[test]
fn random_edits_reach_their_entries() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) as usize % n
    };
    for round in 0..12 {
        let dir = tempdir::Dir::new("json-random-edits");
        let names: Vec<String> = (0..300).map(|_| format!("w{}", next(60))).collect();
        let texts = ["{}", "{\"a\":1}", "{\"a\":1.0}", "{\"a\":[\"x y\"]}"];
        let entries: Vec<(&str, &str)> = names.iter().map(|w| (w.as_str(), texts[next(texts.len())])).collect();
        let (o, r) = build(dir.path(), &entries, JsonMeta::default(), views("{{ entry|tojson }}")).unwrap();
        let mut want: Vec<(String, Option<String>)> = (0..o.entry_count()).map(|id| (o.headword(id).unwrap(), Some(o.entry_source(id).unwrap()))).collect();
        let mut order: Vec<u32> = (0..o.entry_count()).collect();
        (1..order.len()).rev().for_each(|i| order.swap(i, next(i + 1)));
        let mut changes = Vec::new();
        for &id in &order[..next(300)] {
            let e = o.entry_ref(id).unwrap();
            // The new text is often the text that another entry has or had.
            let new = (next(3) > 0).then(|| texts[next(texts.len())]);
            changes.push(match new {
                Some(t) => serde_json::json!({"op": "replace", "headword": e.headword, "json": t.replace(':', " : "), "base_hash": e.hash, "index": e.hint}),
                None => serde_json::json!({"op": "delete", "headword": e.headword, "base_hash": e.hash.to_uppercase(), "index": e.hint}),
            });
            want[id as usize].1 = new.map(str::to_owned);
        }
        for _ in 0..next(5) {
            changes.insert(next(changes.len() + 1), serde_json::json!({"op": "add", "headword": "w7", "json": "{\"new\":true}"}));
            want.push(("w7".into(), Some("{\"new\":true}".into())));
        }
        drop(o);
        let m = patch(&r.odix_path, "p.jsonl", &lines(&changes), &MergeOptions::default()).unwrap();
        assert!(m.conflicts.is_empty() && m.not_found.is_empty(), "{round}: {m:?}");
        let o = Odix::open(&r.odix_path).unwrap();
        for w in 0..60 {
            let w = format!("w{w}");
            let want: Vec<&String> = want.iter().filter(|x| x.0 == w).filter_map(|x| x.1.as_ref()).collect();
            assert_eq!(stored(&o, &w).iter().collect::<Vec<_>>(), want, "{round}: {w}");
        }
    }
}

#[test]
fn which_entry_a_change_means() {
    let dir = tempdir::Dir::new("json-targets");
    let entries = [("run", "{\"a\":1}"), ("run", "{\"a\":2}"), ("run", "{\"a\":2}"), ("Run", "{\"a\":1}"), ("sprint", "@@@LINK=run"), ("jog", "{}"), ("run", "@@@LINK=jog")];
    let h = |s: &str| odix_core::reader::hash_of(s.as_bytes());
    let run = |change: serde_json::Value, force: bool| {
        let (_, r) = build(dir.path(), &entries, JsonMeta::default(), views("x")).unwrap();
        let m = patch(&r.odix_path, "p.jsonl", &lines(&[change]), &MergeOptions { force, ..Default::default() }).unwrap();
        let o = Odix::open(&r.odix_path).unwrap();
        (stored(&o, "run").join(" "), stored(&o, "Run").join(" "), m)
    };
    let replace = |hash: Option<&str>, index: Option<usize>| {
        let mut c = serde_json::json!({"op": "replace", "headword": "run", "json": "{ \"n\": 0 }"});
        hash.into_iter().for_each(|x| c["base_hash"] = h(x).into());
        index.into_iter().for_each(|n| c["index"] = n.into());
        c
    };
    let (one, two, gone) = (Some("{\"a\":1}"), Some("{\"a\":2}"), Some("{\"a\":3}"));
    let same = "{\"a\":1} {\"a\":2} {\"a\":2}";
    for (hash, index, normal, forced) in [
        // Without a hash as for every dictionary: all entries, or the one in that place.
        (None, None, "{\"n\":0} {\"n\":0} {\"n\":0}", None),
        (None, Some(1), "{\"a\":1} {\"n\":0} {\"a\":2}", None),
        // Its hash finds an entry wherever it is.
        (one, None, "{\"n\":0} {\"a\":2} {\"a\":2}", None),
        (one, Some(2), "{\"n\":0} {\"a\":2} {\"a\":2}", None),
        (one, Some(9), "{\"n\":0} {\"a\":2} {\"a\":2}", None),
        // Of two equal ones the place chooses.
        (two, Some(1), "{\"a\":1} {\"n\":0} {\"a\":2}", None),
        (two, Some(2), "{\"a\":1} {\"a\":2} {\"n\":0}", None),
        (two, Some(0), same, Some("{\"a\":1} {\"n\":0} {\"a\":2}")),
        (two, None, same, Some("{\"a\":1} {\"n\":0} {\"n\":0}")),
        // It changed since. By force, the one in its place.
        (gone, Some(1), same, Some("{\"a\":1} {\"n\":0} {\"a\":2}")),
        (gone, None, same, Some("{\"n\":0} {\"n\":0} {\"n\":0}")),
    ] {
        let (got, other, m) = run(replace(hash, index), false);
        assert_eq!((got.as_str(), other.as_str(), m.conflicts.len()), (normal, "{\"a\":1}", usize::from(forced.is_some())), "{hash:?} {index:?} {m:?}");
        let (got, other, m) = run(replace(hash, index), true);
        assert_eq!((got.as_str(), other.as_str(), m.conflicts.len()), (forced.unwrap_or(normal), "{\"a\":1}", 0), "by force: {hash:?} {index:?}");
    }
    let (_, _, m) = run(replace(two, None), false);
    assert!(m.conflicts[0].contains("2 of its entries have this text"), "{m:?}");
    // Nothing is looked for under another spelling when the change says which text it means.
    let mut c = replace(one, None);
    c["headword"] = "RUN".into();
    let (got, _, m) = run(c, false);
    assert_eq!((got.as_str(), m.not_found), (same, vec!["replace \"RUN\"".to_owned()]));

    // Deleting one of several leaves the headword and the redirects from and to it.
    let delete = |hash: &str| serde_json::json!({"op": "delete", "headword": "run", "base_hash": h(hash)});
    let (got, _, m) = run(delete("{\"a\":1}"), false);
    assert_eq!((got.as_str(), m.deleted, m.redirects_removed), ("{\"a\":2} {\"a\":2}", 1, 0));
    let (got, _, m) = run(serde_json::json!({"op": "delete", "headword": "run"}), false);
    assert_eq!((got.as_str(), m.deleted, m.redirects_removed), ("", 3, 1));
}

#[test]
fn what_a_merge_refuses() {
    let dir = tempdir::Dir::new("json-merge-refused");
    let json = JsonMeta { markup: vec!["/m".into()], ..Default::default() };
    let (o, r) = build(dir.path(), &[("a", "{\"t\":\"x\"}"), ("b", "{\"t\":\"y\"}"), ("c", "@@@LINK=a")], json, views("{{ entry.t }}{{ entry.m|default('')|markup }}")).unwrap();
    let hash = o.entry_hash(0).unwrap();
    drop(o);
    let file = r.odix_path;
    let before = std::fs::read(&file).unwrap();
    let change = |op: &str, word: &str, field: &str, text: &str| serde_json::json!({"op": op, "headword": word, field: text});
    let force = MergeOptions { force: true, ..Default::default() };

    // HTML stops it, as notes do, also where nothing would be found and by force.
    for (op, word) in [("replace", "a"), ("add", "a"), ("note-before", "a"), ("note-after", "gnu")] {
        for o in [&MergeOptions::default(), &force, &MergeOptions { dry_run: true, ..Default::default() }] {
            let e = patch(&file, "p.jsonl", &lines(&[change("delete", "b", "x", ""), change(op, word, "html", "<b>x</b>")]), o).unwrap_err().to_string();
            assert!(e.contains(&format!("HTML for {word:?}")) && e.contains("entries are JSON") && e.contains("nothing written"), "{e}");
        }
    }
    // Wrong entries are conflicts that say where, and the other changes are made without them.
    let wrong = [
        ("{\n \"t\": 1,}", "line 2, column 9"), ("[]", "must be an object"), ("{}", "entry.html:1"), ("{\"t\":{}}", "entry.html:1"), ("{\"t\":\"\",\"m\":\"<b>\"}", "<b>"), ("<b>x</b>", "must be an object"),
    ];
    for (op, o) in [("replace", &MergeOptions::default()), ("add", &MergeOptions::default()), ("replace", &force)] {
        std::fs::write(&file, &before).unwrap();
        let mut c: Vec<_> = wrong.iter().map(|(j, _)| change(op, "a", "json", j)).collect();
        c.push(change("replace", "b", "json", "{\"t\":\"new\"}"));
        let m = patch(&file, "p.jsonl", &lines(&c), o).unwrap();
        assert_eq!((m.replaced, m.added, m.conflicts.len(), m.wrong), (1, 0, wrong.len(), wrong.len()));
        for (c, (_, want)) in m.conflicts.iter().zip(&wrong) {
            assert!(c.starts_with(&format!("{op} \"a\": the new entry is wrong: ")) && c.contains(want), "{want}: {c}");
        }
        let o = Odix::open(&file).unwrap();
        assert_eq!((stored(&o, "a"), stored(&o, "b")), (vec!["{\"t\":\"x\"}".to_owned()], vec!["{\"t\":\"new\"}".to_owned()]));
        assert_eq!(o.lookup("c").unwrap()[0].entry_id, 0);
    }
    std::fs::write(&file, &before).unwrap();
    // In source text, a headword with a wrong entry keeps all it had.
    let text = "a\n{\"t\":\"1\"}\n</>\na\n{\"t\":}\n</>\nb\n{\n\"t\": \"2\"\n}\n</>\nc\n@@@LINK=b\n</>\n";
    let strict = MergeOptions { strict: true, ..Default::default() };
    let e = patch(&file, "p.txt", text, &strict).unwrap_err().to_string();
    assert!(e.contains("1 conflicts") && std::fs::read(&file).unwrap() == before, "{e}");
    let m = patch(&file, "p.txt", text, &MergeOptions::default()).unwrap();
    assert_eq!((m.replaced, m.added, m.deleted, m.wrong), (1, 0, 0, 1), "{m:?}");
    let o = Odix::open(&file).unwrap();
    assert_eq!((stored(&o, "a"), stored(&o, "b"), o.lookup("c").unwrap()[0].entry_id), (vec!["{\"t\":\"x\"}".to_owned()], vec!["{\"t\":\"2\"}".to_owned()], 1));
    assert_eq!(o.entry_hash(0).unwrap(), hash);
    drop(o);

    // JSON is refused by every other type, with the file as it was.
    for format in ["Html", "Markdown", "Text"] {
        let src = Texts(vec![("a".into(), "x".into())], BTreeMap::from([("Format".to_owned(), format.to_owned())]));
        let file = convert_source(&src, "h", &ResourcePlan::Sources(vec![]), dir.path(), &Options::default()).unwrap().odix_path;
        let before = std::fs::read(&file).unwrap();
        for o in [&MergeOptions::default(), &force] {
            let e = patch(&file, "p.jsonl", &lines(&[change("replace", "a", "json", "{}")]), o).unwrap_err().to_string();
            assert!(e.contains("JSON for \"a\"") && e.contains("aren't JSON"), "{e}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
}

mod tempdir {
    use std::path::{Path, PathBuf};

    /// A folder under the system temp folder, deleted on drop.
    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new(tag: &str) -> Dir {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("odix-test-{}-{n}-{}", std::process::id(), tag.len()));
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
