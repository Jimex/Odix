//! The `odix-cli` command: convert, info, verify and res run as a user would run them.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/data")
}

fn odix(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_odix-cli")).args(args).output().expect("running odix-cli")
}

fn ok(args: &[&str]) -> String {
    let o = odix(args);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "odix {args:?} failed:\n{out}\n{}", String::from_utf8_lossy(&o.stderr));
    out
}

fn fails(args: &[&str]) -> String {
    let o = odix(args);
    assert!(!o.status.success(), "odix {args:?} should have failed");
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Test_Link.mdx (with redirects) copied into `dir` and converted next to itself.
fn converted(dir: &Path) -> (PathBuf, PathBuf) {
    let mdx = dir.join("Test_Link.mdx");
    std::fs::copy(data().join("Test_Link.mdx"), &mdx).unwrap();
    ok(&["convert", s(&mdx), "--level", "3", "--no-resources"]);
    let o = dir.join("Test_Link.odix");
    assert!(o.is_file());
    (mdx, o)
}

#[test]
fn convert_info_verify() {
    let dir = tempdir::Dir::new("cli-convert");
    let (mdx, o) = converted(dir.path());

    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["format"], "ODIX 1.0");
    assert!(v["entries"].as_u64().unwrap() > 0);
    assert!(v["sections"].as_array().unwrap().iter().any(|x| x["name"] == "KEYS"));
    assert_eq!(v["meta"]["normalization"]["name"], "odix-norm-1");
    assert!(ok(&["info", s(&o)]).contains("ODIX 1.0"));

    let out = ok(&["verify", s(&o), "--against", s(&mdx)]);
    assert!(out.contains("variant keys checked") && out.trim_end().ends_with("OK"), "{out}");
    ok(&["verify", s(&o), "--quick"]);

    // An x.user folder beside the MDX becomes the USER section.
    let ud = dir.path().join("Test_Link.user");
    std::fs::create_dir_all(&ud).unwrap();
    std::fs::write(ud.join("note.txt"), "mine").unwrap();
    let out = ok(&["convert", s(&mdx), "--level", "3", "--no-resources", "--force"]);
    assert!(out.contains("User data from") && out.contains("user data           1 items"), "{out}");
    assert_eq!(odix(&["user", "get", s(&o), "note.txt"]).stdout, b"mine");
}

/// `odix-cli convert`: keys lose only the characters given with --strip-chars; the MDX's
/// StripKey is reported and ignored, its KeyCaseSensitive followed.
#[test]
fn convert_key_rules() {
    let dir = tempdir::Dir::new("cli-keyrules");
    let run = |name: &str, extra: &[&str]| -> (String, serde_json::Value) {
        let w = dir.path().join(format!("{name}{}", extra.len()));
        std::fs::create_dir_all(&w).unwrap();
        let mdx = w.join(format!("{name}.mdx"));
        std::fs::copy(data().join(format!("{name}.mdx")), &mdx).unwrap();
        let mut args = vec!["convert", s(&mdx), "--level", "3", "--no-resources"];
        args.extend_from_slice(extra);
        let out = ok(&args);
        let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&mdx.with_extension("odix")), "--json"])).unwrap();
        (out, v["meta"]["normalization"].clone())
    };
    let (out, n) = run("StripKey", &[]);
    assert!(out.contains("MDX StripKey        Yes (ignored"), "{out}");
    assert!(out.contains("KeyCaseSensitive No (followed)"), "{out}");
    assert_eq!((&n["strip_chars"], &n["strip_marks"], &n["casefold"]), (&serde_json::json!([]), &serde_json::json!(false), &serde_json::json!("full")), "{n}");

    let (_, n) = run("StripKey", &["--strip-chars", "-_'’"]);
    assert_eq!(n["strip_chars"], serde_json::json!(["-", "_", "'", "’"]), "{n}");
    assert_eq!(n["strip_marks"], false);

    let (out, n) = run("NoStripKey", &["--casefold", "none"]);
    assert!(out.contains("(overridden by --casefold)"), "{out}");
    assert_eq!(n["casefold"], "none");
}

/// One KEYS index: entries sharing a key are all found, the one spelled as typed first;
/// a key the characters would empty is kept whole; dangling redirects get hints only.
#[test]
fn shared_keys_ranking_and_fallbacks() {
    let dir = tempdir::Dir::new("cli-ranking");
    let d = dir.path();
    let txt = d.join("rank.txt");
    std::fs::write(
        &txt,
        concat!(
            "email
<p>email</p>
</>
",
            "e-mail
<p>e-mail</p>
</>
",
            "E-Mail
<p>E-Mail</p>
</>
",
            "insight
<p>insight</p>
</>
",
            "in/within sight
<p>in/within sight</p>
</>
",
            "in sight
@@@LINK=in/within sight
</>
",
            "-
<p>dash</p>
</>
",
            "o.k.
<p>o.k.</p>
</>
",
            "okay
@@@LINK=OK
</>
",
        ),
    )
    .unwrap();
    let o = d.join("rank.odix");
    let out = ok(&["build", s(&txt), "-o", s(&o), "--level", "3", "--strip-chars", "-/ "]);
    assert!(out.contains("empty-key fallbacks 1"), "{out}");
    assert!(out.contains("redirect hints      1 dangling"), "{out}");
    assert!(out.contains("okay → OK: only \"o.k.\" matches"), "{out}");
    let heads = |w: &str| -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(&ok(&["lookup", s(&o), w, "--json"])).unwrap();
        v.as_array().unwrap().iter().map(|x| x["headword"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(heads("e-mail"), ["e-mail", "E-Mail", "email"]);
    assert_eq!(heads("email"), ["email", "E-Mail", "e-mail"]);
    assert_eq!(heads("E-MAIL"), ["E-Mail", "e-mail", "email"]);
    assert_eq!(heads("insight"), ["insight", "in/within sight"]);
    assert_eq!(heads("in sight"), ["in/within sight", "insight"]);
    assert_eq!(heads("-"), ["-"]);
    assert_eq!(heads("okay"), Vec::<String>::new());
    // Periods are not ignored unless listed.
    assert_eq!(heads("ok"), Vec::<String>::new());
    assert_eq!(heads("O.K."), ["o.k."]);
    // The word list shows redirect spellings, as the app does.
    let v: serde_json::Value = serde_json::from_str(&ok(&["lookup", s(&o), "in s", "--prefix", "10", "--json"])).unwrap();
    let rows: Vec<&str> = v.as_array().unwrap().iter().map(|x| x["display"].as_str().unwrap()).collect();
    assert_eq!(rows, ["insight", "in sight"], "{v}");
}

#[test]
fn verify_finds_a_damaged_file() {
    let dir = tempdir::Dir::new("cli-damaged");
    let (_, o) = converted(dir.path());
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    let blks = v["sections"].as_array().unwrap().iter().find(|x| x["name"] == "BLKS").unwrap();
    let at = (blks["offset"].as_u64().unwrap() + blks["length"].as_u64().unwrap() / 2) as usize;
    let mut raw = std::fs::read(&o).unwrap();
    raw[at] ^= 0xff;
    std::fs::write(&o, raw).unwrap();
    let out = fails(&["verify", s(&o)]);
    assert!(out.contains("BLKS"), "{out}");
}

#[test]
fn resource_packages() {
    let dir = tempdir::Dir::new("cli-res");
    let d = dir.path();
    let (_, o) = converted(d);

    let src = d.join("src");
    std::fs::create_dir_all(src.join("img")).unwrap();
    std::fs::write(src.join("style.css"), "b{color:red}").unwrap();
    std::fs::write(src.join("img").join("Pic.PNG"), [137u8, 80, 78, 71]).unwrap();

    // --for: <name>.res.zip beside the ODIX file, with its UUID.
    let out = ok(&["res", "pack", s(&src), "--for", s(&o)]);
    let zip = d.join("Test_Link.res.zip");
    assert!(zip.is_file() && out.contains("2 files"), "{out}");
    let listed: serde_json::Value = serde_json::from_str(&ok(&["res", "list", s(&zip), "--json"])).unwrap();
    let mut names: Vec<&str> = listed.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["img/Pic.PNG", "style.css"]);
    ok(&["res", "verify", s(&zip), "--for", s(&o)]);
    assert!(ok(&["info", s(&o)]).contains("UUID matches"));
    ok(&["verify", s(&o)]);

    // No overwrite without --force; a ZIP with another UUID fails the check.
    fails(&["res", "pack", s(&src), "--for", s(&o)]);
    let other = d.join("other.zip");
    ok(&["res", "pack", s(&src), "-o", s(&other), "--uuid", "00000000-0000-0000-0000-000000000000"]);
    assert!(fails(&["res", "verify", s(&other), "--for", s(&o)]).contains("does NOT match"));

    // Earlier sources win; the ZIP is a source too.
    let src2 = d.join("src2");
    std::fs::create_dir_all(&src2).unwrap();
    std::fs::write(src2.join("style.css"), "b{color:blue}").unwrap();
    std::fs::write(src2.join("new.js"), "1").unwrap();
    let merged = d.join("merged.zip");
    let out = ok(&["res", "pack", s(&src2), s(&zip), "-o", s(&merged)]);
    assert!(out.contains("3 files") && out.contains("1 duplicates"), "{out}");
    let x = d.join("x");
    ok(&["res", "extract", s(&merged), "-o", s(&x)]);
    assert_eq!(std::fs::read_to_string(x.join("style.css")).unwrap(), "b{color:blue}");
    assert!(x.join("img").join("Pic.PNG").is_file());
}

/// An MDX whose resources are in `<name>.res.zip` (as MDict readers allow, in place of the MDD):
/// convert packs that ZIP's files with the loose files into a new `<name>.res.zip`, and an ODIX
/// file whose META lists no ZIP finds `<name>.res.zip`, or the older `<name>.zip`, beside it.
#[test]
fn res_zip_beside_the_mdx() {
    let dir = tempdir::Dir::new("cli-reszip");
    let d = dir.path();
    let src = d.join("src");
    std::fs::create_dir_all(src.join("img")).unwrap();
    std::fs::write(src.join("img").join("pic.png"), [137u8, 80, 78, 71]).unwrap();
    let mdx = d.join("Test_Link.mdx");
    std::fs::copy(data().join("Test_Link.mdx"), &mdx).unwrap();
    let res = d.join("Test_Link.res.zip");
    ok(&["res", "pack", s(&src), "-o", s(&res)]);
    std::fs::write(d.join("Test_Link.css"), "b{color:red}").unwrap();

    ok(&["convert", s(&mdx), "--level", "3"]);
    let o = d.join("Test_Link.odix");
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["meta"]["resources"][0], "Test_Link.res.zip");
    assert!(!d.join("Test_Link.zip").exists());
    let listed: serde_json::Value = serde_json::from_str(&ok(&["res", "list", s(&res), "--json"])).unwrap();
    let mut names: Vec<&str> = listed.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["Test_Link.css", "img/pic.png"]);
    ok(&["res", "verify", s(&res), "--for", s(&o)]);

    // No ZIP in META: <name>.res.zip first, then <name>.zip.
    let bare = d.join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    let (_, o) = converted(&bare);
    let found = |o: &Path| -> String {
        let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(o), "--json"])).unwrap();
        v["resource_zips"][0]["path"].as_str().unwrap_or_default().to_owned()
    };
    assert_eq!(found(&o), "");
    ok(&["res", "pack", s(&src), "-o", s(&bare.join("Test_Link.zip"))]);
    assert!(found(&o).ends_with("Test_Link.zip"), "{}", found(&o));
    ok(&["res", "pack", s(&src), "--for", s(&o)]);
    assert!(found(&o).ends_with("Test_Link.res.zip"), "{}", found(&o));
}

#[test]
fn extract_leaves_out_unsafe_names() {
    let dir = tempdir::Dir::new("cli-unsafe");
    let d = dir.path();
    let zip_path = d.join("evil.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        for name in ["../escape.txt", "ok/fine.txt", "C:/abs.txt"] {
            z.start_file(name, opt).unwrap();
            z.write_all(b"x").unwrap();
        }
        z.finish().unwrap();
    }
    let out = d.join("out");
    let text = ok(&["res", "extract", s(&zip_path), "-o", s(&out)]);
    assert!(text.contains("1 files written") && text.contains("2 unsafe names"), "{text}");
    assert!(out.join("ok").join("fine.txt").is_file());
    assert!(!d.join("escape.txt").exists());
}

/// Every test dictionary: convert, export, build from the export (settings from the
/// .meta.json beside it), export again: the two exports are the same text.
#[test]
fn export_and_build_round_trip() {
    let dir = tempdir::Dir::new("cli-roundtrip");
    let d = dir.path();
    let mut names: Vec<PathBuf> = std::fs::read_dir(data()).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "mdx")).collect();
    names.sort();
    assert_eq!(names.len(), 7);
    for (i, mdx) in names.iter().enumerate() {
        let w = d.join(i.to_string());
        std::fs::create_dir_all(&w).unwrap();
        let copy = w.join(mdx.file_name().unwrap());
        std::fs::copy(mdx, &copy).unwrap();
        ok(&["convert", s(&copy), "--level", "3", "--no-resources"]);
        let a = copy.with_extension("odix");
        let txt = w.join("a.txt");
        ok(&["export", s(&a), "-o", s(&txt)]);
        let b = w.join("b.odix");
        ok(&["build", s(&txt), "-o", s(&b), "--level", "3"]);
        let txt2 = w.join("b.txt");
        ok(&["export", s(&b), "-o", s(&txt2)]);
        assert_eq!(std::fs::read_to_string(&txt).unwrap(), std::fs::read_to_string(&txt2).unwrap(), "{}", mdx.display());
        let (ia, ib): (serde_json::Value, serde_json::Value) =
            (serde_json::from_str(&ok(&["info", s(&a), "--json"])).unwrap(), serde_json::from_str(&ok(&["info", s(&b), "--json"])).unwrap());
        assert_eq!((&ia["entries"], &ia["keys"]), (&ib["entries"], &ib["keys"]), "{}", mdx.display());
        for k in ["title", "content", "normalization", "compact_styles"] {
            assert_eq!(ia["meta"][k], ib["meta"][k], "{} {k}", mdx.display());
        }
        ok(&["verify", s(&b)]);
    }
}

#[test]
fn build_from_source_text() {
    let dir = tempdir::Dir::new("cli-build");
    let d = dir.path();
    let txt = d.join("mini.txt");
    std::fs::write(
        &txt,
        concat!(
            "apple\r\n<link rel=\"stylesheet\" href=\"mini.css\"><b>apple</b> <a href=\"sound://snd/apple.mp3\">♪</a><img src=\"img/apple.png\">\r\n</>\r\n",
            "Apples\r\n@@@LINK=apple\r\n</>\r\n",
            "café\r\n<link rel=\"stylesheet\" href=\"mini.css\"><b>café</b> see <a href=\"entry://apple\">apple</a>\r\n</>\r\n",
        ),
    )
    .unwrap();
    let res = d.join("res");
    std::fs::create_dir_all(res.join("img")).unwrap();
    std::fs::write(res.join("mini.css"), "b{color:red}").unwrap();
    std::fs::write(res.join("img").join("apple.png"), [137u8, 80, 78, 71]).unwrap();

    let out = ok(&["build", s(&txt), "--title", "Mini", "--strip-chars", "-", "--languages", "en,fr", "--resources", s(&res)]);
    assert!(out.contains("0 lookup failures") && out.contains("1 redirects"), "{out}");
    let o = d.join("mini.odix");
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["meta"]["title"], "Mini");
    assert_eq!(v["meta"]["languages"], serde_json::json!(["en", "fr"]));
    assert_eq!(v["meta"]["normalization"]["strip_marks"], false);
    assert_eq!(v["meta"]["normalization"]["strip_chars"], serde_json::json!(["-"]));
    assert_eq!(v["entries"], 2);
    assert_eq!(v["resource_zips"][0]["uuid_matches"], true);
    ok(&["verify", s(&o)]);
    // Without --force the file is kept.
    assert!(fails(&["build", s(&txt)]).contains("--force"));

    // Export: head links back in every entry, source links restored, the redirect kept.
    let back = d.join("back.txt");
    ok(&["export", s(&o), "-o", s(&back)]);
    let t = std::fs::read_to_string(&back).unwrap();
    assert!(t.contains("apple\r\n<link rel=\"stylesheet\" href=\"mini.css\"><b>apple</b> <a href=\"sound://snd/apple.mp3\">♪</a><img src=\"img/apple.png\">\r\n</>\r\n"), "{t}");
    assert!(t.contains("Apples\r\n@@@LINK=apple\r\n</>\r\n"), "{t}");
    let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("back.meta.json")).unwrap()).unwrap();
    assert_eq!((&meta["title"], &meta["strip_chars"]), (&serde_json::json!("Mini"), &serde_json::json!(["-"])));
}

/// `odix-cli build --templates`: the parts are stored as given (links rewritten), entries stay
/// as written, placeholders are filled on the page, and export, build and merge keep them apart.
#[test]
fn build_with_given_templates() {
    let dir = tempdir::Dir::new("cli-templates");
    let d = dir.path();
    let txt = d.join("pets.txt");
    std::fs::write(&txt, "cat\nA small **pet**.\n</>\ndog\nA loyal *pet*.\n</>\nkitty\n@@@LINK=cat\n</>\n").unwrap();
    let tpl = d.join("tpl");
    std::fs::create_dir_all(&tpl).unwrap();
    std::fs::write(tpl.join("page_head.html"), "\u{feff}<link rel=\"stylesheet\" href=\"pets.css\">\r\n").unwrap();
    std::fs::write(tpl.join("body_header.html"), "<h1>{{dict_title}}</h1>\n").unwrap();
    std::fs::write(tpl.join("entry_header.html"), "<article id=\"{{anchor}}\"><h2>{{headword}}</h2>\n").unwrap();
    std::fs::write(tpl.join("entry_footer.html"), "</article>\n").unwrap();
    let res = d.join("res");
    std::fs::create_dir_all(&res).unwrap();
    std::fs::write(res.join("pets.css"), "h2{}").unwrap();

    // The folder must have a part, and templates can't be both given and switched off.
    let empty = d.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(fails(&["build", s(&txt), "--templates", s(&empty)]).contains("none of the template files"));
    assert!(fails(&["build", s(&txt), "--templates", s(&tpl), "--no-templates"]).contains("--no-templates"));

    let out = ok(&["build", s(&txt), "--format", "markdown", "--title", "Pets & Co", "--templates", s(&tpl), "--resources", s(&res)]);
    assert!(out.contains("templates           given") && out.contains("0 body mismatches"), "{out}");
    let o = d.join("pets.odix");
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["templates"]["page_head"], "<link rel=\"stylesheet\" href=\"res://pets.css\">");
    assert_eq!(v["templates"]["entry_header"], "<article id=\"{{anchor}}\"><h2>{{headword}}</h2>");
    assert_eq!(v["templates"]["body_footer"], "");
    assert_eq!(v["meta"]["source"]["templates"], "given");
    let page = ok(&["lookup", s(&o), "kitty", "--page"]);
    assert!(page.contains("<link rel=\"stylesheet\" href=\"res://pets.css\"></head>"), "{page}");
    assert!(page.contains("<h1>Pets &amp; Co</h1>"), "{page}");
    assert!(page.contains("<article id=\"e0\"><h2>cat</h2><p>A small <strong>pet</strong>.</p>\n</article>"), "{page}");
    // The default output is the entry as text, in its entry header and footer.
    let text = ok(&["lookup", s(&o), "kitty"]);
    assert!(text.contains("cat  (by a variant key)  base_hash ") && text.contains("          cat\n\n          A small pet.\n"), "{text}");
    let v: serde_json::Value = serde_json::from_str(&ok(&["lookup", s(&o), "dog", "--json"])).unwrap();
    assert_eq!(v[0]["text"], "dog\n\nA loyal pet.");
    let brief = ok(&["lookup", s(&o), "dog", "--brief"]);
    assert!(brief.contains("dog  base_hash ") && !brief.contains("loyal"), "{brief}");
    let missing = ok(&["lookup", s(&o), "do"]);
    assert!(missing.contains("\"do\" not found") && missing.contains("nearby: dog"), "{missing}");

    // Export writes the entries bare and the parts to back.templates, which build finds.
    let back = d.join("back.txt");
    ok(&["export", s(&o), "-o", s(&back)]);
    let t = std::fs::read_to_string(&back).unwrap();
    assert!(t.contains("cat\r\nA small **pet**.\r\n</>\r\n"), "{t}");
    let bt = d.join("back.templates");
    assert_eq!(std::fs::read_to_string(bt.join("page_head.html")).unwrap(), "<link rel=\"stylesheet\" href=\"pets.css\">\n");
    assert!(!bt.join("body_footer.html").exists());
    let again = d.join("again.odix");
    let out = ok(&["build", s(&back), "-o", s(&again), "--resources", s(&res)]);
    assert!(out.contains("Templates from") && out.contains("0 body mismatches"), "{out}");
    assert_eq!(ok(&["lookup", s(&again), "cat", "--page"]), ok(&["lookup", s(&o), "cat", "--page"]));

    // A merge keeps them as they are.
    let patch = d.join("patch.txt");
    std::fs::write(&patch, "dog\nA *very* loyal pet.\n</>\n").unwrap();
    ok(&["merge", s(&o), s(&patch), "--no-backup"]);
    let page = ok(&["lookup", s(&o), "dog", "--page"]);
    assert!(page.contains("<h2>dog</h2><p>A <em>very</em> loyal pet.</p>\n</article>"), "{page}");
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["meta"]["source"]["templates"], "given");
    assert_eq!(v["templates"]["entry_footer"], "</article>");
}

#[test]
fn custom_meta_is_kept() {
    let dir = tempdir::Dir::new("cli-custom");
    let d = dir.path();
    let txt = d.join("words.txt");
    std::fs::write(&txt, "alpha\nThe first letter.\n</>\nbeta\nThe second letter.\n</>\n").unwrap();
    // <source>.meta.json carries the author's own properties into META.
    std::fs::write(
        d.join("words.meta.json"),
        r#"{"title": "Words", "content": "text", "casefold": "full",
            "custom": {"edition": 3, "publisher": {"id": "x-42", "tags": ["a", "b"]}}}"#,
    )
    .unwrap();
    ok(&["build", s(&txt)]);
    let o = d.join("words.odix");
    let custom = |f: &Path| -> serde_json::Value {
        let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(f), "--json"])).unwrap();
        v["meta"]["custom"].clone()
    };
    let want = serde_json::json!({"edition": 3, "publisher": {"id": "x-42", "tags": ["a", "b"]}});
    assert_eq!(custom(&o), want);
    assert!(ok(&["info", s(&o)]).contains(r#"  custom        {"edition":3,"#));

    // Export writes it to the settings file, and build from it, --like and a merge keep it.
    let back = d.join("back.txt");
    ok(&["export", s(&o), "-o", s(&back)]);
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("back.meta.json")).unwrap()).unwrap();
    assert_eq!(m["custom"], want);
    let again = d.join("again.odix");
    ok(&["build", s(&back), "-o", s(&again)]);
    assert_eq!(custom(&again), want);
    let like = d.join("like.odix");
    let plain = d.join("plain.txt");
    std::fs::write(&plain, "gamma\nThe third letter.\n</>\n").unwrap();
    ok(&["build", s(&plain), "-o", s(&like), "--like", s(&o)]);
    assert_eq!(custom(&like), want);
    let patch = d.join("patch.txt");
    std::fs::write(&patch, "gamma\nThe third letter.\n</>\n").unwrap();
    ok(&["merge", s(&o), s(&patch), "--no-backup"]);
    assert_eq!(custom(&o), want);

    // Without it, META has no custom key, and a settings file can't make it anything but an object.
    let none = d.join("none.txt");
    std::fs::write(&none, "delta\nThe fourth letter.\n</>\n").unwrap();
    ok(&["build", s(&none)]);
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&d.join("none.odix")), "--json"])).unwrap();
    assert!(v["meta"].get("custom").is_none(), "{v}");
    std::fs::write(d.join("bad.meta.json"), r#"{"title": "Bad", "content": "text", "casefold": "full", "custom": [1]}"#).unwrap();
    let bad = d.join("bad.txt");
    std::fs::write(&bad, "x\ny\n</>\n").unwrap();
    assert!(fails(&["build", s(&bad)]).contains("bad.meta.json"));
}

#[test]
fn user_data() {
    let dir = tempdir::Dir::new("cli-user");
    let d = dir.path();
    let txt = d.join("words.txt");
    std::fs::write(&txt, "alpha\nThe first letter.\n</>\nbeta\nThe second letter.\n</>\n").unwrap();
    let ud = d.join("mine");
    std::fs::create_dir_all(ud.join("idx/deep")).unwrap();
    let big = "row,value\n".repeat(20_000).into_bytes();
    let mut x = 0x9e3779b97f4a7c15u64;
    let noise: Vec<u8> = (0..4096).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    std::fs::write(ud.join("big.csv"), &big).unwrap();
    std::fs::write(ud.join("idx/deep/noise.bin"), &noise).unwrap();
    std::fs::write(ud.join("empty"), b"").unwrap();

    let out = ok(&["build", s(&txt), "--user-data", s(&ud)]);
    assert!(out.contains("user data           3 items"), "{out}");
    let o = d.join("words.odix");
    assert!(ok(&["info", s(&o)]).contains("user data     3 items"));
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["format"], "ODIX 1.0");
    assert!(v["sections"].as_array().unwrap().iter().any(|x| x["name"] == "USER"));
    let l: serde_json::Value = serde_json::from_str(&ok(&["user", "list", s(&o), "--json"])).unwrap();
    let names: Vec<&str> = l.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["big.csv", "empty", "idx/deep/noise.bin"]);
    assert_eq!(l[0]["compressed"], true);
    assert_eq!(l[2]["compressed"], false);
    assert!(l[0]["stored"].as_u64().unwrap() < 10_000);
    let got = d.join("got.csv");
    ok(&["user", "get", s(&o), "big.csv", "-o", s(&got)]);
    assert_eq!(std::fs::read(&got).unwrap(), big);
    let o2 = odix(&["user", "get", s(&o), "idx/deep/noise.bin"]);
    assert!(o2.status.success());
    assert_eq!(o2.stdout, noise);
    assert!(fails(&["user", "get", s(&o), "nope"]).contains("no user data item"));
    assert!(ok(&["verify", s(&o)]).contains("3 user data items OK"));
    // The entries are as without it.
    assert!(ok(&["lookup", s(&o), "beta"]).contains("The second letter."));

    // Export writes the items to words-back.user, which build finds again.
    let back = d.join("back.txt");
    ok(&["export", s(&o), "-o", s(&back)]);
    assert_eq!(std::fs::read(d.join("back.user/big.csv")).unwrap(), big);
    assert_eq!(std::fs::read(d.join("back.user/idx/deep/noise.bin")).unwrap(), noise);
    let again = d.join("again.odix");
    let out = ok(&["build", s(&back), "-o", s(&again)]);
    assert!(out.contains("User data from"), "{out}");
    let section = |p: &Path| -> Vec<u8> {
        let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(p), "--json"])).unwrap();
        let sec = v["sections"].as_array().unwrap().iter().find(|x| x["name"] == "USER").unwrap().clone();
        let (off, len) = (sec["offset"].as_u64().unwrap() as usize, sec["length"].as_u64().unwrap() as usize);
        std::fs::read(p).unwrap()[off..off + len].to_vec()
    };
    let first = section(&o);
    assert_eq!(section(&again), first);

    // --like and a merge keep the section as it is.
    let like = d.join("like.odix");
    let plain = d.join("plain.txt");
    std::fs::write(&plain, "gamma\nThe third letter.\n</>\n").unwrap();
    ok(&["build", s(&plain), "-o", s(&like), "--like", s(&o)]);
    assert_eq!(section(&like), first);
    let patch = d.join("patch.txt");
    std::fs::write(&patch, "gamma\nThe third letter.\n</>\n").unwrap();
    ok(&["merge", s(&o), s(&patch), "--no-backup"]);
    assert_eq!(section(&o), first);
    assert!(ok(&["lookup", s(&o), "gamma"]).contains("third"));

    // Without it there is no USER section; a missing folder is an error.
    let none = d.join("none.txt");
    std::fs::write(&none, "delta\nThe fourth letter.\n</>\n").unwrap();
    ok(&["build", s(&none)]);
    assert!(ok(&["user", "list", s(&d.join("none.odix"))]).contains("no user data"));
    assert!(fails(&["build", s(&none), "-o", s(&d.join("x.odix")), "--user-data", s(&d.join("missing"))]).contains("not found"));
}

#[test]
fn build_compact_and_text() {
    let dir = tempdir::Dir::new("cli-compact");
    let d = dir.path();
    let txt = d.join("c.txt");
    std::fs::write(&txt, "one\n`1`first`2` line\n</>\ntwo\n`1`second`2`\n</>\n").unwrap();
    let css = d.join("c.style.txt");
    std::fs::write(&css, "1\n<b>\n</b>\n2\n<i>\n</i>\n").unwrap();
    ok(&["build", s(&txt), "--stylesheet", s(&css)]);
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&d.join("c.odix")), "--json"])).unwrap();
    assert_eq!(v["meta"]["content"], "html-compact");
    assert_eq!(v["meta"]["compact_styles"]["1"], serde_json::json!(["<b>", "</b>"]));

    let plain = d.join("p.txt");
    std::fs::write(&plain, "word\nline one\nline two\n</>\n").unwrap();
    ok(&["build", s(&plain), "--format", "text"]);
    let back = d.join("p2.txt");
    ok(&["export", s(&d.join("p.odix")), "-o", s(&back)]);
    assert_eq!(std::fs::read_to_string(&back).unwrap(), "word\r\nline one\nline two\r\n</>\r\n");

    let bad = d.join("bad.txt");
    std::fs::write(&bad, b"w\n\xb4\xca\n</>\n").unwrap();
    assert!(fails(&["build", s(&bad)]).contains("not UTF-8"));
}

/// A small dictionary for the merge tests: a head link, homographs, a redirect and a resource.
fn merge_base(d: &Path) -> PathBuf {
    let txt = d.join("base.txt");
    std::fs::write(
        &txt,
        concat!(
            "bank\n<link rel=\"stylesheet\" href=\"d.css\">bank (river)\n</>\n",
            "bank\n<link rel=\"stylesheet\" href=\"d.css\">bank (money)\n</>\n",
            "cat\n<link rel=\"stylesheet\" href=\"d.css\">a cat <img src=\"cat.png\">\n</>\n",
            "dog\n<link rel=\"stylesheet\" href=\"d.css\">a dog\n</>\n",
            "kitty\n@@@LINK=cat\n</>\n",
        ),
    )
    .unwrap();
    let res = d.join("res");
    std::fs::create_dir_all(&res).unwrap();
    std::fs::write(res.join("d.css"), "b{}").unwrap();
    std::fs::write(res.join("cat.png"), [1u8, 2, 3]).unwrap();
    let o = d.join("base.odix");
    ok(&["build", s(&txt), "--level", "3", "--resources", s(&res)]);
    o
}

fn lookup(o: &Path, w: &str) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(&ok(&["lookup", s(o), w, "--json", "--html"])).unwrap();
    v.as_array().unwrap().clone()
}

fn htmls(o: &Path, w: &str) -> Vec<String> {
    lookup(o, w).iter().map(|x| x["html"].as_str().unwrap().to_owned()).collect()
}

fn uuid(o: &Path) -> String {
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(o), "--json"])).unwrap();
    v["uuid"].as_str().unwrap().to_owned()
}

#[test]
fn merge_source_text() {
    let dir = tempdir::Dir::new("cli-merge-text");
    let d = dir.path();
    let o = merge_base(d);
    let id = uuid(&o);
    let meta = |o: &Path| -> serde_json::Value { serde_json::from_str::<serde_json::Value>(&ok(&["info", s(o), "--json"])).unwrap()["meta"].clone() };
    let m0 = meta(&o);
    assert!(m0.get("modified").is_none(), "a new file has no modified date");
    let patch = d.join("p.txt");
    std::fs::write(
        &patch,
        concat!(
            "dog\n<b>a loyal dog</b> <img src=\"dog.png\">\n</>\n",
            "emu\nan emu\n</>\n",
            "puppy\n@@@LINK=dog\n</>\n",
            "kitty\n@@@DELETE\n</>\n",
        ),
    )
    .unwrap();
    let extra = d.join("extra");
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::write(extra.join("dog.png"), [9u8]).unwrap();

    let out = ok(&["merge", s(&o), s(&patch), "--level", "3", "--resources-add", s(&extra)]);
    assert!(out.contains("1 replaced, 1 added, 0 deleted") && out.contains("1 redirects added, 1 removed"), "{out}");
    assert_eq!(htmls(&o, "dog"), ["<b>a loyal dog</b> <img src=\"res://dog.png\">"]);
    assert_eq!(htmls(&o, "puppy"), htmls(&o, "dog"));
    assert_eq!(htmls(&o, "emu"), ["an emu"]);
    assert!(lookup(&o, "kitty").is_empty());
    assert_eq!(htmls(&o, "bank").len(), 2);
    // Same file identity, its ZIP has the new file and still pairs, the old file is kept.
    assert_eq!(uuid(&o), id);
    // When and from what it was made stay; the merge is dated and noted.
    let m1 = meta(&o);
    assert_eq!(m1["created"], m0["created"]);
    assert_eq!(m1["source"]["file"], m0["source"]["file"]);
    assert!(m1["modified"].as_str().unwrap().ends_with('Z'));
    let merges = m1["source"]["merges"].as_array().unwrap();
    assert_eq!(merges.len(), 1);
    assert_eq!((&merges[0]["replaced"], &merges[0]["added"], &merges[0]["patches"]), (&serde_json::json!(1), &serde_json::json!(1), &serde_json::json!(["p.txt"])));
    assert!(ok(&["info", s(&o)]).contains("(1 merges noted)"));
    assert!(d.join("base.odix.bak").is_file() && d.join("base.res.zip.bak").is_file());
    ok(&["res", "verify", s(&d.join("base.res.zip")), "--for", s(&o)]);
    assert!(ok(&["res", "list", s(&d.join("base.res.zip"))]).contains("dog.png"));
    ok(&["verify", s(&o)]);
    // Unchanged entries keep their head link (exported back in front of them).
    let back = d.join("back.txt");
    ok(&["export", s(&o), "-o", s(&back)]);
    assert!(std::fs::read_to_string(&back).unwrap().contains("cat\r\n<link rel=\"stylesheet\" href=\"d.css\">a cat"));

    // A second merge adds to the notes and keeps the created date.
    let p2 = d.join("p2.txt");
    std::fs::write(&p2, "emu\na large emu\n</>\n").unwrap();
    ok(&["merge", s(&o), s(&p2), "--level", "3"]);
    let m2 = meta(&o);
    assert_eq!(m2["created"], m0["created"]);
    assert_eq!(m2["source"]["merges"].as_array().unwrap().len(), 2);
}

#[test]
fn merge_json_lines() {
    let dir = tempdir::Dir::new("cli-merge-json");
    let d = dir.path();
    let o = merge_base(d);
    let cat_hash = lookup(&o, "cat")[0]["base_hash"].as_str().unwrap().to_owned();
    let p = d.join("p.jsonl");
    let lines = [
        serde_json::json!({"op": "replace", "headword": "cat", "html": "a new cat", "base_hash": cat_hash}),
        serde_json::json!({"op": "replace", "headword": "dog", "html": "stale edit", "base_hash": "0000000000000000"}),
        serde_json::json!({"op": "delete", "headword": "bank", "index": 1}),
        serde_json::json!({"op": "note-after", "headword": "bank", "html": "<p>note</p>"}),
        serde_json::json!({"op": "add", "headword": "bank", "html": "bank (aviation)"}),
        serde_json::json!({"op": "redirect", "key": "hound", "target": "dog"}),
        serde_json::json!({"op": "unlink", "key": "kitty"}),
        serde_json::json!({"op": "delete", "headword": "nothing"}),
    ];
    std::fs::write(&p, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();

    // A dry run and a strict run write nothing.
    let before = std::fs::read(&o).unwrap();
    let out = ok(&["merge", s(&o), s(&p), "--dry-run"]);
    assert!(out.contains("not found: delete \"nothing\"") && out.contains("conflict"), "{out}");
    assert!(fails(&["merge", s(&o), s(&p), "--strict"]).contains("--strict"));
    assert_eq!(std::fs::read(&o).unwrap(), before);
    assert!(!d.join("base.odix.bak").exists());

    let out = ok(&["merge", s(&o), s(&p), "--level", "3", "--no-backup"]);
    assert!(out.contains("1 replaced, 1 added, 1 deleted, 1 notes; 1 redirects added, 1 removed"), "{out}");
    assert!(!d.join("base.odix.bak").exists());
    assert_eq!(htmls(&o, "cat"), ["a new cat"]);
    assert_eq!(htmls(&o, "dog"), ["a dog"], "the stale edit is skipped");
    let banks = htmls(&o, "bank");
    assert_eq!(banks.len(), 2, "{banks:?}");
    assert!(banks.iter().any(|b| b == "bank (river)<p>note</p>"), "{banks:?}");
    assert!(banks.iter().any(|b| b == "bank (aviation)"), "{banks:?}");
    assert_eq!(htmls(&o, "hound"), ["a dog"]);
    assert!(lookup(&o, "kitty").is_empty());

    // --force applies the stale edit; -o writes elsewhere and leaves the file alone.
    let p2 = d.join("p2.jsonl");
    std::fs::write(&p2, lines[1].to_string()).unwrap();
    let other = d.join("other").join("copy.odix");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    ok(&["merge", s(&o), s(&p2), "--force", "-o", s(&other), "--level", "3"]);
    assert_eq!(htmls(&other, "dog"), ["stale edit"]);
    assert_eq!(htmls(&o, "dog"), ["a dog"]);
    // In another folder the resources come along, paired with the same UUID.
    assert_eq!(uuid(&other), uuid(&o));
    ok(&["res", "verify", s(&other.with_file_name("copy.res.zip")), "--for", s(&other)]);
    ok(&["verify", s(&other)]);
}

/// A newer source and another dictionary go into a project.
#[test]
fn project_update() {
    let dir = tempdir::Dir::new("cli-update");
    let source = |name: &str, records: &[(&str, &str)]| {
        let f = dir.path().join(name);
        std::fs::write(&f, records.iter().map(|(k, t)| format!("{k}\n{t}\n</>\n")).collect::<String>()).unwrap();
        f
    };
    let v1 = source("v1.txt", &[("ant", "<p>one</p>"), ("bee", "<p>two</p>"), ("cat", "<p>three</p>"), ("ants", "@@@LINK=ant")]);
    let v2 = source("v2.txt", &[("ant", "<p>1</p>"), ("bee", "<p>two</p>"), ("dog", "<p>four</p>"), ("ants", "@@@LINK=bee")]);
    let other = source("other.txt", &[("ant", "<i>insect</i>"), ("yak", "<i>hairy</i>")]);
    std::fs::write(dir.path().join("other.css"), "").unwrap();
    let p = dir.path().join("p");
    ok(&["project", "import", s(&v1), s(&p)]);
    let m = p.join("v1.odixproj");

    assert!(fails(&["project", "update", s(&m), s(&v2)]).contains("--newer"));
    let out = ok(&["project", "update", s(&m), s(&v2), "--newer", "--dry-run"]);
    assert!(out.contains("1 changed in the source: taken") && out.contains("1 new: added") && out.contains("1 not in the source any more: kept") && out.contains("ants → bee: leads to ant here") && out.contains("Nothing was changed"), "{out}");
    let info = || -> serde_json::Value { serde_json::from_str(&ok(&["project", "info", s(&m), "--json"])).unwrap() };
    assert_eq!((info()["revision"].as_u64(), info()["entries"].as_u64()), (Some(0), Some(3)));

    let j: serde_json::Value = serde_json::from_str(&ok(&["project", "update", s(&m), s(&v2), "--newer=1", "--gone", "delete", "--conflicts", "take", "--json"])).unwrap();
    assert_eq!((j["entries"]["new"].as_u64(), j["entries"]["gone"].as_u64(), j["done"]["deleted"].as_u64(), j["done"]["redirects_changed"].as_u64(), j["done"]["number"].as_i64()), (Some(1), Some(1), Some(1), Some(1), Some(2)), "{j}");
    let out = ok(&["project", "update", s(&m), s(&v2), "--newer"]);
    assert!(out.contains("were imported before, as import 2") && out.contains("There was nothing to change."), "{out}");
    let out = ok(&["project", "update", s(&m), s(&other), "--other", "--review"]);
    assert!(out.contains("1 new, for headwords that are already here: added beside them") && out.contains("Import 3: 2 added"), "{out}");
    let out = ok(&["project", "info", s(&m)]);
    assert!(out.contains("import 2   v2.txt by odix") && out.contains("newer version of import 1") && out.contains("import 3   other.txt"), "{out}");
    assert!(fails(&["project", "update", s(&m), s(&v2), "--newer=7"]).contains("no import 7"));

    // DictTango's edits, and a build of the project, say themselves what they are.
    ok(&["project", "build", s(&m), "-o", s(&dir.path().join("a"))]);
    let built = odix_core::Odix::open(dir.path().join("a/v1.odix")).unwrap();
    let hash = odix_tools::merge::entry_hash(&built, built.lookup("yak").unwrap()[0].entry_id).unwrap();
    let patch = dir.path().join("edits.jsonl");
    std::fs::write(&patch, format!("{{\"op\": \"delete\", \"headword\": \"yak\", \"base_hash\": \"{}\"}}\n{{\"op\": \"replace\", \"headword\": \"dog\", \"html\": \"<p>five</p>\"}}\n{{\"op\": \"unlink\", \"key\": \"ants\"}}\n{{\"op\": \"unlink\", \"key\": \"nobody\"}}\n", hash)).unwrap();
    let out = ok(&["project", "update", s(&m), s(&patch)]);
    assert!(out.contains("changes to its own dictionary") && out.contains("1 not in the source: deleted") && out.contains("dog: different here") && out.contains("ants → bee: the patch deletes it") && out.contains("unlink \"nobody\"") && out.contains("Import 4:"), "{out}");
    let j: serde_json::Value = serde_json::from_str(&ok(&["project", "update", s(&m), s(&patch), "--conflicts", "take", "--json"])).unwrap();
    assert_eq!((j["done"]["changed"].as_u64(), j["done"]["redirects_deleted"].as_u64()), (Some(1), Some(1)), "{j}");
    ok(&["project", "build", s(&m), "-o", s(&dir.path().join("b"))]);
    let own = dir.path().join("b/v1.odix");
    let out = ok(&["project", "update", s(&m), s(&own)]);
    assert!(out.contains("There was nothing to change."), "{out}");
    assert!(fails(&["project", "update", s(&m), s(&own), "--other"]).contains("own dictionary"));

    // Media: this folder's stylesheet is the only one so far.
    std::fs::write(dir.path().join("more.css"), "p{}").unwrap();
    let out = ok(&["project", "update", s(&m), s(&other), "--other", "--no-media"]);
    assert!(out.contains("--no-media"), "{out}");
    let out = ok(&["project", "update", s(&m), s(&other), "--other"]);
    assert!(out.contains("new media files: added") && p.join("packages/other.zip").is_file(), "{out}");
}

/// A dictionary goes from source text to a project, is checked, built twice and shown.
#[test]
fn project_import_check_build_info() {
    let dir = tempdir::Dir::new("cli-project");
    let (txt, p) = (dir.path().join("x.txt"), dir.path().join("p"));
    std::fs::write(&txt, "bank\n<img src=\"a.png\"> river\n</>\nbanks\n@@@LINK=bank\n</>\nlost\n@@@LINK=nowhere\n</>\n").unwrap();
    std::fs::write(dir.path().join("x.css"), "p{}").unwrap();
    let out = ok(&["project", "import", s(&txt), s(&p)]);
    assert!(out.contains("1 entries, 2 redirects") && out.contains("media") && out.contains("x.odixproj"), "{out}");
    assert!(fails(&["project", "import", s(&txt), s(&p)]).contains("not empty"));
    let m = p.join("x.odixproj");

    let out = fails(&["project", "check", s(&m)]);
    assert!(out.contains("lost → nowhere") && out.contains("a.png") && out.contains("2 problem(s)"), "{out}");
    std::fs::write(p.join("resources/a.png"), "png").unwrap();
    assert!(fails(&["project", "check", s(&m)]).contains("1 problem(s)"));

    let info = || -> serde_json::Value { serde_json::from_str(&ok(&["project", "info", s(&m), "--json"])).unwrap() };
    assert_eq!(info()["profiles"]["draft"]["current"], serde_json::Value::Null);
    ok(&["project", "build", s(&m)]);
    let out = ok(&["project", "build", s(&m)]);
    let odix = p.join("build/draft/2/x.odix");
    assert!(out.contains(s(&odix.components().collect::<PathBuf>())) && out.contains("lost → nowhere"), "{out}");
    let v = info();
    assert_eq!((&v["entries"], &v["redirects"], &v["imports"][0]["files"][0]), (&1.into(), &2.into(), &"x.txt".into()), "{v}");
    assert_eq!((&v["profiles"]["draft"]["current"]["number"], &v["profiles"]["release"]["current"]), (&2.into(), &serde_json::Value::Null));
    assert!(ok(&["project", "info", s(&m)]).contains("draft"));
    assert!(ok(&["verify", s(&odix)]).trim_end().ends_with("OK"));
    assert!(ok(&["lookup", s(&odix), "banks"]).contains("bank"));

    let to = dir.path().join("out");
    ok(&["project", "build", s(&m), "--profile", "release", "-o", s(&to)]);
    assert!(to.join("x.odix").is_file() && to.join("x.res.zip").is_file());
    assert!(fails(&["project", "build", s(&m), "-o", s(&to)]).contains("already exists"));
    assert!(fails(&["project", "build", s(&m), "--profile", "beta"]).contains("draft, release"));
}

/// Contents trees from a file, through build, info, verify, export, merge and --like.
#[test]
fn contents_trees() {
    let dir = tempdir::Dir::new("cli-toc");
    let d = dir.path();
    let txt = d.join("w.txt");
    std::fs::write(&txt, "cat\n<p id=\"a\">1</p>\n</>\ndog\n2\n</>\n").unwrap();
    std::fs::write(d.join("w.toc.json"), r#"{"title":"Animals","children":[{"title":"Small","children":[{"entry":"cat","anchor":"a"},{"entry":"cow"}]},{"entry":"dog","colour":"red"}]}"#).unwrap();
    let report = d.join("r.json");
    let out = ok(&["build", s(&txt), "--json", s(&report)]);
    assert!(out.contains("Contents trees from") && out.contains("1 contents tree, 4 nodes"), "{out}");
    assert!(out.contains("1 lead to nothing and became headings:\n    Animals › Small › cow") && out.contains("Animals › dog: colour"), "{out}");
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    assert_eq!((&v["toc"]["nodes"], &v["verify"]["toc_failures"]), (&4.into(), &0.into()));
    let o = d.join("w.odix");
    let trees = |o: &Path| serde_json::from_str::<serde_json::Value>(&ok(&["info", s(o), "--json"])).unwrap()["toc"].clone();
    assert_eq!(trees(&o), serde_json::json!([{ "title": "Animals", "nodes": 4 }]));
    assert!(ok(&["info", s(&o)]).contains("contents      Animals (4 nodes)"));
    assert!(ok(&["verify", s(&o), "--quick"]).contains("1 contents tree, 4 nodes OK"));

    // An author's file isn't overwritten unasked.
    std::fs::remove_file(&txt).unwrap();
    assert!(fails(&["export", s(&o)]).contains("w.toc.json exists") && !txt.exists());
    assert!(ok(&["export", s(&o), "--force"]).contains("(1 contents tree)"));

    // --like gives the trees; a file named or beside the source wins; --no-toc makes none.
    let (plain, other, x) = (d.join("plain.txt"), d.join("other.json"), d.join("x.odix"));
    std::fs::write(&plain, "cat\n3\n</>\n").unwrap();
    std::fs::write(&other, r#"{"trees":[{"title":"A","children":[{"entry":"cat"}]},{"title":"B","children":[{"title":"x"}]}]}"#).unwrap();
    ok(&["build", s(&plain), "-o", s(&x), "--like", s(&o)]);
    assert_eq!(trees(&x), trees(&o));
    ok(&["build", s(&plain), "-o", s(&x), "--like", s(&o), "--toc", s(&other), "--force"]);
    assert_eq!(trees(&x).as_array().unwrap().len(), 2);
    ok(&["build", s(&txt), "-o", s(&x), "--like", s(&o), "--no-toc", "--force"]);
    assert_eq!(trees(&x), serde_json::json!([]));
    assert!(fails(&["build", s(&plain), "-o", s(&x), "--force", "--toc", s(&d.join("none.json"))]).contains("none.json"));
    std::fs::write(&other, "{\"children\": [\n{\"title\": 1}]}").unwrap();
    assert!(fails(&["build", s(&plain), "-o", s(&x), "--force", "--toc", s(&other)]).contains("line 2"));

    // A merge that removes an entry says which node lost it.
    let patch = d.join("p.txt");
    std::fs::write(&patch, "dog\n@@@DELETE\n</>\n").unwrap();
    let out = ok(&["merge", s(&o), s(&patch), "--no-backup"]);
    assert!(out.contains("1 lead to nothing and became headings:\n    Animals › dog"), "{out}");
    assert_eq!(trees(&o)[0]["nodes"], 4);
}

/// `convert` takes the files the apps show, and `project toc` sets, writes and removes trees.
#[test]
fn contents_of_an_mdx_and_of_a_project() {
    let dir = tempdir::Dir::new("cli-toc-mdx");
    let d = dir.path();
    let (mdx, report) = (d.join("w.mdx"), d.join("r.json"));
    std::fs::copy(data().join("Test_Link.mdx"), &mdx).unwrap();
    std::fs::write(d.join("w.toc.ncx"), "<ncx><docTitle><text>Book</text></docTitle><navMap><navPoint><navLabel><text>One</text></navLabel><content src=\"no such word\"/></navPoint></navMap></ncx>").unwrap();
    let trees = |o: &Path| serde_json::from_str::<serde_json::Value>(&ok(&["info", s(o), "--json"])).unwrap()["toc"].clone();
    let (out, odix) = (d.join("o"), d.join("o/w.odix"));
    std::fs::create_dir(&out).unwrap();
    let text = ok(&["convert", s(&mdx), "-o", s(&out), "--json", s(&report)]);
    assert!(text.contains("1 contents tree, 1 node, from ") && text.contains("Book › One → \"no such word\""), "{text}");
    assert_eq!(trees(&odix), serde_json::json!([{ "title": "Book", "nodes": 1 }]));

    // A found file that is wrong is left out, and the report says so; a named one is an error.
    std::fs::write(d.join("w.toc.json"), "{").unwrap();
    let text = ok(&["convert", s(&mdx), "-o", s(&out), "--force", "--json", s(&report)]);
    assert!(text.contains("contents            left out, because") && !text.contains("0 contents trees"), "{text}");
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    assert!(v["toc"]["unreadable"].is_string() && v["toc"]["found"].as_str().unwrap().ends_with("w.toc.json"));
    assert_eq!(trees(&odix), serde_json::json!([]));
    assert!(fails(&["convert", s(&mdx), "-o", s(&out), "--force", "--toc", s(&d.join("w.toc.json"))]).contains("w.toc.json"));
    ok(&["convert", s(&mdx), "-o", s(&out), "--force", "--toc", s(&d.join("w.toc.ncx"))]);
    assert_eq!(trees(&odix)[0]["title"], "Book");
    let text = ok(&["convert", s(&mdx), "-o", s(&out), "--force", "--no-toc"]);
    assert!(!text.contains("contents  ") && trees(&odix) == serde_json::json!([]), "{text}");

    // A project.
    let (txt, p, f) = (d.join("x.txt"), d.join("p/x.odixproj"), d.join("out.json"));
    std::fs::write(&txt, "cat\n1\n</>\ndog\n<a href=\"toc://pets\">2</a>\n</>\n").unwrap();
    std::fs::write(d.join("x.toc.json"), r#"{"title":"Animals","children":[{"title":"Pets","slug":"pets","children":[{"entry":"cat"},{"entry":"cow"}]}]}"#).unwrap();
    let text = ok(&["project", "import", s(&txt), s(&d.join("p"))]);
    assert!(text.contains("1 contents tree, 3 nodes, from ") && text.contains("Animals › Pets › cow"), "{text}");
    assert!(ok(&["project", "toc", s(&p)]).contains("Animals: 3 nodes") && ok(&["project", "info", s(&p)]).contains("contents   1 contents tree, 3 nodes"));
    assert!(fails(&["project", "check", s(&p)]).contains("1 problem(s)"));
    let text = ok(&["project", "build", s(&p), "-o", s(&d.join("b"))]);
    assert!(text.contains("1 contents tree, 3 nodes") && trees(&d.join("b/x.odix"))[0]["nodes"] == 3, "{text}");
    assert!(ok(&["project", "toc", s(&p), "--set", s(&d.join("x.toc.json"))]).contains(", as before"));
    ok(&["project", "toc", s(&p), "--get", s(&f)]);
    let json = |p: &Path| serde_json::from_slice::<serde_json::Value>(&std::fs::read(p).unwrap()).unwrap();
    assert_eq!(json(&f), json(&d.join("x.toc.json")));
    assert!(fails(&["project", "toc", s(&p), "--get", s(&f)]).contains("--force"));
    assert!(fails(&["project", "toc", s(&p), "--get", s(&f), "--remove"]).contains("cannot be used with"));
    std::fs::write(&f, "{}").unwrap();
    assert!(fails(&["project", "toc", s(&p), "--set", s(&f)]).contains("--remove"));
    assert!(ok(&["project", "toc", s(&p), "--remove"]).contains("0 contents trees"));
    assert!(fails(&["project", "toc", s(&p), "--get", s(&f), "--force"]).contains("no contents trees"));
    assert!(fails(&["project", "check", s(&p)]).contains("toc://pets"), "the link leads nowhere now");
}

/// The files beside a source are found when it is named without its folder.
#[test]
fn media_beside_a_bare_file_name() {
    let dir = tempdir::Dir::new("cli-bare-name");
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_odix-cli")).args(args).current_dir(dir.path()).output().expect("running odix-cli");
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        assert!(o.status.success(), "odix {args:?} failed:\n{out}\n{}", String::from_utf8_lossy(&o.stderr));
        out
    };
    std::fs::copy(data().join("Test_Link.mdx"), dir.path().join("w.mdx")).unwrap();
    std::fs::write(dir.path().join("x.txt"), "ant\n<img src=\"a.png\">\n</>\n").unwrap();
    std::fs::write(dir.path().join("a.png"), "png").unwrap();

    run(&["convert", "w.mdx"]);
    assert!(run(&["res", "list", "w.res.zip"]).contains("a.png"));
    std::fs::remove_file(dir.path().join("w.res.zip")).unwrap();

    run(&["project", "import", "x.txt", "p"]);
    assert!(run(&["project", "check", "p/x.odixproj"]).contains("OK"), "the picture is there");
    std::fs::write(dir.path().join("b.png"), "png").unwrap();
    let out = run(&["project", "update", "p/x.odixproj", "x.txt", "--newer"]);
    assert!(out.contains("1 media files"), "{out}");
}

/// Build All builds what is marked, in order, and fails when one of them can't be built.
#[test]
fn solution_build() {
    let dir = tempdir::Dir::new("cli-solution");
    let root = dir.path();
    let mut projects = Vec::new();
    for n in ["a", "b", "c"] {
        let txt = root.join(format!("{n}.txt"));
        std::fs::write(&txt, format!("{n}\ntext\n</>\n")).unwrap();
        ok(&["project", "import", s(&txt), s(&root.join(n))]);
        let m: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join(n).join(format!("{n}.odixproj"))).unwrap()).unwrap();
        projects.push(serde_json::json!({ "id": m["project_id"], "kind": "dictionary", "path": format!("{n}/{n}.odixproj"), "group": null, "build_all": n != "b" }));
    }
    let file = root.join("s.odixsln");
    let write = |v: &serde_json::Value| std::fs::write(&file, v.to_string()).unwrap();
    let mut v = serde_json::json!({
        "format": "odix-solution", "format_version": 1, "solution_id": "0197b000-0000-7000-8000-000000000003", "name": "S",
        "projects": projects, "build_all": { "profile": "draft", "on_error": "continue" },
    });
    write(&v);
    let out = ok(&["solution", "build", s(&file)]);
    assert!(out.contains("[1/2] a/a.odixproj") && out.contains("[2/2] c/c.odixproj") && out.contains("Built 2 of 2 projects (draft)"), "{out}");
    assert!(root.join("a/build/draft/1/a.odix").is_file() && root.join("c/build/draft/1/c.odix").is_file() && !root.join("b/build").exists());
    ok(&["solution", "build", s(&file), "--profile", "release"]);
    assert!(root.join("c/build/release/1/c.odix").is_file());

    std::fs::rename(root.join("a"), root.join("away")).unwrap();
    let out = fails(&["solution", "build", s(&file)]);
    assert!(out.contains("there is no such file") && out.contains("Built 1 of 2") && out.contains("1 of 2 projects were not built"), "{out}");
    v["build_all"]["on_error"] = "stop".into();
    write(&v);
    let out = fails(&["solution", "build", s(&file)]);
    assert!(out.contains("skipped c/c.odixproj") && root.join("c/build/draft/2").is_dir() && !root.join("c/build/draft/3").exists(), "{out}");
    v["projects"] = serde_json::json!([]);
    write(&v);
    assert!(fails(&["solution", "build", s(&file)]).contains("no project"));
}

mod tempdir {
    use std::path::{Path, PathBuf};

    /// A folder under the system temp folder, deleted on drop.
    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new(tag: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("odix-cli-{}-{tag}", std::process::id()));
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

/// A project that uses a library: info names it, a build packs it, and check says what is wrong.
#[test]
fn project_with_a_library() {
    let dir = tempdir::Dir::new("cli-library");
    let root = dir.path();
    std::fs::write(root.join("x.txt"), "a\n<img src=\"a.png\">\n</>\n").unwrap();
    ok(&["project", "import", s(&root.join("x.txt")), s(&root.join("p"))]);
    let m = root.join("p/x.odixproj");
    let id = "0197b000-0000-7000-8000-00000000000b";
    std::fs::create_dir_all(root.join("shared/resources")).unwrap();
    std::fs::write(root.join("shared/resources/a.png"), "png").unwrap();
    let library = serde_json::json!({ "format": "odix-library", "format_version": 1, "library_id": id, "name": "Shared", "resources": [{ "kind": "folder", "path": "resources" }] });
    std::fs::write(root.join("shared/s.odixlib"), library.to_string()).unwrap();
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&m).unwrap()).unwrap();
    v["requires"] = serde_json::json!(["library"]);
    v["resources"] = serde_json::json!([{ "kind": "library", "path": "../shared/s.odixlib", "id": id, "only": ["a.png"] }]);
    std::fs::write(&m, v.to_string()).unwrap();

    assert!(ok(&["project", "check", s(&m)]).trim_end().ends_with("OK"));
    let out = ok(&["project", "info", s(&m)]);
    assert!(out.contains("s.odixlib (Shared, only a.png)"), "{out}");
    let info = || -> serde_json::Value { serde_json::from_str(&ok(&["project", "info", s(&m), "--json"])).unwrap() };
    let path = PathBuf::from(info()["libraries"][0]["path"].as_str().unwrap());
    assert!(path.is_absolute() && path.is_file() && !path.components().any(|c| c.as_os_str() == ".."), "{path:?}");
    ok(&["project", "build", s(&m)]);
    assert!(ok(&["res", "list", s(&root.join("p/build/draft/1/x.res.zip"))]).contains("a.png"));

    std::fs::rename(root.join("shared"), root.join("away")).unwrap();
    assert!(fails(&["project", "check", s(&m)]).contains("s.odixlib can't be used: there is no such file"));
    assert!(fails(&["project", "build", s(&m)]).contains("s.odixlib can't be used"));
    assert!(ok(&["project", "info", s(&m)]).contains("problem: "));
    assert!(info()["libraries"][0]["name"].is_null());
}

/// `@@@LINK=word#anchor`: kept by default, shown, checked, written back, and left out on request.
#[test]
fn redirect_anchors() {
    let dir = tempdir::Dir::new("cli-anchors");
    let d = dir.path();
    let txt = d.join("x.txt");
    std::fs::write(&txt, "test\n<p id=\"one\">1</p>\n</>\nc#\nx\n</>\nfirst\n@@@LINK=test#one\n</>\nsharp\n@@@LINK=c#\n</>\ngone\n@@@LINK=test#two\n</>\n").unwrap();
    let out = ok(&["build", s(&txt), "--level", "3"]);
    assert!(out.contains("2 redirects lead to a place") && out.contains("gone"), "{out}");
    let o = d.join("x.odix");
    let hit = lookup(&o, "first");
    assert_eq!((hit[0]["headword"].as_str(), hit[0]["anchor"].as_str()), (Some("test"), Some("one")));
    assert!(lookup(&o, "sharp")[0]["anchor"].is_null() && lookup(&o, "test")[0]["anchor"].is_null());
    assert!(ok(&["lookup", s(&o), "first"]).contains("at #one"));
    let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(&o), "--json"])).unwrap();
    assert_eq!(v["anchors"], 2);
    let out = ok(&["verify", s(&o)]);
    assert!(out.contains("2 redirect anchors checked"), "{out}");
    let back = d.join("back.txt");
    ok(&["export", s(&o), "-o", s(&back)]);
    assert!(std::fs::read_to_string(&back).unwrap().contains("first\r\n@@@LINK=test#one\r\n"));

    let out = ok(&["build", s(&txt), "--level", "3", "--force", "--link-anchors", "ignore"]);
    assert!(out.contains("2 left out"), "{out}");
    let hit = lookup(&o, "first");
    assert_eq!((hit[0]["headword"].as_str(), hit[0]["anchor"].is_null()), (Some("test"), true));

    let out = ok(&["project", "import", s(&txt), s(&d.join("p"))]);
    assert!(out.contains("2 of the redirects lead to a place"), "{out}");
    let out = ok(&["project", "check", s(&d.join("p/x.odixproj"))]);
    assert!(out.contains("gone → test#two"), "{out}");
}

/// Entries in JSON: the settings and views are found beside the text, and come back in an export.
#[test]
fn json_entries() {
    let dir = tempdir::Dir::new("cli-json");
    let text = data().join("../json/words.txt");
    let o = dir.path().join("words.odix");
    let out = ok(&["build", s(&text), "-o", s(&o)]);
    assert!(out.contains("Views from") && out.contains("content             Some(Json)") && out.contains("remark              1 headwords have the same entry"), "{out}");
    let out = ok(&["verify", s(&o)]);
    assert!(out.contains("12 entries decoded") && out.trim_end().ends_with("OK"), "{out}");
    let out = ok(&["info", s(&o)]);
    assert!(out.contains("JSON rules    odix-json-1, odix-view-1") && out.contains("nodes.html"), "{out}");

    let html = std::fs::read_to_string(data().join("../json/words.html")).unwrap().replace("\r\n", "\n");
    let v: serde_json::Value = serde_json::from_str(&ok(&["lookup", s(&o), "operate", "--html", "--json"])).unwrap();
    assert!(html.contains(&format!("== run\n{}\n", v[0]["html"].as_str().unwrap())) && v[0]["anchor"] == "run-v-2");
    assert!(v[0]["json"].as_str().unwrap().starts_with("{\"phonetic\":{\"uk\":"), "{v}");

    let t = dir.path().join("t.txt");
    ok(&["export", s(&o), "-o", s(&t)]);
    let again = dir.path().join("again.odix");
    ok(&["build", s(&t), "-o", s(&again)]);
    let blocks = |p: &Path| {
        let v: serde_json::Value = serde_json::from_str(&ok(&["info", s(p), "--json"])).unwrap();
        v["sections"].as_array().unwrap().iter().find(|x| x["name"] == "VIEW").unwrap()["length"].clone()
    };
    assert_eq!(blocks(&o), blocks(&again));

    // Without a settings file, the views beside the text say that it is JSON; --like has them too.
    let own = dir.path().join("own.txt");
    std::fs::write(&own, "one\n{\"a\": 1}\n</>\n").unwrap();
    std::fs::create_dir(dir.path().join("own.views")).unwrap();
    std::fs::write(dir.path().join("own.views/entry.html"), "<b>{{ entry.a }}</b>\n").unwrap();
    let html = |p: &Path, word: &str| serde_json::from_str::<serde_json::Value>(&ok(&["lookup", s(p), word, "--html", "--json"])).unwrap()[0].clone();
    ok(&["build", s(&own)]);
    let own_odix = dir.path().join("own.odix");
    assert_eq!((&html(&own_odix, "one")["html"], &html(&own_odix, "one")["json"]), (&"<b>1</b>".into(), &"{\"a\":1}".into()));
    let like = dir.path().join("like.txt");
    std::fs::write(&like, "two\n{\"a\": 2.50}\n</>\n").unwrap();
    ok(&["build", s(&like), "--like", s(&own_odix)]);
    assert_eq!(html(&dir.path().join("like.odix"), "two")["html"], "<b>2.50</b>");
    let as_text = dir.path().join("as-text.odix");
    ok(&["build", s(&own), "--format", "text", "-o", s(&as_text)]);
    let e = html(&as_text, "one");
    assert!(e.get("json").is_none() && e["html"].as_str().unwrap().contains("{&quot;a&quot;: 1}") || e["html"].as_str().unwrap().contains("{\"a\": 1}"), "{e}");
    assert!(fails(&["build", s(&own), "--format", "text", "--views", s(&dir.path().join("own.views")), "--force"]).contains("only for entries in JSON"));

    // A merge with the base_hash that lookup shows, and with an entry that the view can't show.
    let patch = dir.path().join("p.jsonl");
    let hash = html(&own_odix, "one")["base_hash"].as_str().unwrap().to_owned();
    std::fs::write(&patch, format!("{{\"op\":\"replace\",\"headword\":\"one\",\"json\":\"{{ \\\"a\\\": 1.10 }}\",\"base_hash\":\"{hash}\"}}\n{{\"op\":\"add\",\"headword\":\"new\",\"json\":\"{{}}\"}}\n")).unwrap();
    let out = ok(&["merge", s(&own_odix), s(&patch), "--no-backup"]);
    assert!(out.contains("1 replaced, 0 added") && out.contains("conflict (skipped): add \"new\": the new entry is wrong: ") && out.contains("(in entry.html:1)") && out.contains("wrong entries among the conflicts: 1"), "{out}");
    assert_eq!((&html(&own_odix, "one")["html"], &html(&own_odix, "one")["json"]), (&"<b>1.10</b>".into(), &"{\"a\":1.10}".into()));
    assert!(ok(&["verify", s(&own_odix)]).trim_end().ends_with("OK"));
    // Notes and HTML aren't for JSON.
    let (before, notes) = (std::fs::read(&own_odix).unwrap(), dir.path().join("n.jsonl"));
    std::fs::write(&notes, "{\"op\":\"note-after\",\"headword\":\"one\",\"html\":\"x\"}").unwrap();
    assert!(fails(&["merge", s(&own_odix), s(&notes), "--force"]).contains("entries are JSON; nothing written"));
    assert_eq!(std::fs::read(&own_odix).unwrap(), before);

    // An error says which entry, and where in it.
    let bad = dir.path().join("bad.txt");
    std::fs::write(&bad, "one\n{\"a\": 1}\n</>\ntwo\n{\"a\": 1,\n \"a\": 2}\n</>\n").unwrap();
    assert!(fails(&["build", s(&bad), "--format", "json"]).contains("need views"));
    let e = fails(&["build", s(&bad), "--views", s(&data().join("../json/words.views"))]);
    assert!(e.contains("entry \"two\"") && e.contains("line 2, column 2: the field \"a\" is there twice"), "{e}");

    // A project of the same source builds the same entries and views, and its check names what is wrong.
    let p = dir.path().join("project");
    let out = ok(&["project", "import", s(&t), s(&p)]);
    assert!(out.contains("views     entry.html, nodes.html, senses.html"), "{out}");
    let m = std::fs::read_dir(&p).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "odixproj")).unwrap();
    assert!(ok(&["project", "info", s(&m)]).contains("views      entry.html, nodes.html, senses.html"));
    ok(&["project", "build", s(&m)]);
    let built = std::fs::read_dir(p.join("build")).unwrap().flatten().map(|e| e.path()).flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path())).flat_map(|f| if f.is_dir() { std::fs::read_dir(f).unwrap().flatten().map(|e| e.path()).collect() } else { vec![f] }).find(|f| f.extension().is_some_and(|e| e == "odix")).unwrap();
    assert_eq!(blocks(&built), blocks(&o));
    assert_eq!(html(&built, "operate"), html(&o, "operate"));
    std::fs::write(p.join("views/schema.json"), "{\"required\": [\"nothing\"]}").unwrap();
    // It fails when there are problems, and lists them on the standard output.
    let check = || String::from_utf8(Command::new(env!("CARGO_BIN_EXE_odix-cli")).args(["project", "check", s(&m)]).output().unwrap().stdout).unwrap();
    let out = check();
    assert!(out.contains("12 entries don't fit views/schema.json"), "{out}");
    std::fs::remove_file(p.join("views/senses.html")).unwrap();
    let out = check();
    assert!(out.contains("  views: ") && out.contains("senses.html"), "{out}");
}
