# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

ODIX (Open Dictionary Index & Text) is an open dictionary format and its Rust reference implementation: a reader, a writer, an MDict (`.mdx`/`.mdd`) converter, and the `odix-cli` command. A dictionary is one read-only `.odix` file; media go in separate `<name>.res.zip` resource packages. The format spec is [docs/spec.md](docs/spec.md) (draft v0.1; the on-disk layout may still change before v1.0). [README.md](README.md) documents the full `odix-cli` command surface, the key rules, templates, and merge patch formats; read it for user-facing behavior.

## Build, test, run

Needs stable Rust (MSVC toolchain on Windows). The first release build is slow (thin LTO, one codegen unit).

```sh
cargo build --release
cargo test --release --workspace
cargo test --release -p odix-tools                      # one crate
cargo test --release -p odix-tools --test convert       # one integration test file
cargo test --release -p odix-cli --test cli user_data   # one test, by name substring
cargo clippy --workspace --all-targets
```

The CLI binary is `target/release/odix-cli`; during development use `cargo run -p odix-cli -- <args>`.

**Do not run `cargo fmt`.** The code is hand-formatted with long lines and there is no rustfmt config, so it rewrites files across every crate. Match the surrounding style instead. Clippy has existing warnings and CI does not fail on them; just don't add new ones.

`crates/odix-build/src/lib.rs` contains one literal NUL byte (in the extra-key check, `xk.key.contains(…)`), so git, grep and some edit tools treat the file as binary. Use `grep -a`.

### CI and releases (`.github/workflows/`)

- `ci.yml` builds, tests and runs clippy on Linux, macOS and Windows with `--locked`, so commit `Cargo.lock` changes. `cfg(unix)` includes macOS: gate Linux-only libc calls (such as `posix_fadvise`) on `target_os = "linux"` / `"android"`.
- `release.yml` runs when a `v*` tag is pushed and publishes a GitHub release with `odix-cli` for five targets. Release tags are lightweight and named `v0.1.0-YYYYMMDDNN` (NN counts the day's releases).

### Native libraries for the apps

- `bench/build-android-ffi.sh [ndk-dir]` builds `libodix_ffi.so` (arm64-v8a, armeabi-v7a, x86; `android` profile) and copies it into the sibling Android project. The default is `ANDROID_NDK_HOME`; it must be an NDK that contains clang, not an empty legacy `ndk-bundle`.
- `bench/build-windows-ffi.sh [out-dir]` builds `odix_ffi.dll` (x86_64, static CRT; `ffi` profile) and copies it into the sibling Windows project.
- `examples/android/build-ffi.sh` builds the library for the sample app; those `.so` files are git-ignored.

The apps carry prebuilt copies of these libraries and rebuild `.odix` files themselves (merging edits). An app with an older library still reads newer files, but its merge drops data that library doesn't know about, so rebuild both after changing what a file can hold.

### Optional MDX sort check

`odix-tools/build.rs` compiles C++ sort code from the DictTango Android app when it finds it (`../Android/libCommon/src/main/cpp` from the repository root, or `ODIX_SORT_CPP`) and sets `cfg(sortcheck)`. Without it the build prints a warning and skips that check; this is normal, and is how CI builds.

## Architecture

```
odix-view          entries in JSON: normal form, fields, views; knows no files
odix-core          reader: open, lookup/prefix/fuzzy/full-text, rendering, page assembly; uses view
odix-build         writer; uses core
mdx                standalone MDict MDX/MDD reader
odix-tools         convert/build/export/merge/resources library; uses core, build, mdx
odix-project       dictionary projects: manifest, SQLite database, undo, import, build; uses core, tools
odix-workspace     Solutions, lists of projects; uses project, tools
odix-cli           the odix-cli command; uses core, tools, project, workspace, mdx
odix-ffi           JNI (Android) + C API (Windows); uses core, tools
odix-prefix-bench  benchmark binary; uses core, mdx
```

`odix-core` holds reading only; writer logic belongs in `odix-build`. The apps link only `odix-ffi`, which includes the converter and merge as well as the reader.

`convert`, `build` and `merge` all go through the pipeline in [convert.rs](crates/odix-tools/src/convert.rs): each supplies a `Source` (MDX, MDict source text, or an existing ODIX plus changes) and `Options`.

- A `Source` gives typed `Record`s: MDict text (which may be an `@@@LINK=` redirect to every entry of a headword), a body taken literally, a redirect to a headword, an alias of one record, or finished text, which is stored exactly as it is. An alias survives `merge`, but MDict source text can't express it, so `export` turns it into a redirect to the headword.
- `prepare` is the pipeline's first part on its own: it reads a source, rewrites links and finds the templates. Stored entries go back into the pipeline as finished text, because preparing them again would drop a space that stood before a shared footer and so change the entry's `base_hash`.
- Long jobs have a `…_with` form taking a `&dyn Job` ([job.rs](crates/odix-build/src/job.rs)) for progress and cancellation. New loops over records, blocks or files must count in a `Meter` or call `job::check`. Output is made under temporary names and moved into place at the end, so a failed or cancelled job leaves the old files; `tests/jobs.rs` cancels at every check to prove it.

### The `.odix` file ([format.rs](crates/odix-core/src/format.rs))

A 64-byte header (starting with the 9-byte magic `ODIX\0\r\n\x1a\n`), a section table, and 4 KB-aligned sections with 4-byte tags:

- `META`: JSON settings, parsed on every open, so it must stay small
- `KEYS`: the one FST key index; `MULT`: entry lists for shared keys; `VARS`: original spellings of redirect keys; `ANCH`: the places in entries that redirects lead to; `HWRD`: display headwords
- `BIDX`/`BLKS`/`ZDIC`: block index, zstd entry blocks, trained zstd dictionary
- `TMPL`: shared page and entry templates
- `FTSI`/`FTSP`/`FTSN`: full-text index
- `VIEW`: the views of entries in JSON (critical)
- `USER`: the author's own large data, read only on request
- `TOCS`: contents trees
- `RANK`: specified, but not implemented by the reader or writer

Invariants to preserve:
- **Constant-time open:** opening parses the header, section table and META and maps the file. Nothing is decompressed, and no cost grows with dictionary size. A lookup decompresses at most one ~16 KB block.
- **Reproducible builds:** the same input and settings give the same bytes, except the UUID and dates in META.
- **Compatibility:** readers ignore unknown META fields and unknown non-critical sections, and refuse unknown critical ones. Files from the format's earlier life as "LDX" are deliberately unsupported; don't add compatibility for them.

### Adding something to the format

Rebuild paths drop anything they aren't told about. A new META field or section has to be carried through `build` (including `--like`), `export` (`SourceMeta` or a sidecar folder) and `merge`, and shown by `info` and checked by `verify` where that applies. META `custom` and the `USER` section are the examples to follow. Update both specs (`docs/spec.md`, `docs/spec.zh-CN.md`) and both READMEs, which mirror each other's structure.

`META.source` belongs to the tools (origin, merge history, given templates); author data goes in `custom` (small) or `USER` (large).

### Entries in JSON

[docs/spec.md](docs/spec.md#json) has the rules, [docs/json-content.md](docs/json-content.md) the design and what may still come.

- Entries are stored as JSON and made into HTML at reading time by `odix-view`. `base_hash` is of the stored JSON, never of the HTML.
- Never pass an entry through `serde_json` or another general library: it loses the order of fields and the characters of numbers. `odix_view::json` is the only reader of entries.
- What `odix-view-1` accepts and puts out is part of the format. The engine (MiniJinja) is pinned to one version; `tests/json/words.html` and the engine's tests must pass unchanged before it is updated. Anything new for views needs a new rules name.
- Text that isn't in the file yet (a patch, an editor) is checked by `Odix::check_source`, with the limits of a build, so an editor and a merge accept the same.
- [identity.rs](crates/odix-core/src/identity.rs) says which entry a stored edit belongs to. A merge follows the same rules for a change with `base_hash`, but on its own records, because earlier changes of the patch count.
- `markup` puts out what the author wrote or fails; it must never change a tag or attribute.
- Everything that renders or takes text out of an entry goes through `Renderer` in [render.rs](crates/odix-core/src/render.rs), which knows every content type.

### Contents trees

[docs/toc-input.md](docs/toc-input.md) is the contract for `<name>.toc.json`.

- [odix-core's toc.rs](crates/odix-core/src/toc.rs) reads `TOCS` without parsing it first, [odix-build's](crates/odix-build/src/toc.rs) writes it, and [odix-tools'](crates/odix-tools/src/toc.rs) has the file and finds the entries.
- Entries are found before there is a file, so `Words` there repeats the order of `Odix::lookup` and the choice of `Odix::anchor`. A change to either needs the same change there; `tests/toc.rs` compares them with random dictionaries, and every build checks its own nodes.
- In a merge, nodes follow entries, not words. In a project they are rows with the entry's `uid` ([toc.rs](crates/odix-project/src/toc.rs)); only a word that nothing has stays a word. An editor changes single nodes through `Edit::{AddNode, SetNode, MoveNode, DeleteNode}`; `db.rs` checks them by the rules of a file.
- `toc::find` is the one place that says which contents file of the apps belongs to an MDX. `convert` and `project import` both use it, so that a project builds what `convert` makes. The library's converter (`convert_for_app`) uses it too.

### Pages

[page.rs](crates/odix-core/src/page.rs) is the only place pages are put together: a dictionary's `PageContent` plus an application's `HostPage` (slots, link mapping), as pieces or as a whole page. [docs/page-assembly.md](docs/page-assembly.md) is the contract.

- `PageContent` must not depend on the reader: editors fill it from unsaved entries.
- Dictionary and host text stay apart: links are mapped and placeholders filled only in the dictionary's HTML (and in `entry_start`/`entry_end`), and a finished entries fragment is never processed again.
- CSS order is application base, user, dictionary, application override. The first three are the order DictTango users rely on.
- The output of `odix_entries_html` and `odix_entry_html` may not change by a byte: apps store hashes of it with the user's edits.

### Projects

[docs/project-format.md](docs/project-format.md) is the contract for `odix-project`, the editable form of a dictionary and the libraries of media that several share, and `odix-workspace`, Solutions; it also says what isn't implemented yet. The apps must not get SQLite: `odix-core`, `odix-tools` and `odix-ffi` never depend on `odix-project`, and CI checks this. The SQL in the document and `src/schema.sql` must be the same (a test compares them).

- Without the options that lay out, minify or keep shared markup, a project's build must equal what `convert` makes of the same source, except META `source.templates`; `crates/odix-project/tests/build.rs` compares every section. A new META field or section therefore has to reach projects too.
- A build reads only its snapshot (`Snapshot` in [build.rs](crates/odix-project/src/build.rs)): the open read transaction and what was captured while the files stood still. Anything new it reads from the folder must be in that file list.
- Where a project's media are is decided only in [media.rs](crates/odix-project/src/media.rs) (`parts`): build, check, `odix-cli` and Studio's preview all go through it, so a library means the same everywhere. No code here changes a library's files.
- [publish.rs](crates/odix-project/src/publish.rs) copies a finished build to a folder for readers. The check before it runs on the build's snapshot (`BuildOptions::check`), so what `check` reads has to be captured there too.
- [packed.rs](crates/odix-project/src/packed.rs) reuses the ZIP of an earlier build when nothing it was made from has changed. Whatever decides what is in the ZIP has to be in `made_from`; a change to what `ZipPacker` writes needs a new name in `RULES`.
- [layout.rs](crates/odix-project/src/layout.rs) lays entries out at import and minifies them in a build. Its output is hashed, so a change to it needs a new `LAYOUT` name, and comparing must go on knowing the old one. The two change white space and comments only, and only where it doesn't show.
- `crates/odix-project/src/snapshot.rs` makes and restores snapshots. What a project holds besides the database (now the manifest, the templates and the views) has to be in its `files`, or going back leaves it as it is.
- [update.rs](crates/odix-project/src/update.rs) compares a source with a project and imports the difference. By default it never changes or deletes what the author did, and importing the same source twice writes nothing; `tests/update.rs` proves both with random edits. A change to the database needs a new `USER_VERSION` and a step in `migrate`; reading and building an older database must keep working.
- An entry in JSON may be saved while it is wrong. Only a build refuses it, and `check` lists it. Renaming changes single strings and laying out only white space between tokens; no other token is written again. `jsonschema` is for the check alone and stays out of the apps, like SQLite.
- [bulk.rs](crates/odix-project/src/bulk.rs) replaces in many entries and renames headwords with the links to them. `link_words` there is the one place that says which words a link may mean; Studio's preview follows links by it too, so a link that is changed is one that was followed.
- [shared.rs](crates/odix-project/src/shared.rs) moves markup that entries share into the templates. Between changing the entries and writing the files, the database holds the new templates, so read them with `Project::templates` or `templates_of`, not from the folder, and undo with `Project::undo`. Newer versions and patches are compared through the moves (`Cutter::moves` in `update.rs`), so a hash in `entry_origin` or a patch belongs to a text after a certain number of them.
- A project never knows about Solutions, and `odix-workspace` has no function that deletes or changes a project's files.

### Keys

There is exactly **one** key index. Normalized key = NFKC → case fold (unless case-sensitive) → remove the listed `strip_chars` → trim and collapse spaces. The rules are stored in META and implemented only in [normalize.rs](crates/odix-core/src/normalize.rs); the CLI and both apps all use it, so never normalize keys anywhere else.

Settled decisions, not oversights: punctuation is removed only when the user lists it; the MDX header's `StripKey` is reported but ignored; `KeyCaseSensitive` is followed; there is no second "loose" index. Redirects resolve only by these same rules (a `#` starts an anchor only when nothing has the whole target as its key: [anchors.rs](crates/odix-tools/src/anchors.rs)), and redirect hints are diagnostics that never change the output. See README "Keys" for match order and the empty-key fallback.

### Round trips

`export` then `build` must give the same dictionary, and `convert` checks its result against the source MDX. `merge` works in a temporary folder and replaces nothing if its check fails. The tests run these on the made-up dictionaries in `crates/odix-tools/tests/data`; [convert.rs](crates/odix-tools/tests/convert.rs) asserts the fixture count (7), so update it when adding one.

### FFI

[odix-ffi](crates/odix-ffi/src/lib.rs) returns rows as one string, fields separated by U+001F and rows by U+001E, so a keystroke costs one native call. The C API ([capi.rs](crates/odix-ffi/src/capi.rs)) is declared by hand in [odix.h](crates/odix-ffi/include/odix.h); keep the two in step. JNI function names are tied to the Kotlin class `cn.jimex.dict.engine.odix.OdixNative`, so the sample app's copy must stay in that package. `cargo test -p odix-ffi` reads the sample's committed `demo.odix` and pins the output of the older page calls on it.

## Repository rules

- This repository is public. Never put the names of real dictionaries, or content from them, in code, docs, scripts, tests or commit messages; use made-up names. Keep local paths and personal details out too.
- Commit with the author's GitHub noreply address, as the existing history does. Check `git config user.email` first, because a global setting may hold a private address.
- `.sh` files must be LF and `.bat` files CRLF (see `.gitattributes`). Keep `.bat` files ASCII only, because cmd reads them in the system code page. Every example in `examples/cli` has both a `build.sh` and a `build.bat`.
