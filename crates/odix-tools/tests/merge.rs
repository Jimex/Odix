//! What a merge does with a patch in dictionaries of each content type.

use std::path::{Path, PathBuf};

use odix_core::{ContentType, Odix};
use odix_tools::convert::{convert_source, Options, ResourcePlan};
use odix_tools::merge::{merge, MergeOptions, MergeReport};
use odix_tools::source_text::TextSource;

/// A dictionary from MDict source text, with what its header says of the content type.
fn build(dir: &Path, header: &[(&str, &str)], entries: &[(&str, &str)]) -> PathBuf {
    let txt = dir.join("x.txt");
    std::fs::write(&txt, entries.iter().map(|(k, t)| format!("{k}\n{t}\n</>\n")).collect::<String>()).unwrap();
    let src = TextSource::open(&[txt], header.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()).unwrap();
    convert_source(&src, "x", &ResourcePlan::Keep(vec![]), dir, &Options::default()).unwrap().odix_path
}

fn run(odix: &Path, name: &str, patch: &str, o: &MergeOptions) -> anyhow::Result<MergeReport> {
    let p = odix.with_file_name(name);
    std::fs::write(&p, patch).unwrap();
    merge(odix, &[p], o, &mut |w| panic!("{w}"))
}

/// Merges JSON Lines and gives the report.
fn json(odix: &Path, changes: &[serde_json::Value]) -> MergeReport {
    run(odix, "p.jsonl", &changes.iter().map(|c| format!("{c}\n")).collect::<String>(), &MergeOptions::default()).unwrap()
}

fn html(odix: &Path, word: &str) -> Vec<String> {
    let o = Odix::open(odix).unwrap();
    o.lookup(word).unwrap().iter().map(|h| o.entry_html(h.entry_id).unwrap()).collect()
}

fn change(op: &str, word: &str, html: &str) -> serde_json::Value {
    serde_json::json!({"op": op, "headword": word, "html": html})
}

const MARKDOWN: &[(&str, &str)] = &[("Format", "Markdown")];

#[test]
fn html_takes_html() {
    let dir = tempdir::Dir::new();
    let x = build(dir.path(), &[], &[("cat", "a cat"), ("dog", "a dog")]);
    let r = json(&x, &[change("replace", "cat", "<p>a\n\n*small* `1`</p>"), change("add", "emu", "<b>a bird</b>"), change("note-before", "dog", "<i>1</i>"), change("note-after", "dog", "<i>2</i>")]);
    assert_eq!((r.replaced, r.added, r.noted, r.conflicts.len()), (1, 1, 2, 0));
    assert_eq!((html(&x, "cat"), html(&x, "emu"), html(&x, "dog")), (vec!["<p>a\n\n*small* `1`</p>".into()], vec!["<b>a bird</b>".into()], vec!["<i>1</i>a dog<i>2</i>".into()]));
}

#[test]
fn compact_html_takes_html_without_markers() {
    let dir = tempdir::Dir::new();
    let x = build(dir.path(), &[("Compact", "Yes"), ("StyleSheet", "1\n<b>\n</b>\n")], &[("cat", "`1`a cat"), ("dog", "`1`a dog"), ("emu", "`1`an emu")]);
    let changes = [change("replace", "cat", "<i>small</i>"), change("replace", "dog", "press `1` twice"), change("add", "fox", "`1`"), change("note-after", "emu", "&#96;1&#96;"), change("note-before", "emu", "`1`")];
    let r = json(&x, &changes);
    assert_eq!((r.replaced, r.added, r.noted, r.conflicts.len()), (1, 0, 1, 3), "{:?}", r.conflicts);
    assert!(r.conflicts[0].starts_with("replace \"dog\"") && r.conflicts.iter().all(|c| c.contains("style marker")), "{:?}", r.conflicts);
    assert_eq!((html(&x, "cat"), html(&x, "dog"), html(&x, "fox").len()), (vec!["<i>small</i>".into()], vec!["<b>a dog</b>".into()], 0));
    assert_eq!(Odix::open(&x).unwrap().meta.content, ContentType::HtmlCompact);

    let r = run(&x, "p.jsonl", &changes[1].to_string(), &MergeOptions { force: true, ..Default::default() }).unwrap();
    assert_eq!((r.replaced, html(&x, "dog")), (1, vec!["press <b> twice</b>".into()]));
}

#[test]
fn markdown_takes_html_that_it_leaves_alone() {
    let dir = tempdir::Dir::new();
    let x = build(dir.path(), MARKDOWN, &[("ant", "**one**"), ("bee", "two"), ("cat", "three")]);
    let page = "<h1>Cat</h1>\n<p>*one* <a href=\"entry://ant\">2</a></p>\n\n<ul>\n<li>x</li>\n</ul>";
    let r = json(&x, &[
        change("replace", "ant", "<b>A small</b> animal."),
        change("replace", "cat", &format!("\n    {page}\n")),
        change("add", "dog", "<img src=\"dog.png\">"),
        // Markdown would make two paragraphs of it, a block of code, and emphasis.
        change("replace", "bee", "<p>a\n\nb</p>"),
        change("add", "bee", "<div>\n<p>a</p>\n\n    <p>b</p>\n</div>"),
        change("note-after", "bee", "<b>2</b>*3*4"),
    ]);
    assert_eq!((r.replaced, r.added, r.noted, r.conflicts.len()), (2, 1, 0, 3), "{:?}", r.conflicts);
    assert!(r.conflicts[0].starts_with("replace \"bee\"") && r.conflicts.iter().all(|c| c.contains("Markdown would change")), "{:?}", r.conflicts);
    assert_eq!((html(&x, "ant"), html(&x, "bee")), (vec!["<p><b>A small</b> animal.</p>\n".into()], vec!["<p>two</p>\n".into()]));
    assert_eq!((html(&x, "cat"), html(&x, "dog")), (vec![page.replace("\n\n", "\n")], vec!["<img src=\"res://dog.png\">".into()]));

    // Strict, nothing is written; by force the change is made as it is.
    let (before, bad) = (std::fs::read(&x).unwrap(), change("replace", "bee", "<p>a\n\nb</p>").to_string());
    let e = run(&x, "p.jsonl", &bad, &MergeOptions { strict: true, ..Default::default() }).unwrap_err();
    assert!(e.to_string().contains("1 conflicts") && std::fs::read(&x).unwrap() == before, "{e}");
    assert_eq!(run(&x, "p.jsonl", &bad, &MergeOptions { force: true, ..Default::default() }).unwrap().replaced, 1);
    assert_eq!(html(&x, "bee"), ["<p>a\n<p>b</p></p>\n"]);
}

#[test]
fn markdown_notes_are_blocks_of_their_own() {
    let dir = tempdir::Dir::new();
    let x = build(dir.path(), MARKDOWN, &[("heading", "# One"), ("list", "- one\n- two"), ("code", "```\none\n```"), ("open", "```\none"), ("link", "[a][b]\n\n[b]: url"), ("twice", "**one**")]);
    let words = ["heading", "list", "code", "twice"];
    let old: Vec<String> = words.iter().map(|w| html(&x, w).remove(0)).collect();
    let mut changes: Vec<_> = words.iter().flat_map(|w| [change("note-before", w, "<p>first</p>"), change("note-after", w, " <i>last</i>")]).collect();
    changes.extend([change("note-after", "twice", "<p>very last</p>"), change("note-before", "twice", "<p>very first</p>")]);
    // The code block never ends, and the note's `[b]` would become a link.
    changes.extend([change("note-after", "open", "<p>x</p>"), change("note-after", "link", "<i>see</i> [b]")]);
    let r = json(&x, &changes);
    assert_eq!((r.noted, r.conflicts.len()), (10, 2), "{:?}", r.conflicts);
    assert!(r.conflicts[0].starts_with("note \"open\"") && r.conflicts[1].starts_with("note \"link\""), "{:?}", r.conflicts);
    for (w, old) in words.iter().zip(old).take(3) {
        assert_eq!(html(&x, w), [format!("<p>first</p>\n{old}<p><i>last</i></p>\n")], "{w}");
    }
    assert_eq!(html(&x, "twice"), ["<p>very first</p>\n<p>first</p>\n<p><strong>one</strong></p>\n<p><i>last</i></p>\n<p>very last</p>"]);
}

#[test]
fn plain_text_refuses_html() {
    let dir = tempdir::Dir::new();
    let x = build(dir.path(), &[("Format", "Text")], &[("cat", "a < b"), ("dog", "a dog"), ("kitty", "@@@LINK=cat")]);
    let before = std::fs::read(&x).unwrap();
    for op in ["replace", "add", "note-before", "note-after"] {
        // Also when the change would find nothing, with others that have no HTML, by force and in a dry run.
        for (word, o) in [("cat", MergeOptions::default()), ("gnu", MergeOptions { force: true, ..Default::default() }), ("cat", MergeOptions { dry_run: true, ..Default::default() })] {
            let patch = format!("{}\n{}\n", r#"{"op":"delete","headword":"dog"}"#, change(op, word, "<b>A small</b> animal."));
            let e = run(&x, "p.jsonl", &patch, &o).unwrap_err().to_string();
            assert!(e.contains("plain text") && e.contains(word) && e.contains("source text"), "{op}: {e}");
        }
    }
    assert_eq!(std::fs::read(&x).unwrap(), before);
    let mut files: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
    files.sort();
    assert_eq!(files, ["p.jsonl", "x.odix", "x.txt"], "nothing else was made");

    // Changes without HTML are fine.
    let r = json(&x, &[serde_json::json!({"op": "delete", "headword": "dog"}), serde_json::json!({"op": "unlink", "key": "kitty"}), serde_json::json!({"op": "redirect", "key": "puss", "target": "cat"})]);
    assert_eq!((r.deleted, r.redirects_removed, r.redirects_added), (1, 1, 1));
    assert_eq!((html(&x, "puss"), html(&x, "dog").len()), (vec!["a &lt; b".into()], 0));
}

/// Source text holds what the dictionary holds, so it is never looked at for HTML.
#[test]
fn source_text_is_of_the_dictionary_s_own_type() {
    let compact: &[(&str, &str)] = &[("Compact", "Yes"), ("StyleSheet", "1\n<b>\n</b>\n")];
    for (header, text, shown) in [
        (&[][..], "<b>a</b>", "<b>a</b>"),
        (compact, "`1`a", "<b>a</b>"),
        (MARKDOWN, "*a*\n\n- b", "<p><em>a</em></p>\n<ul>\n<li>b</li>\n</ul>\n"),
        (&[("Format", "Text")], "a <b>\n\n*c*", "a &lt;b&gt;<br>\n<br>\n*c*"),
    ] {
        let dir = tempdir::Dir::new();
        let x = build(dir.path(), header, &[("cat", "old"), ("dog", "`1`dog"), ("emu", "emu")]);
        let r = run(&x, "p.txt", &format!("cat\n{text}\n</>\nfox\n{text}\n</>\ndog\n@@@DELETE\n</>\n"), &MergeOptions::default()).unwrap();
        assert_eq!((r.replaced, r.added, r.deleted, r.conflicts.len()), (1, 1, 1, 0));
        assert_eq!((html(&x, "cat"), html(&x, "fox"), html(&x, "dog").len()), (vec![shown.to_owned()], vec![shown.to_owned()], 0));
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
            let p = std::env::temp_dir().join(format!("odix-merge-{}-{n}", std::process::id()));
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
