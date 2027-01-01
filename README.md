# ODIX

English · [简体中文](README.zh-CN.md)

ODIX (Open Dictionary Index & Text) is an open, high-performance dictionary format designed for fast indexing and structured text storage. A dictionary is one read-only `.odix` file; images, audio and other media go in optional standard `.zip` resource packages. This repository holds the format's specification and its reference implementation in Rust: a reader, a writer, a converter from MDict (`.mdx`/`.mdd`) and a command-line tool, `odix-cli`.

- **Specification:** [docs/spec.md](docs/spec.md) (English) · [docs/spec.zh-CN.md](docs/spec.zh-CN.md) (简体中文)
- **Status:** draft v0.1. The on-disk format may still change before v1.0; see the spec's open questions.

What it does, in short:

- **Opens in constant time.** Opening a file reads one page and maps the rest; nothing is decompressed and nothing grows with dictionary size.
- **Searches in place.** Exact, prefix and fuzzy headword lookup walk an FST in the mapped file; full-text search reads an inverted index. A lookup decompresses at most one block of about 16 KB.
- **Stays small.** Entries are compressed with zstd and a dictionary trained on the entries themselves, so small blocks stay compact.
- **Says how to read it.** Key normalization and tokenization are declared in the file, so every reader finds the same entries.

A file starts with the 9-byte magic `ODIX\0\r\n\x1a\n` and a 64-byte header (format version 1.0, `Header::format_name()` gives "ODIX 1.0"); any other file is refused ("not an ODIX file"). META names the profiles `odix-norm-1` and `odix-uax29-cjk2-1`, and a resource ZIP, `<name>.res.zip` as the converter names it (the name MDict readers use; files from earlier converters may use `<name>.zip`, which readers still find), carries an `ODIX-UUID=` comment. ODIX was called LDX while it was being designed; files from that time are not read.

`crates/odix-tools/tests/convert.rs` converts the small MDX dictionaries in `tests/data` and checks the result; `crates/odix-cli/tests/cli.rs` runs the `odix-cli` command. The test dictionaries are small files made for testing; no real dictionary content is included in this repository.

## Crates

| Crate | What it is |
|---|---|
| `crates/odix-view` | Entries in JSON: their normal form, their fields, and the views that make HTML of them. |
| `crates/odix-core` | The reader shared by the Android and Windows apps: open, exact/prefix/fuzzy lookup, full-text search, rendering (compact HTML, Markdown, text) and page assembly. The apps reach it through `odix-ffi`. |
| `crates/odix-build` | The writer. |
| `crates/odix-ffi` | The apps' native library: JNI bindings for the DictTango Android app (`cn.jimex.dict.engine.odix.OdixNative`, `libodix_ffi.so`, built with `bench/build-android-ffi.sh`) and a C API for the Windows app (`odix_ffi.dll`, declared in [`include/odix.h`](crates/odix-ffi/include/odix.h), built with `bench/build-windows-ffi.sh`). |
| `crates/mdx` | MDict MDX/MDD reader (1.2 and 2.0, key-index encryption, zlib/LZO), used by the converter and as the MDX baseline. |
| `crates/odix-tools` | The library behind `odix-cli` (convert, build, export, merge, resource ZIPs), which `odix-ffi` uses too. |
| `crates/odix-project` | Dictionary projects, the editable form of a dictionary: import, undo, shared libraries of media, build and check ([docs/project-format.md](docs/project-format.md)). |
| `crates/odix-workspace` | Solutions (`.odixsln`), lists of dictionary projects for an editor. |
| `crates/odix-cli` | The `odix-cli` command (see below). |
| `crates/odix-prefix-bench` | The multi-dictionary prefix-search benchmark (desktop and Android). |
| `bench/readmdict_baseline.py` | The plain MDX baseline (readmdict), run on the queries `odix-cli bench` writes. |

## Building

Needs Rust (stable; the MSVC toolchain on Windows).

```sh
cargo build --release
cargo test --release
```

The command is then `target/release/odix-cli` (`odix-cli.exe` on Windows). For example, to convert a dictionary, check it and compare it with the MDX:

```sh
odix-cli convert path/to/example.mdx -o out --json out/convert.json
odix-cli verify out/example.odix --against path/to/example.mdx
odix-cli bench --mdx path/to/example.mdx --odix out/example.odix --out out/bench
python bench/readmdict_baseline.py path/to/example.mdx out/bench/queries.json out/bench/readmdict.json
```

**MDX key order check (optional).** `convert` can check that an MDX's keys are in the order MDict's builders write them, using the C++ sort module of the DictTango app. The build looks for it in `../Android/libCommon/src/main/cpp`, or in the folder `ODIX_SORT_CPP` names, and compiles it with a C++17 compiler. Without it the build prints a warning and the check is skipped; nothing else changes.

**Android.** `bench/build-android-ffi.sh` builds `libodix_ffi.so` for arm64-v8a, armeabi-v7a and x86 with the Android NDK (set `ANDROID_NDK_HOME`, or pass the NDK folder) and copies it into the app's `libDictEngine/src/main/jniLibs`. `bench/build-android.sh` builds the prefix-search benchmark for an arm64 phone. Both scripts use the NDK's Windows toolchain.

**Windows.** `bench/build-windows-ffi.sh` builds `odix_ffi.dll` for x86_64 with the static C runtime and copies it to the Windows app's `DictTangoWinUI/Native` folder (or the folder you pass). The app calls the C API in `crates/odix-ffi/include/odix.h` through P/Invoke; `cargo test -p odix-ffi` runs that API against the Android sample's demo dictionary.

**Pages.** An application can show entries in a page of its own or have the whole page made, with its own HTML, CSS and scripts in fixed places: see [Page assembly for applications](docs/page-assembly.md).

**Android sample.** [`examples/android`](examples/android) is a small app that looks words up in ODIX files through `libodix_ffi.so`: prefix and full-text search, entries in a WebView with their resources, and a bundled demo dictionary. Its `build-ffi.sh` builds the library on Linux, macOS or Windows; see its README.

**CLI examples.** [`examples/cli`](examples/cli) has scripts (`build.sh` and `build.bat`) that build small dictionaries with `odix-cli`: the basics in [`Basic`](examples/cli/Basic), page and entry templates in [`WithTemplates`](examples/cli/WithTemplates), dictionary projects with entries in JSON in [`JsonProjects`](examples/cli/JsonProjects), and trees for browsing in [`ContentsTrees`](examples/cli/ContentsTrees).

## The `odix-cli` command

`odix-cli --help` lists the commands and `odix-cli <command> --help` their options. Anything wrong makes the command exit with an error, so scripts can rely on it.

| Command | What it does |
|---|---|
| `odix-cli convert <x.mdx> [-o folder]` | MDX (and its MDD files, or its `x.res.zip` files) → `x.odix` + `x.res.zip`, beside the MDX unless `-o` is given, then a full check against the MDX. Options: block size, zstd dictionary size and level, `--no-fts`, `--expand-compact`, `--casefold` (default: the MDX's KeyCaseSensitive), `--strip-chars` (characters to ignore in keys; default none, see [Keys](#keys)), `--link-anchors keep` or `ignore` (default: keep, see [Redirects](#keys)), `--no-redirect-hints`, `--no-templates`, `--no-resources`, `--no-verify`, `--json report.json`, `--force` to overwrite the `.odix`. `--user-data <folder>` (or an `x.user` folder beside the MDX) stores every file in the folder in the [`USER` section](docs/spec.md#authors-data-user), the author's own data. `--toc <file>` gives the dictionary [contents trees](#contents-trees), and `--no-toc` makes none. |
| `odix-cli build <source.txt…> [-o x.odix]` | MDict source text (what MdxBuilder reads) → `.odix`, then the same check against the source as `convert`. Settings come from `--like x.odix`, `--meta x.meta.json`, or `<source>.meta.json` when it is there (its `custom` object, any JSON you like, goes into META as it is: see [META `custom`](docs/spec.md#builder-output)), and then the options: `--title`, `--description` or `--description-file`, `--stylesheet` (MDict compact HTML style sheet), `--format html, text, markdown or json`, `--languages`, `--author`, `--licence`, the key options and `--link-anchors` of `convert`, `--templates <folder>` (page and entry templates, see [Templates](#templates)), and `--resources <sources…>` (as `odix-cli res pack` takes them) for `<name>.res.zip`. User data comes from `--user-data <folder>`, a `<source>.user` folder, or the `--like` file, and [contents trees](#contents-trees) from `--toc x.toc.json`, `<source>.toc.json`, or the `--like` file (`--no-toc` for none). |
| `odix-cli export <x.odix> [-o x.txt]` | ODIX → MDict source text: every entry, then every variant or redirect key as an `@@@LINK=` entry with its anchor, UTF-8 with CRLF. `res://` links go back to the relative and `sound://` links MDict uses, and the shared style sheet and script links back to the start of every entry (`--keep-links`, `--no-page-head` to leave them). Writes `x.meta.json` (the settings `build` reads) and, for compact HTML, `x.stylesheet.txt` beside it, and prints the `build` command that makes the dictionary again. A dictionary built from given templates is written as bare entries plus its `x.templates` folder. User data is written to an `x.user` folder, one file for each item, and contents trees to `x.toc.json`. |
| `odix-cli merge <x.odix> <patch…> [-o out.odix]` | Applies changes and rebuilds the file in place, keeping the old one as `x.odix.bak` (`--no-backup`). The UUID, settings, given templates, `created` date, `source` note and resource ZIPs stay; META gets a `modified` date and the merge is noted in `source.merges`. Patches are applied in order (see below). `--dry-run` only reports, `--strict` writes nothing when a change is not found or conflicts, `--force` applies changes that are conflicts, such as those whose `base_hash` no longer matches, `--resources-add <sources…>` adds files to the resource ZIP. Nothing is replaced when the check of the result fails. User data stays as it is. The nodes of contents trees stay on their entries; those whose entry was deleted become headings, and the report names them. |
| `odix-cli lookup <x.odix> <word> [--brief] [--html] [--json] [--prefix n] [--page]` | Looks a word up with the dictionary's key rules and prints each entry it finds, in lookup order, as text: paragraphs, line breaks and list items kept, tags removed. Each entry's line gives its id and the `base_hash` a JSON Lines change can carry. When nothing is found, the nearest words of the word list are suggested. `--brief` lists the entries without their text, `--html` prints their HTML as stored, `--json` gives id, headword, `base_hash` and text. `--prefix n` lists the first n rows of the word list instead, as the app shows them, and `--page` prints the whole page: the entries in their templates. |
| `odix-cli res pack <sources…> (-o x.zip or --for x.odix)` | Packs MDD files (with their `.1.mdd`, `.2.mdd` parts), an MDX's resources (its MDD files and the loose css, js, font and image files beside it), ZIPs and folders into one resource ZIP. When two sources have a file of the same name, the first wins. `--for` writes `<name>.res.zip` beside the ODIX file with its `ODIX-UUID=` comment; `--uuid` sets the comment by hand. Won't overwrite without `--force`. |
| `odix-cli res list <x.mdd, x.zip or folder> [--json]` | The files and their sizes. |
| `odix-cli res extract <x.mdd or x.zip…> -o folder [--force]` | Extracts into a folder. Names with `..`, a drive or a leading slash are left out; files already there are skipped unless `--force`. |
| `odix-cli res verify <x.mdd or x.zip…> [--for x.odix]` | Reads every file (ZIP CRCs are checked) and checks the ZIP's UUID comment. |
| `odix-cli project import <x.mdx or source.txt…> <folder>` | Makes a [dictionary project](#dictionary-projects) from an MDX file or MDict source text, in a new or empty folder. `--expand-compact` expands compact HTML markers, `--no-templates` leaves markup that all entries share in the entries, `--format` lays the entries' HTML out in indented lines, and `--link-anchors ignore` leaves the anchors of redirects out. |
| `odix-cli project update <x.odixproj> <x.mdx, x.odix or source.txt…> (--newer[=import] \| --other)` | Imports a newer version of a project's source, or another dictionary, into the project, with its media unless `--no-media` is given. What you changed or deleted stays. `--dry-run` only shows what would change, `--json` prints all of it. `--conflicts take` or `beside` and `--gone delete` change what is done, and `--review` marks the entries. |
| `odix-cli project update <x.odixproj> <edits.jsonl… or own.odix>` | Imports changes to the project's own dictionary: [patches](#patches-for-odix-cli-merge), or a built file into which edits were merged. The options are the same. |
| `odix-cli project build <x.odixproj> [--profile name] [-o folder]` | Builds a project into a new folder `build/<profile>/<number>`, or into the folder given with `-o`, which must not exist yet. Media that haven't changed since an earlier build aren't packed again. `--no-media` makes only the `.odix` file. `--minify` leaves out white space and comments that don't show; it changes the entries' `base_hash`, so edits that readers made on a build without it no longer fit. |
| `odix-cli project check <x.odixproj>` | Reports redirects that lead nowhere or in circles, media that are linked but missing, contents nodes and `toc://` links that lead nowhere, shared libraries that can't be used, headwords no lookup can find, and in a dictionary in JSON the entries and views that are wrong and the entries that don't fit `views/schema.json`, a JSON Schema. Links to words without an entry, and redirects to a place that isn't in their entry, are mentioned too. |
| `odix-cli project info <x.odixproj> [--json]` | A project's settings, its counts, where it came from, its contents trees, and the paths of its libraries and newest builds. |
| `odix-cli project toc <x.odixproj> [--set file \| --get file \| --remove]` | Shows a project's [contents trees](#contents-trees), replaces them with those of a file, writes them to a file, or removes them. |
| `odix-cli solution build <x.odixsln> [--profile name]` | Builds the projects of a Solution one after another, each as `project build` does. Fails when one of them was not built. |
| `odix-cli info <x.odix> [--json]` | Header, META, templates, views, sections and the resource ZIPs (present, UUID matching). Also the user data items and the contents trees. |
| `odix-cli user list <x.odix> [--json]` | The user data items (the author's own data in the `USER` section): size, stored size and name. |
| `odix-cli user get <x.odix> <name> [-o file]` | Writes one user data item to a file, or to standard output. |
| `odix-cli verify <x.odix> [--quick] [--no-resource-read] [--against x.mdx]` | Section checksums, every entry decoded, every headword and variant key found by lookup, the resource ZIPs read and their UUIDs checked. `--against` also looks up every key of the MDX. Every user data item is read and checked against its checksum, and the contents trees are checked. |
| `odix-cli bench --mdx x.mdx --odix x.odix --out folder` | ODIX against an optimized MDX reader: open, lookups, prefixes, fuzzy and full-text search. |

### Keys

An ODIX file has one key index (KEYS). Each entry keeps its display headword as written, and each redirect keeps its own spelling (VARS); the key both are found by is the normalized form:

1. NFKC (full-width letters become ASCII, `ﬁ` becomes `fi`);
2. case folding, unless the dictionary is case-sensitive (`convert` follows the MDX's `KeyCaseSensitive`; `--casefold full, turkic or none` overrides it);
3. the characters given with `--strip-chars` removed, and no others: `--strip-chars "-"` makes `e-mail` and `email` one key, `--strip-chars "-_'’"` also ignores underscores and both apostrophes, `--strip-chars ""` (the default) ignores nothing;
4. spaces trimmed at the ends and runs of spaces made one.

Spaces, periods and accents stay unless listed: `o.k.` and `ok`, `café` and `cafe` are different keys. When removing the characters would leave a key empty (a headword `-` with `-` listed), the key is the text with nothing removed, for headwords, redirects and queries alike; the report counts these as empty-key fallbacks. The rules are stored in META (`normalization`, with `strip_chars` as an array of one-character strings) and every lookup uses them, in the command-line tools and in the app alike (both call `odix-core`).

The MDX header's `StripKey` is not used: the report shows its value and that it was ignored. Several entries can share a key; lookups return all of them, first those whose headword is spelled as typed, then those reached by a redirect spelled as typed, then those that match ignoring case, then the rest, each group in entry order.

Redirects (`@@@LINK=`) find their target by its key as written, then by the same key rules lookups use. A target still not found is reported as a dangling redirect. Unless `--no-redirect-hints` is given, it is also looked up with MDict's punctuation (`` @_&$/.,-'()[]#<>!``) ignored, and a unique match is listed under redirect hints; this is a diagnostic only and changes neither the redirect nor the keys.

A redirect can lead to a place in an entry: `@@@LINK=test#part2` finds "test", and the application scrolls to the element with the id `part2`. A `#` can also belong to a headword, so `@@@LINK=C#` leads to `C#` when there is such a key; the target is only taken apart when nothing has all of it as a key and something has the part before the `#`. The anchor is stored for the redirect in a section of its own ([`ANCH`](docs/spec.md#anchors-anch)). Older readers ignore that section and open the entry at its start. `--link-anchors ignore` leaves the anchors out, and the redirects lead to the entry's start. The report counts the redirects with an anchor and lists those whose anchor isn't in the entry.

### MDict source text

The format MdxBuilder reads, which `build` reads and `export` writes:

```text
apple
<link rel="stylesheet" href="dict.css"><b>apple</b> <a href="sound://snd/apple.mp3">♪</a>
</>
Apples
@@@LINK=apple
</>
```

Each entry is the headword line, the entry's lines, then a line holding only `</>`. An entry whose text is `@@@LINK=word` or `@@@LINK=word#anchor` is a redirect, which becomes a variant key of the entries it leads to. A headword can have several entries. Blank lines between entries are skipped. The files are UTF-8, with or without a BOM, or UTF-16 with a BOM; other encodings are refused with the line where the text stops being UTF-8. `export` followed by `build` gives the same dictionary: the round trip is tested on every test dictionary and on a large real dictionary.

### Templates

Shared page markup goes in the file's `TMPL` section once instead of in every entry: the page head (CSS, scripts), a header and footer for the page, and a header and footer for each entry (see Templates in the [specification](docs/spec.md)). `build` gets them in one of two ways.

**Found in the entries** (the default, and what `convert` always does). Each entry's leading `<link>`, `<script src>` and `<style>` tags move to the page head, and the text every HTML entry starts and ends with becomes the entry header and footer. `--no-templates` turns this off. Markdown and text entries are left alone.

**Given in a folder** with `build --templates <folder>`. The folder holds any of five files, one per part:

| File | Part | Inserted |
|---|---|---|
| `page_head.html` | `page_head` | Inside `<head>` |
| `body_header.html` | `body_header` | Once, at the start of `<body>` |
| `body_footer.html` | `body_footer` | Once, at the end of `<body>` |
| `entry_header.html` | `entry_header` | Before each entry |
| `entry_footer.html` | `entry_footer` | After each entry |

A file left out is an empty part, but the folder needs at least one of them; other files are ignored. Files are UTF-8; a BOM and the line breaks at the end of a file are dropped. Links are rewritten as in the entries (`style.css` becomes `res://style.css`). The entry parts may use `{{headword}}`, `{{entry_id}}`, `{{anchor}}` and `{{dict_title}}`, the page parts only `{{dict_title}}`; the reader fills them in. Given templates work with every content type, so Markdown and text dictionaries can have CSS too. The entries are stored as written, and META `source.templates` is `"given"`.

Without `--templates`, `build` uses the `<first source name>.templates` folder when there is one, then the given templates of the `--like` file. `export` writes a dictionary built from given templates as bare entries plus `<name>.templates`, so `export` then `build` needs no option; `merge` keeps the templates as they are. `odix-cli lookup <x.odix> <word> --page` prints the page a reader assembles. See [`examples/cli/WithTemplates`](examples/cli/WithTemplates).

### Entries in JSON

An entry can be a JSON object with the fields you choose. It is stored as JSON, and views that you write make HTML of it when it is shown, so you can change how a dictionary looks without changing its entries. The [specification](docs/spec.md#json) has all the rules.

The source text has a JSON object as the body of each entry, over as many lines as you like. Redirects are as in any source text:

```text
run
{
  "senses": [
    { "id": "run-1", "definition": "to move <b>quickly</b>", "see": ["jog"] }
  ]
}
</>
ran
@@@LINK=run
</>
```

The views go in a folder `<source name>.views` beside it, or in one given with `--views`. `entry.html` is the view of an entry and may include others in the folder:

```html
<h1>{{ headword }}</h1>
{% for s in entry.senses %}
  <p id="{{ s.id }}">{{ s.definition|markup }}</p>
  {% for w in s.see %}<a href="{{ w|entry_link }}">{{ w }}</a>{% endfor %}
{% endfor %}
```

- `{{ … }}` escapes HTML. `|markup` puts a string out exactly as you wrote it, with your own tags and scripts. For a value inside a script, use `|tojson`: HTML escaping doesn't make it safe there. Your scripts are your responsibility.
- Links in views and markup are written as `entry://word` and `res://path/file.png`. They aren't rewritten as MDict's relative links are.
- `<source name>.meta.json` says what the fields are, for search and checks:

```json
{
  "title": "My words",
  "content": "json",
  "casefold": "full",
  "json": { "no_search": ["/**/id"], "markup": ["/**/definition"], "words": ["/**/see/*"] }
}
```

`build` renders every entry. If some are wrong, it names the first 20 and writes nothing. `export` writes the entries, the settings and the views back, and `build` makes the same dictionary of them. `merge` takes changes in JSON too, see [below](#patches-for-odix-cli-merge). [Dictionary projects](#dictionary-projects) can hold JSON as well, with the views in their folder `views`. Versions of `odix-cli` and the apps from before JSON refuse such a file.

### Contents trees

A dictionary can have one or more trees for browsing, such as "Contents" or "Topics". They are stored in the [`TOCS` section](docs/spec.md#table-of-contents). `build`, `convert` and `project import` read them from a JSON file, `<source name>.toc.json` beside the source; `build` and `convert` also take one with `--toc`:

```json
{"title": "Contents", "children": [
  {"title": "How to use this dictionary", "entry": "guide"},
  {"title": "Grammar", "expanded": true, "children": [
    {"title": "Irregular verbs", "entry": "verbs", "anchor": "irregular"},
    {"entry": "bank", "index": 1}
  ]}
]}
```

`entry` is looked up by the dictionary's [key rules](#keys), and may be a redirect; `index` chooses between entries with the same headword, from 0. A node without `entry` is a heading, and one without `title` shows the headword. The report lists the nodes whose entry or place isn't there. [docs/toc-input.md](docs/toc-input.md) describes all fields, and files with several trees. The DictTango apps show the trees in Reading Mode; [the same document](docs/toc-input.md#for-applications) has the library calls for other applications. [`examples/cli/ContentsTrees`](examples/cli/ContentsTrees) has scripts to try them with.

`convert` and `project import` also find the other contents files that the DictTango apps show for an MDX: `<name>.toc.ncx` beside it, and `_table_of_content.json`, `<name>.toc.json` or the same names with `.ncx` in its resources. The first one found counts. If it can't be read, the report says so, and the dictionary is made without trees. `.ncx` is the contents format of EPUB 2 books; `--toc` takes it too.

### Dictionary projects

A project is the editable form of a dictionary: a folder with settings (`.odixproj`), a database of entries, templates and media. `project import` makes one and `project build` makes the `.odix` file and its `.res.zip` from it:

```sh
odix-cli project import example.mdx example
odix-cli project check example/example.odixproj
odix-cli project build example/example.odixproj --profile release
```

A new project has two profiles: `draft`, the default, is quick and has no full-text index; `release` compresses more, has the index and checks the result. Each build goes to a new numbered folder, and the highest number is the current build.

When the source gets a newer version, `project update` brings it into the project:

```sh
odix-cli project update example/example.odixproj example-2027.mdx --newer --dry-run
odix-cli project update example/example.odixproj example-2027.mdx --newer
```

Entries that only the source changed get the new text, and new ones are added. Entries you changed, deleted or renamed stay as you left them; where both sides changed one, yours is kept and the entry is listed as a conflict. A snapshot is made first, and ODIX Studio can undo the import in one step. With `--other`, the entries of another dictionary are added. New media go into a package of their own; those of a newer version replace the old ones, and those of another dictionary never replace yours. Edits exported by DictTango as an ODIX patch need neither option: `project update example/example.odixproj edits.jsonl`. See [Importing into a project](docs/project-format.md#importing-into-a-project).

A project that was made by an older version is changed to the present database format when it is first opened for writing, after a copy was made in its `backups` folder. Older versions can't open it after that.

Media that several dictionaries use, such as a stylesheet or fonts, can be in one shared library (`.odixlib`). A project names it in its settings, and each build packs its files as they are then. See [Shared libraries](docs/project-format.md#shared-libraries). An unchanged project always gives the same bytes. A Solution (`.odixsln`) is a list of projects, and `solution build` builds those marked for it, with the profile it names. [docs/project-format.md](docs/project-format.md) describes the format.

### Patches for `odix-cli merge`

**MDict source text** (`.txt`): the entries and redirects of each headword replace the file's entries and redirects of that headword, and a new headword is added. An entry whose text is `@@@DELETE` removes the headword and its redirects.

**JSON Lines** (`.jsonl` or `.json`), one change per line, the format the app's edits are exported in:

```text
{"op": "replace", "headword": "cat", "html": "<b>cat</b> …", "base_hash": "c1f0182ef1741e75"}
{"op": "add", "headword": "catnip", "html": "…"}
{"op": "delete", "headword": "bank", "index": 1}
{"op": "note-before", "headword": "dog", "html": "<p>…</p>"}
{"op": "note-after", "headword": "dog", "html": "<p>…</p>"}
{"op": "redirect", "key": "hound", "target": "dog"}
{"op": "redirect", "key": "puppy", "target": "dog", "anchor": "young"}
{"op": "unlink", "key": "kitty"}
```

For a dictionary whose entries are [JSON](#entries-in-json), `replace` and `add` have `json` instead of `html`: the text of the entry **as a string**, so that no program that handles the patch changes a number or the order of fields in it:

```text
{"op": "replace", "headword": "run", "json": "{\"senses\": [{\"id\": \"run-1\", \"definition\": \"to move <b>fast</b>\"}]}", "base_hash": "00aa3bf2b2567935"}
```

`replace`, `delete` and the notes act on every entry of the headword, or on the `index`-th (from 0) of its entries when there are several. With `base_hash` (XXH3-64 of the entry's HTML, or of the stored JSON; `odix-cli lookup` shows it), a change whose entry has changed since is skipped as a conflict. For JSON, `base_hash` also says which entry of the headword is meant, wherever it is now; `index` only chooses when several are equal, and is the entry's place before the merge. `delete` also accepts `hide`. Headwords are matched as spelled, or else by the dictionary's key rules. A redirect whose target is deleted is dropped and reported. `anchor`, which can be left out, is the place in the entry a redirect leads to; `target` is always a whole word, also when it contains `#`.

A source text patch holds what the dictionary's entries are written in. The `html` of JSON Lines is always HTML, so the dictionary's content type decides what becomes of it:

| Content type | Changes with `html` |
| --- | --- |
| HTML | Taken as they are. |
| Compact HTML | Taken, but HTML with something that reads as a style marker (`` `1` ``) is a conflict. Write its backticks as `&#96;`. |
| Markdown | Taken, because Markdown may hold HTML. A note becomes a block of its own, with a blank line between it and the entry's text. HTML that Markdown would show as something else is a conflict: blank lines inside an element, or `*` and other Markdown syntax outside block elements. HTML in a `<div>` without blank lines always stays as it is. |
| Plain text | Refused: the tags would show. The merge stops and writes nothing, also with `--force`. Use a source text patch. |
| JSON | Refused in the same way, also as notes. Changes with `json` are for this type only; the others refuse them. |

`delete`, `redirect` and `unlink` have no HTML and work for every content type. Conflicts are listed and skipped, and `--force` applies them. An entry in JSON that `build` would refuse is a conflict too, in both kinds of patch, but `--force` doesn't apply it.

## License

The code and the specification are licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in this work, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
