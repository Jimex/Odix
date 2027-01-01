# Dictionary projects

**Status: implemented,** except what is under [Left for later](#left-for-later). Nothing is released yet, so names and formats may still change. What is still undecided is under [Open questions](#open-questions).

A project is the editable form of one dictionary: a folder that an editor (ODIX Studio) or `odix-cli` builds into a `.odix` file and its `.res.zip`. This page defines the folder, the manifest (`.odixproj`), the database (`project.db`), and how projects are imported and built. It also covers [shared libraries](#shared-libraries) (`.odixlib`) of media, and what a Solution (`.odixsln`) needs from a project.

## Rules

1. **A project works alone.** Everything a build needs is in its folder or in the [libraries](#shared-libraries) its manifest names. It never mentions a Solution.
2. **Each fact has one home.** Settings are in the manifest, entries in the database, templates and media in files. No transaction covers both the manifest and the database, so nothing is stored in both, except the ID that ties them together.
3. **The project is the source, the `.odix` file is output.** It can always be made again.
4. **The same project, with its libraries, gives the same bytes,** in Studio and on the command line, whatever else is open.
5. **Nothing the author wrote is changed or dropped silently.** That includes redirects that lead nowhere and manifest fields this version doesn't know.

## The folder

```text
example-english/
├── example-english.odixproj    the manifest
├── data/project.db             entries, redirects, contents trees, origins, history
├── templates/                  page_head.html … (as `odix-cli build --templates` reads them)
├── views/                      entry.html … of a dictionary in JSON (as `odix-cli build --views` reads them)
├── resources/                  loose media files
├── packages/                   imported resource ZIPs, never changed
├── user/                       USER section items (as `--user-data` reads them)
├── backups/                    snapshots, and database copies made before a format change
├── build/<profile>/<number>/   the built .odix and .res.zip
└── .work/                      locks and caches, and after a crash texts that weren't saved
```

The names are fixed. Only the resource list is in the manifest, because its order matters. Only the manifest and `data/project.db` must exist; a missing or empty `templates/` means no templates. A dictionary in JSON can be edited without `views/entry.html`, but not built. A missing media folder counts as empty, because Git doesn't keep empty folders, but a missing ZIP stops a build. For Git or a backup, leave out `build/`, `backups/` and `.work/`. `.work/` can be deleted while the project is closed; after a crash of an editor, only once the editor has offered the texts in it.

A folder is a project once it has an `.odixproj`, so creating or importing a project writes that file last.

## The manifest

UTF-8 JSON. The field names are those of `META` and of the `.meta.json` files that `export` writes.

```json
{
  "format": "odix-project",
  "format_version": 1,
  "requires": [],
  "project_id": "0197a1c2-0000-7000-8000-000000000001",
  "file_name": "example-english",
  "dictionary": {
    "uuid": "6f1d2c3b-0000-4000-8000-000000000002",
    "created": "2026-12-28T00:00:00Z",
    "title": "Example English Dictionary",
    "description": "",
    "languages": ["en"],
    "author": "Example Author",
    "licence": "CC-BY-4.0",
    "content": "html",
    "compact_styles": {},
    "casefold": "full",
    "strip_marks": false,
    "strip_chars": [],
    "custom": {}
  },
  "resources": [
    {"kind": "folder", "path": "resources"},
    {"kind": "zip", "path": "packages/example-english.res.zip"}
  ],
  "profiles": {
    "draft": {"level": 3, "fts": false, "verify": false},
    "release": {"level": 19, "fts": true, "verify": true}
  },
  "default_profile": "draft"
}
```

| Field | Meaning |
|---|---|
| `format_version` | A program refuses a newer version. |
| `requires` | Features a program must know to build the project correctly, like critical sections in `.odix`. An unknown one is refused with its name. Version 1 defines one, `library`: the project uses a [shared library](#shared-libraries). |
| `project_id` | Identifies the project. The database holds the same value; when they differ, the project isn't built or changed, because the database may be another project's. |
| `file_name` | Name of the built files, without an extension. |
| `dictionary` | Goes into `META` and the header. With `content` `json` it also has `json`, as in `.meta.json`: the lists `no_search`, `markup` and `words`, which [say what fields mean](spec.md#json). Programs from before JSON don't know that `content` and refuse the manifest. `uuid` and `created` are set once and stay, so resource ZIPs still pair with every build. |
| `resources` | Media sources in search order; the first one that has a path wins. Loose files therefore override imported packages. `kind` is `folder`, `zip` or [`library`](#shared-libraries). |
| `profiles` | Named build settings. The names are the author's own, but each is also the name of a folder in `build/`: no `/`, no leading `.`, and no two that differ only in case. |

- **Paths** are relative to the manifest, use `/`, and stay inside the folder; `..` and absolute paths are refused. Only a library's file may be elsewhere.
- **Unknown fields** at any level are kept when the file is saved. They have no effect; a field that must have one also needs an entry in `requires`.
- **Saving** writes a new file and renames it over the old one. If the file changed on disk since it was read, saving stops and says so.
- **Text is written the same way each time:** fields in the order above, unknown ones after them by name, two-space indents, LF.

Two projects with the same `project_id` are copies of one another. An editor offers to make one a separate dictionary, which gives it a new `project_id` and `uuid`. Entry identities stay, because they record the shared origin.

## The database

SQLite, one database for each project. `application_id` marks the file and `user_version` is its format version, separate from the manifest's.

```sql
PRAGMA application_id = 0x4F445850;  -- "ODXP"
PRAGMA user_version = 5;

-- project_id, revision, modified, key_rules, body_rules
CREATE TABLE info (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE entry (
  id         INTEGER PRIMARY KEY,
  uid        BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  headword   TEXT NOT NULL,
  norm_key   TEXT NOT NULL,              -- cache for lists, see "Key rules"
  seq        INTEGER NOT NULL CHECK (seq >= 0),               -- see "Order"
  status     INTEGER NOT NULL DEFAULT 0, -- 0 none, 1 draft, 2 needs review, 3 done
  body_hash  BLOB NOT NULL CHECK (length(body_hash) = 8),     -- see "Text and hashes"
  updated_at INTEGER NOT NULL,           -- Unix time, ms
  deleted_at INTEGER                     -- set: deleted, kept as a record
) STRICT;
CREATE UNIQUE INDEX entry_order ON entry (headword, seq) WHERE deleted_at IS NULL;
CREATE INDEX entry_browse ON entry (norm_key, headword, seq) WHERE deleted_at IS NULL;

-- Apart from entry, so that listing never reads text.
CREATE TABLE entry_body (
  entry_id INTEGER PRIMARY KEY REFERENCES entry (id) ON DELETE CASCADE,
  codec    INTEGER NOT NULL,             -- 0 UTF-8, 1 zstd
  data     BLOB NOT NULL
) STRICT;

CREATE TABLE redirect (
  id         INTEGER PRIMARY KEY,
  uid        BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  key        TEXT NOT NULL,
  norm_key   TEXT NOT NULL,
  target     TEXT,                       -- every entry of this headword
  target_uid BLOB REFERENCES entry (uid),-- or this entry alone
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER,
  anchor     TEXT,                       -- the id of an element there, see "Anchors"
  CHECK ((target IS NULL) <> (target_uid IS NULL))
) STRICT;
CREATE INDEX redirect_key ON redirect (norm_key) WHERE deleted_at IS NULL;
CREATE INDEX redirect_target ON redirect (target) WHERE target IS NOT NULL;
CREATE INDEX redirect_target_uid ON redirect (target_uid) WHERE target_uid IS NOT NULL;

-- Where entries came from.
CREATE TABLE import (
  id          INTEGER PRIMARY KEY,
  kind        TEXT NOT NULL,             -- mdx, text, odix, patch
  options     TEXT NOT NULL,             -- JSON
  source_note TEXT NOT NULL,             -- JSON for META "source"
  body_rules  TEXT NOT NULL,             -- the rules of the hashes in entry_origin
  tool        TEXT NOT NULL,
  at          INTEGER NOT NULL,
  follows     INTEGER REFERENCES import (id),     -- the import this is a newer version of
  set_id      INTEGER REFERENCES change_set (id), -- its undo step; NULL: it made the project
  header      TEXT,                      -- what was cut from the entries
  footer      TEXT
) STRICT;
CREATE TABLE import_file (               -- the files the records were read from
  import_id INTEGER NOT NULL REFERENCES import (id) ON DELETE CASCADE,
  ord       INTEGER NOT NULL,
  name      TEXT NOT NULL,               -- without its folder
  size      INTEGER NOT NULL,
  sha256    BLOB NOT NULL CHECK (length(sha256) = 32),
  PRIMARY KEY (import_id, ord)
) STRICT, WITHOUT ROWID;
CREATE TABLE entry_origin (
  entry_id  INTEGER NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
  import_id INTEGER NOT NULL REFERENCES import (id),
  record    INTEGER NOT NULL,            -- number in the import, across its files; -1: see "Origins"
  headword  TEXT NOT NULL,               -- as it was then
  body_hash BLOB NOT NULL CHECK (length(body_hash) = 8),      -- as it was then
  PRIMARY KEY (entry_id, import_id, record)
) STRICT, WITHOUT ROWID;

-- Undo and history.
CREATE TABLE change_set (
  id     INTEGER PRIMARY KEY,
  label  TEXT NOT NULL,
  at     INTEGER NOT NULL,
  undone INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE change_item (
  set_id INTEGER NOT NULL REFERENCES change_set (id) ON DELETE CASCADE,
  ord    INTEGER NOT NULL,
  kind   INTEGER NOT NULL,               -- 0 entry, 1 redirect, 2 contents node
  uid    BLOB NOT NULL CHECK (length(uid) = 16),
  row    TEXT,                           -- the other state as JSON, blobs in hex; NULL: the row didn't exist
  codec  INTEGER,                        -- the other text, when the text changed
  body   BLOB,
  PRIMARY KEY (set_id, ord)
) STRICT;
CREATE INDEX change_uid ON change_item (uid, set_id);

-- Markup that was moved from the entries into the templates, see "Moving markup".
CREATE TABLE markup_move (
  id         INTEGER PRIMARY KEY,
  set_id     INTEGER NOT NULL UNIQUE REFERENCES change_set (id) ON DELETE CASCADE, -- its undo step
  cut        TEXT NOT NULL,              -- JSON: what was taken out
  templates  TEXT NOT NULL,              -- JSON: each changed template before and after
  body_rules TEXT NOT NULL               -- the rules of the hashes in moved_entry
) STRICT;
CREATE TABLE moved_entry (               -- the hashes of a text before and after
  entry_id INTEGER NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
  move_id  INTEGER NOT NULL REFERENCES markup_move (id) ON DELETE CASCADE,
  before   BLOB NOT NULL CHECK (length(before) = 8),
  after    BLOB NOT NULL CHECK (length(after) = 8),
  PRIMARY KEY (entry_id, move_id)
) STRICT, WITHOUT ROWID;

-- Contents trees, see "Contents trees".
CREATE TABLE toc_node (
  id           INTEGER PRIMARY KEY,
  uid          BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  parent       BLOB REFERENCES toc_node (uid), -- NULL: a tree
  ord          INTEGER NOT NULL,         -- its place among its siblings
  title        TEXT,                     -- NULL: the headword
  target       TEXT,                     -- a word that nothing has yet
  target_index INTEGER,                  -- which entry of that word, when not the first
  target_uid   BLOB REFERENCES entry (uid), -- or the entry
  anchor       TEXT,
  slug         TEXT,
  expanded     INTEGER NOT NULL DEFAULT 0,
  CHECK (target IS NULL OR target_uid IS NULL),
  CHECK (target_index IS NULL OR target IS NOT NULL)
) STRICT;
CREATE INDEX toc_children ON toc_node (parent, ord);
CREATE INDEX toc_target ON toc_node (target_uid) WHERE target_uid IS NOT NULL;
```

`info.revision` goes up by one with every transaction that changes the project. `info.modified` is the time of the last change that reaches the built file: an entry or redirect added, deleted, renamed, reordered or given another text, or other contents trees. It is empty after an import, and a new `status` doesn't touch it. `updated_at` is the time a row itself was last changed; moving an entry among others doesn't count.

### Entries and redirects

- **Identity** is `uid`, a UUIDv7 as 16 bytes. It stays the same when the entry is renamed. `id` is for joins inside the database only, and neither goes into the `.odix` file.
- **Deleted rows stay,** without their text once the history no longer needs it. Importing a newer source later must not bring back what the author deleted.
- **A redirect by headword** is what `@@@LINK=` means: it leads to every entry of that headword, also ones added later. **A redirect to one entry** is for headwords that several entries share, and follows its entry when it is renamed.
- **New headwords and redirect keys** may not be blank or contain control characters such as line breaks. Imported ones are kept as they are and reported by the check.
- **A redirect that leads nowhere is kept** and reported by the check. `convert` drops these, but an author has to see one to repair it.

### Anchors

`redirect.anchor` is the place in the entry a redirect leads to, for `@@@LINK=word#anchor`: the `id` of an element, without the `#`. NULL means the start of the entry. `target` is always the whole word, so a `#` in it belongs to the headword.

- **An import** takes a target apart by the rule of `convert`: only when nothing has all of it as its key and something has the part before the `#`. With `--link-anchors ignore` the anchors are left out, and the import notes `"link_anchors": false`. Newer versions of that source are then read without anchors too.
- **An edit** changes the anchor on its own. A new key or target leaves it, and so does renaming the headword it leads to.
- **An anchor** may not be empty, have spaces around it or contain control characters.
- **Databases before format 4** have no such column. They are read and built as if no redirect had an anchor, and get the column when they are opened for writing. Their redirects to `word#anchor` lead nowhere, since that was taken for a word. Importing the same source again as a newer version offers the word and the anchor instead, as a change that is preselected.

### Contents trees

The trees of the [`TOCS` section](spec.md#table-of-contents) are rows of `toc_node`. [The format of their files](toc-input.md) says what a node has; here `title`, `anchor`, `slug` and `expanded` mean the same.

- **A tree** is a row without `parent`. Its `title` is the tree's name, and it has no target.
- **A node names its entry** by `target_uid`, so it stays with the entry when that is renamed, moved or gets another text. Without a `title` it shows the entry's present headword.
- **A word that nothing has** stays in `target`, with its index, and is looked up again by every build, as in a file. So it finds its entry as soon as there is one.
- **When its entry is deleted,** the row keeps `target_uid`. A build makes the node a heading, with its title or else the headword, even when another entry has the same headword. Undo brings the entry back, and the node with it.
- **Setting trees** replaces all rows at once, as one step that can be undone. The same trees again change nothing. The words of a file become entries then, and a redirect becomes the entry and the place it leads to.
- **Single nodes** are added, changed, moved and deleted like entries, each as one step that can be undone. A node is moved and deleted with all that is below it. The limits are those of a file: 32 levels, a title or an entry, and a slug only once. A tree can't become a node, nor a node a tree.
- **`ord` may have gaps,** so that moving one node writes one row. Only the order of the numbers counts.
- **Databases before format 5** have no such table. They are read and built as if there were no trees, and get it when they are opened for writing.

### Order

The builder sorts entries by normalized key, then by the bytes of the headword. The project decides only one thing: **the order of live entries whose headwords are the same, byte for byte.** That is `seq`. Lookups show such entries in this order, and it is the `index` of DictTango's edits.

| Operation | Effect on `seq` |
|---|---|
| Import | 0, 1, 2 … within each headword, in record order |
| Add | One more than the highest `seq` of the headword's live entries, or 0 |
| Delete | Its row keeps `seq` but no longer counts; the others stay as they are |
| Import into a project | As Add. An entry that gets another text keeps its `seq`. |
| Rename | Goes last under the new headword, as if added there. The old headword keeps its gap. |
| Reorder | All live entries of the headword are numbered again from 0 |
| Undo, redo | Exactly the earlier values |

- **Unique:** `entry_order` allows a `seq` once among the live entries of a headword. **Gaps are fine,** and the value itself means nothing: programs show and exchange the position (0, 1, 2 …), never `seq`.
- **Case counts:** `Apple` and `apple` are different headwords, each with its own order. Which of the two comes first is fixed by the format.
- **Moving several rows:** SQLite checks a unique index row by row, so two rows can't swap values directly. Every change of more than one `seq`, undo included, first adds 2^40 to `seq` in all rows it touches and then writes the final values, in one transaction.

### Text and hashes

**Text is stored as the author typed it.** What goes into the file is the *built text*, made from it by one function. Builds, the preview and the hash all use that function, and its result is never saved back as the author's text.

The function has a name, `odix-body-1`:

- **`html` and `html-compact`:** links in quoted `src` and `href` attributes are rewritten, by the rules `convert` uses: `sound://x` becomes `res://x`, `bword://x` becomes `entry://x`, and a relative path becomes `res://` and the path with forward slashes and no leading `/` or `./`. Other links stay.
- **`markdown` and `text`:** nothing changes.
- **`json`** has a function of its own, `odix-body-json-1`: the [normal form](spec.md#json) of the entry, which has no white space between its tokens and keeps every token as it was typed. A text that isn't JSON yet stays as it is, so that it can be saved half finished; the check lists it and a build refuses it.
- **Nothing else is done** by `odix-body-1`. No trimming, and no change to line breaks, Unicode form, entities or markup. Applying the function to its own result changes nothing.

There are three hashes, for three purposes:

| Hash | Of what | Stored as | For |
|---|---|---|---|
| `body_hash` | XXH3-64 (seed 0) of the built text in UTF-8, without headword or templates | 8 bytes, most significant first | Finding out quickly whether a text changed |
| `base_hash` | XXH3-64 of the entry's HTML as `odix_entry_html` returns it | Not stored | Matching DictTango's edits |
| `sha256` | SHA-256 of a whole source file | 32 bytes | Telling whether a file is the one imported before |

- **Why bytes:** XXH3-64 is an unsigned 64-bit number and SQLite's `INTEGER` is signed, so half of all hashes don't fit. As bytes, `lower(hex(body_hash))` is the usual text form. Hashes are never passed on as JSON numbers, which lose digits above 2^53.
- **XXH3-64 isn't proof.** It is fast and fine for one entry against its earlier self, but not for deciding that two files are the same. SHA-256 is only computed when importing.

**`base_hash` stays exactly what it is today,** so DictTango needs no change:

| Content | `base_hash` is the XXH3-64 of |
|---|---|
| `html` | The built text, so it equals `body_hash` |
| `html-compact` | The built text with its markers expanded by the style table |
| `markdown`, `text` | The HTML that `odix-core` makes of the built text |
| `json` | The built text, so it equals `body_hash`. Changing a view changes no hash. |

For anything but `html` and `json`, a program computes `base_hash` with `odix-core` when it has an edit to compare. It must not compare the edit with `body_hash`.

**Versions.** `info.body_rules` holds the function's name and whether the content is HTML, for example `{"name": "odix-body-1", "html": true}`. When this differs from what the program and the manifest say, `body_hash` is computed again for all entries that have text when the project is next opened for writing. A change to the function needs a new name. Hashes made under different rules are never compared; that is why each import records its own.

### Layout and minifying

Two functions change white space in HTML and are used only when the author asks for it. Their rules have one name together, `odix-layout-1`; a change to what either returns needs a new one.

- **`format`**, for an import: blocks that follow each other directly begin new lines, indented by their depth, and so does what comes after a `<br>`. Where text or an inline tag touches a tag, nothing changes.
- **`minify`**, for a build: comments go, and white space in a row becomes one character, a line break where there was one. That one stays, because a stylesheet decides whether it shows.

Neither looks into styles, scripts, `<pre>`, `<svg>` and the like, or elements whose `style` sets `white-space`. Doing either twice changes nothing more. Both are only for content of type `html`: the style table of `html-compact` may hold a `<pre>`.

Entries in JSON are always laid out by an import, each field and item on a line of its own. That isn't noted and needs no name, because only white space between tokens changes, which the built text doesn't have. `minify` doesn't apply to them.

- **What can show:** with `white-space: pre`, `pre-wrap`, `pre-line` or `break-spaces` in a stylesheet both can. The import and the check before publishing name the stylesheets that have it. `format` can also show where a stylesheet makes blocks flow like text, such as `li { display: inline }`.
- **`format` changes the stored text,** so the entries' hashes are of the laid out text. The import notes `"format": "odix-layout-1"` in its `options`, and a newer version of its source is laid out the same way before it is compared, after its shared markup is cut off and before [moved markup](#after-a-move) is. That import notes it again.
- **`minify` changes only the built file.** The project's texts and `body_hash` stay. `base_hash` in that file is of the minified text, so DictTango's users lose sight of edits they made on a build without it, and the other way round. `META` says `source.minified`: `"odix-layout-1"`.

### Key rules

`norm_key` is computed by `odix-core` and by nothing else. `info.key_rules` holds the rules it was computed with, including the Unicode version. When they differ from the manifest's, for example after a hand edit, the project recomputes the column when it is next opened for writing.

**A stale `norm_key` can't spoil a build.** The builder computes keys itself and takes only the order of entries with the same headword from the project.

### Undo

Each save is one change set. An item holds the *other* state of a row: the state before the change or, once undone, the state after it. Undo and redo are the same step: swap the item with the row and turn `undone` over. Nodes of contents trees are items like entries and redirects. `norm_key` isn't in the item, and a text that comes back is hashed again, because the rules may have changed since. Sets are undone from the newest back, and a new change after an undo removes the undone sets.

Templates, media and the manifest are plain files, so this history doesn't cover them. [Snapshots](#snapshots) hold the templates and the manifest, but not the media. The one step that covers templates too is [moving markup](#moving-markup). The import that makes a project isn't a change set. One [into a project that already has entries](#importing-into-a-project) is: a single step.

A row that undoing removes takes its origins with it. They are kept in the item (`origins`), so that redo brings them back. When a new change removes the undone sets, the imports made by them go too, with their origins.

### Moving markup

Markup that entries share at their start and end can be moved into the templates later too, not only by the import. `shared.rs` finds it and says how many entries have each part; the author chooses.

- **What counts:** styles and script references before the first content of an entry or after the last, by what they load and their other attributes; and around the entry, from the outside inwards, whole elements, comments, scripts, and tags that enclose all of it. Those are listed when at least half of the entries have them. In compact HTML only what is before the first marker counts, and nothing at the end. Markdown and text have no such markup.
- **What stays:** anything with `{{`, which would become a placeholder; markup that differs from entry to entry; and what repeats in the middle of entries, for which there is no template. A part can only be moved together with those around it. Styles and scripts are listed however few entries have them, but at most a hundred.
- **Every page keeps its HTML** when parts go before and after each entry, except for white space at the ends of entries. A part that goes to a page part is there once per page instead. An entry that lacked a part gets it, because templates are around every entry.
- **The part after all entries isn't shown by DictTango yet,** which takes only the page head and the entries (`odix_entries_html`). A script moved there does nothing in that app, so it is never the first place offered, and an editor has to say so.
- **One step for undo.** `markup_move` says what was taken out and what each changed template was before and after, and `moved_entry` the hashes of each text. Undo removes the hashes and redo notes them again.
- **Entries and files together:** the transaction that changes the entries also writes the new texts of the changed templates into `info`, as `templates`. Then the files are written and the row is deleted. As long as it is there, it counts instead of the files, for every reader. Whoever opens the project for writing next finishes the work.
- **A template that was changed since** stops undo and redo, unless the program says to go back all the same. Then a snapshot is made first, as before every move.

[Newer versions and patches](#after-a-move) are compared as if nothing had been moved.

### Origins

`entry_origin` says what an entry was when it was imported: the record, the headword and the hash of the text. The next version of the source is compared with it.

- **The base** of an entry is its newest origin among one import and those it `follows`, leaving out imports whose step is undone.
- **Origins are written again only for headwords where something is different:** a text, the order of the records, or which entries there are. Then all entries of that headword that the source still has get one. So an entry whose origin is older than the others' wasn't in the last version.
- **`record` -1** means that from this import on the entry isn't compared with the source any more, because the source's text was added beside it.
- **A record left out** of a newer version is a deleted entry without text that has an origin, and a redirect left out is a deleted redirect. So they aren't offered again.
- **Hashes made by other body rules** (`import.body_rules`) say nothing about the present texts. The base is then unknown.
- `header`, `footer` and `head_tags` in `options` say what was cut from the entries. They are empty when nothing was, and `header` and `footer` are NULL in imports of format 1. `"partial": true` in `options` says that only a part of the source was taken, without remembering the rest. `"own": true` marks changes to the project's own dictionary, which no later import can follow. `package` is the path of the package its media are in. `compact_styles` are the source's numbered styles, where its entries kept their markers.

### Not in the database

Lists of links between entries, search indexes and check results can all be computed again. They go in `.work/`, so the project format doesn't change when they do.

## Shared libraries

Dictionaries of one author often use the same stylesheet, scripts, fonts, pictures or sounds. A library holds such files once, and projects name the libraries they use. A build packs the files into the project's own `.res.zip`, so the `.odix` format, the readers and the apps know nothing of libraries.

### The library

```text
example-shared/
├── example-shared.odixlib    the manifest
├── resources/                loose files
└── packages/                 ZIPs, for example of many sounds
```

```json
{
  "format": "odix-library",
  "format_version": 1,
  "requires": [],
  "library_id": "0197b000-0000-7000-8000-00000000000b",
  "name": "Example shared files",
  "resources": [
    {"kind": "folder", "path": "resources"}
  ]
}
```

`format_version`, `requires`, unknown fields and saving work as in a project's manifest, and `resources` has the same rules: `folder` or `zip`, paths inside the library's folder, the first one wins. A library can't use another library. It has no database, history or builds, and it isn't locked: its manifest and each file are replaced whole, and a build notices when something changes meanwhile.

### The link

```json
{
  "kind": "library",
  "path": "../example-shared/example-shared.odixlib",
  "id": "0197b000-0000-7000-8000-00000000000b",
  "only": ["style.css", "fonts/"]
}
```

| Field | Meaning |
|---|---|
| `path` | The library's manifest: relative to the project's with `/`, or absolute on another drive. A network share (`//server/…`) is refused unless the project is on it too: opening a project must not contact a computer its author chose. |
| `id` | Its `library_id`. Another library at that place isn't used. |
| `only` | Optional: the files and folders to take. A folder ends in `/`; there are no wildcards, and case counts, as in links. Without it all files are taken. An empty list is refused. |

- **It is used as it is at the time of the build.** Nothing of it is copied into the project, so nothing can be out of date.
- **Its place in `resources` decides.** Below the project's own media it is the default, and the project can replace single files. Above them, the library wins, which matters for imported dictionaries whose ZIP has old copies in it.
- **Files keep their paths:** a library's `style.css` is `res://style.css` in every project.
- **`requires`** gets `library` with the first link and loses it with the last. A project can link a library once.
- **Missing, another one or unreadable:** the project opens, but a build fails and names the library. An `only` item that matches nothing stops no build. `project check` reports all of these.
- **Its manifest and files are among the files a build watches.** Build All takes no lock on libraries, so one that changes in the middle reaches only the dictionaries built after that; each of them is whole in itself.
- **Snapshots** hold the link, but not the library's files, as they hold no media.
- **What a project can reach:** a link needs a manifest with the right `id`, and from a library only what is in its `resources`, and in `only`, can be built in or previewed. A project from a stranger can't read a folder that its owner didn't make a library.
- **Moving a project** takes more than its folder now: copy the library too, at the same relative place, or make an own copy first.

**An own copy** is a ZIP in `packages/` with the files the project takes, also those another source hides, in the link's place in the list. The built files stay the same, byte for byte.

## Opening

- **One writer.** Opening for writing takes an operating system lock on `.work/lock`. A second window opens the project read-only. The lock ends with its process, so a crash leaves nothing to clean up.
- **Building doesn't need that lock,** so `odix-cli` can build a project that is open in Studio.
- **WAL mode** with foreign keys on. A copy of the folder is only complete when the project is closed; an editor copies an open one with `VACUUM INTO`. Network folders aren't supported, because WAL doesn't work on them.
- **A newer database format** is refused. An older one can be read, compared and built as it is. When it is opened for writing, a snapshot that is kept is made first, and then the database is changed in one transaction. Programs that know only the older format refuse the changed project, but going back to an older snapshot always works.
- **Format 2** added `follows`, `set_id`, `header` and `footer` to `import`. **Format 3** added `markup_move` and `moved_entry`, **format 4** `redirect.anchor`, and **format 5** `toc_node`.

## Snapshots

A snapshot is a folder in `backups/` with `project.db` (made with `VACUUM INTO`, so its history is in it too), the manifest as `manifest.json`, `templates/` and `views/`. Media aren't in it. The project may be open, also in another program, while one is made.

- **The name is the time** in UTC, `20261229T101500Z`, with `-kept` at the end when only the author may remove it. A folder with such a name is always whole: it is made and removed under other names (`.new`, `.old`).
- **Nothing changed, no snapshot:** when the newest one has the same database revision, manifest, templates and views, no other is made.
- **Which ones stay:** after each new one, those that aren't kept are removed, except the newest three and the last one of each of the five newest days.
- **Going back** first makes a snapshot of the present state. Then the database is replaced in one step, then the templates, the views and the manifest. The revision still goes up, so nothing that remembers a revision mistakes the old state for the present one.
- **A database or manifest that can't be read** is moved to `backups/damaged-<time>-<n>/`, and the copy from a snapshot takes its place. This needs the writer's lock.

An editor keeps the texts it hasn't saved in `.work/session-<uuid>/`, one folder for each opening. The folder goes when the project is closed, so one that is still there means that the editor ended without closing it. Only the holder of the writer's lock may look into the folders of others. What the files in it look like is the editor's own business.

## Importing

`import` makes a new project from an MDX file or MDict source text.

The source is one MDX file, or one or more text files read in order. Beside the first text file, the files `odix-cli export` writes are used too: `<name>.meta.json` for the settings, `<name>.toc.json` for the contents trees, and the folders `<name>.templates`, `<name>.views` and `<name>.user`. For an MDX file the trees are [those that `convert` finds](toc-input.md#convert).

1. Records are read and prepared by the same code as `convert`. The shared page markup it finds goes to `templates/`, and entries are stored without it.
2. Entries, redirects, contents trees and the entries' origins go into a new database. Indexes are made at the end.
3. The MDD files and loose files beside the source go into one ZIP in `packages/`.
4. The manifest is written, with a new `project_id` and `uuid`. The case rule comes from the source, as in `convert`.

Templates are found once, here, and are then the author's. A later build doesn't look for them again: one unusual new entry would change what all entries share, and with it every stored text and hash.

Entries in JSON, which `content` in `.meta.json` or a folder `<name>.views` tells, get no templates from what they share. Their views become the project's `views/`. Without any, the import says that the project can't be built before it has `views/entry.html`.

Compact HTML keeps its markers and style table unless the import is told to expand them.

Three more things can be chosen:

- **Not looking for shared markup.** Entries then keep all of theirs, and no templates are made. Source text that comes with a `.templates` folder keeps those either way. The import notes `"find_shared": false`. A newer version is compared as [below](#the-shared-markup), which finds out by itself that nothing was cut off.
- **[Laying out](#layout-and-minifying) the entries' HTML.**
- **Leaving out the [anchors](#anchors) of redirects.**

With any of them, a build isn't what `convert` makes of the same source.

A failed or cancelled import leaves no project behind.

## Importing into a project

`project update` and ODIX Studio bring entries, redirects and media into a project that already has some. The source is one of three things:

- **a newer version** of an earlier import, or **another dictionary**: an MDX file, source text or an `.odix` file. The author says which.
- **changes to the project's own dictionary**: a [patch](#patches), or an `.odix` file with the project's own UUID, such as a build into which DictTango merged edits. These are recognised.

**Contents trees aren't compared.** They stay as they are, whatever the source has. When it has some and the project has none, a warning says so; `project toc --set` and ODIX Studio can take them from a file.

First the source is compared, which changes nothing. Then the differences are taken as chosen, all in one step. **What the author did is never changed or deleted unless they choose it.** An import doesn't stop for open conflicts, which can be hundreds: they keep the author's text.

### Pairs

An entry counts under the headword it had when it was imported, so one that was renamed or deleted is still found. Within a headword:

1. A record and an entry with the same text belong together: the text as it was imported, or as it is now.
2. If the source has as many other records as there are other entries that its last version had, they are paired in order.
3. If not, they are paired in order as far as it goes, but **unsure**, which is always a conflict.

An entry without an origin in this source is only looked at in step 1, by its present headword.

### Groups

| Group | How it is recognised | Preselected |
|---|---|---|
| Same | The source has what the project has | Nothing to do |
| Changed in the source | The author didn't change it | Take the source's text |
| Changed here | The source didn't change it | Keep |
| Conflict | Both changed it; the base isn't known; the pair is unsure; or the source's text doesn't fit into the project (below) | Keep, or leave out |
| New | No entry has this headword | Add |
| Headword exists | A new record beside entries it isn't paired with | Another dictionary: add. Newer version: leave out. |
| Deleted here | The author deleted it, or left it out before | Stays deleted |
| Gone | The source doesn't have it any more | Keep |

- **Taking a text replaces only the text:** headword, order and `uid` stay.
- **After only a part of a dictionary was taken,** a new record can't be told from one that was left out, so it isn't preselected.
- **A source with the same text as an entry the author wrote** doesn't make that entry its own.
- **Added beside a conflict,** the new entry belongs to the source from then on, and the author's doesn't.

Redirects have no origins. The source's are compared by key, target and anchor: one the project has is the same, one the author deleted stays deleted, and one whose key leads elsewhere here, also to another place in the same entry, is a conflict. Others are added; after a part of a dictionary was taken, only those that lead to an entry the project has.

### `.odix` files

An `.odix` file holds its entries without the shared markup, and says what that is; so it compares like the source it was converted from.

- It knows only where a redirect ends. A redirect of the project that goes there by way of others is the same.
- A redirect without an anchor in the file is the same as one with an anchor here, because older programs that merge edits into a file leave the anchors out.
- A redirect to one of several entries with the same headword leads to the headword here, with a warning. Pages are left out, with a warning.
- **A file that was built minified** is compared with what the project's texts are when they are minified. A text taken from it is stored as it is there, without the layout. If markup was moved into the templates since, its entries may look changed.
- **The project's own file** has no base: it doesn't say from which build it comes, or who changed what. So every text that differs is a conflict, and an entry it doesn't have is kept. One that the author only renamed is recognised by its text. Its media aren't looked at, since they came from the project.

### Patches

A patch is JSON Lines, as `odix-cli merge` reads and DictTango exports it. Its changes are made one after another to a list of the project's entries, as `merge` does, and the result is compared. Several files are read in order.

- **With `base_hash`**, the entry is the one that has this text: at `index`, or else elsewhere under the headword. The change is then preselected, a deletion too. If no entry has the text, one that already has the change is the same, and one that the author deleted stays deleted. Otherwise the entry at `index` is a conflict.
- **A `base_hash` of a minified build** is recognised too, for entries that weren't changed or deleted since. The new text is stored without the layout, as the patch has it.
- **Without it,** as for edits of an MDX file, a text that differs is a conflict. Notes are added, since they overwrite nothing.
- A new text loses the project's header and footer when it has them.
- `redirect` adds a redirect. With an `anchor`, one that leads to the same word already gets the new place; without, any place is the same. `unlink` is a conflict, because nothing says what the redirect was. Deleting a headword deletes its redirects too.
- A change whose headword isn't in the project is listed and left out.
- A change to a project in JSON must hold JSON, as `content` `json` in the patch says, and only such a project takes one.
- Other patches hold HTML, so they don't fit a project in Markdown or text. `odix-cli merge` refuses HTML for a file in plain text too, but takes it for one in Markdown, where HTML is allowed: the reader sees the same. A project is what the author goes on writing in, and there the HTML that an app made of an entry would replace its Markdown. DictTango's other export of edits, `.json`, is refused.

### The shared markup

A new version must lose exactly what the first import cut off, or every entry looks changed. What was noted at the import, the project's `templates/`, what all entries of the new source share, and nothing are tried on up to about 20,000 entries. The way that makes the most of them equal to their base is used for all.

- An entry that lacks the header or footer keeps its whole text and is a conflict.
- Leading style and script tags are cut off when the page head has the same or the earlier import cut them off. Others stay in the entry, with a warning.
- **Another dictionary's header and footer stay in its entries** (a program can offer to cut them off). Its leading style and script tags are cut off, and those the page head doesn't have are listed: adding them would change all of the project's entries.

### After a move

[Moving markup](#moving-markup) changes nearly every text, but it isn't a change by the author. A newer version loses what the first import cut off, and then what each move took out since, in order.

- **The source didn't change an entry** if its text, after only the moves that were made before the entry's origin, has the hash in `entry_origin`.
- **The author didn't change it** if following `before` to `after` in `moved_entry` leads from that hash to the present one. If a move's hashes were made by other body rules, the base is unknown.
- **A new or changed entry that lacks what is around every entry now** is a conflict, like one that lacks the header. Missing styles and scripts don't matter, and neither does anything that went to a page part.
- An import notes the header and footer without the moves. An entry that gets the source's text gets a new origin too, if there was a move since its last one.
- **Another dictionary** keeps its markup. Only moves made after its first import count for its newer versions.
- **A patch made on an older build** names a text that is gone; `before` tells which entry it was, and the new text loses what was moved since. If it lacks some of that, it is a conflict. A note ends up inside a moved wrapper. In compact HTML the hashes are of another text, so such a change is a conflict.
- **An older build of the project** doesn't say how old it is. The number of moves that makes most entries equal is used for all.
- A comparison made before a move, or before one was undone or redone, can't be used for an import.

This holds for imports into the project. `odix-cli merge` knows only the `.odix` file, so there an older patch finds no entry with its hash.

### Content types

Compact HTML keeps its markers when the source has the same styles as the project, or, for a newer version, as the import it follows; otherwise they are expanded with the source's styles. So an author can change a style, and the next version of the source shows only its own changes. The project's styles stay as they are, and a style that it lacks and the source has is mentioned.

The import notes the source's styles as `compact_styles` in its `options`. Imports from before this have no note: the first time the manifest is saved with other styles, they get those the project had until then. HTML in a compact project is a conflict where it holds something that reads as a marker. HTML, Markdown, text and JSON can't be mixed.

Entries in JSON are compared by their normal form, so another layout is no difference. Nothing is cut off them, and a new text is laid out. The project's views and its lists of what fields mean stay as they are; when the source has others, that is mentioned, because its new entries may need them.

### Media

The media of a source are those beside it, as for a new project. Those that the project doesn't have, or has with other content, go into a new ZIP in `packages/`; the program can leave them out.

| | Place in `resources` | Same path, other content |
|---|---|---|
| Newer version | Before the newest package of the import it follows | The new file is used, unless a source before that place has the path |
| Another dictionary | Last | The project's file stays in use, and the path is listed |

Files are compared by size and CRC-32. Older packages stay, because entries that were kept may need them.

### Writing

1. If the disk hasn't enough space for a snapshot, the new texts and the media, the import stops.
2. The new package is made in `.work/`, then a snapshot.
3. All changes are made in one transaction, as the undo step "Import *file*". An entry that isn't what the comparison saw stops it, and nothing is written. A new comparison takes over the choices for all that is still the same difference.
4. The package is moved into place and added to the manifest.

A crash between the last two leaves the entries without their media; importing the file again brings them. **Undoing an import doesn't take its media back:** the package stays in `resources`, where the author can remove it.

If there is nothing to change, nothing is written, not even the import. Comparing keeps the source's texts in `.work/compare-<id>.tmp`.

## Changing many entries

`bulk.rs` finds and replaces, and renames headwords together with what leads to them. Each such change is one transaction and one step for undo.

### Renaming with the links

An ordinary rename changes one entry's headword and nothing else. Links are text, so on request they are changed too, in every entry:

- **What is a link:** `entry://` and `bword://` in a `src` or `href` attribute, and in Markdown `](entry://…)`, `<entry://…>` and `[name]: entry://…`. In JSON, it is each string in a field that `words` names, which is a headword as it stands, and the links in the strings that `markup` names. A link that a script makes can't be found.
- **Where it leads** is decided by the key rules, as in a lookup. The words are tried in this order, and the first that any entry or redirect had before the change counts: all that follows the scheme; without `#…`; without a `/` at the end; and the same with the `#` written as `%23`. So a link to `C#` isn't taken for one to `C`.
- **What becomes of it:** the headword is replaced. The scheme, the fragment and the quotes stay. The new word is percent-encoded if the old one was; `%` and `#` in it always are.
- **Redirects** to the old headword get the new one as their target. One whose own key is the new headword is deleted, since it would lead to itself. Redirects to one entry follow it in any case.
- **When something else has the old headword too,** another entry or a redirect, nobody can tell what a link means. For one headword the author decides; when many are renamed at once, the links to such a headword stay.
- **Only another spelling** of the same key changes no link: they still lead there.
- **In JSON** only the strings that change are written again. The rest of the entry keeps every character.
- **Templates and views** are files, which undo doesn't cover. They aren't changed; the result names those with links to an old headword.

When several headwords change at once, links follow all of them in one pass, by what they meant before. Two entries can so exchange their headwords.

### Finding and replacing

- **It works on the text as the author typed it,** not on the built text, or on headwords.
- **Regular expressions** are those of Rust's `regex` crate. `^` and `$` fit at every line, and `\r\n` is one line break. In the replacement, `$1` and `${name}` stand for a group, `$0` for all that was found and `$$` for a dollar sign; `\n`, `\t` and `\\` work as well. `$10` is group 10, or group 1 and a `0` when there are fewer. A group that doesn't exist is an error, never an empty text.
- **An entry in JSON that would no longer be JSON** is left out, and counted.
- **An entry counts only if it changes.** What was found is kept as entry, hash and number of places. If one of the entries has another text by the time of replacing, nothing is written (`outdated`).
- **A headword that would be empty** or get a control character is left out, and counted.

## Building

One build runs at a time in a project; it holds an operating system lock on `.work/build.lock`. A build first captures the project, then builds from what it captured, then publishes the result.

### The snapshot

A build must see the project as it was at one moment, even while it is being edited. SQLite gives this for the database but nothing does for files, so the build checks that the files stood still:

1. Read the manifest. List every input file with its size and modification time: the manifest, `templates/`, `views/`, `user/`, the manifest's resources, and the manifests and resources of its libraries.
2. Open a read transaction on the database and read `info`. The read fixes the snapshot; `BEGIN` alone doesn't.
3. Read the templates, views and USER items into memory, and pack the media into the new `.res.zip`.
4. List the files again. If the lists are the same, no file changed between steps 1 and 4, so what was read belongs to the moment of step 2. If not, throw the capture away and start again.

After three failed tries the build stops and names the files that keep changing. Edits to entries never cause a new try. From step 4 on, only the captured data and the open transaction are read, also by the check at the end.

- **Limit:** a file rewritten with the same size and the same modification time isn't noticed.
- **Media that didn't change aren't packed again.** `.work/media.json` holds, for each profile's ZIP, a hash of what it was made from: the UUID, the media sources in their order with `only`, and every file's path in them, size and modification time, all from the list of step 1. When a ZIP in `build/` has the same hash, and still its own size, time and UUID, the new generation gets it, as a second name of the same file where the disk allows that. A file changed within three seconds before it was packed could change again without a new time, so such a ZIP isn't used again. The note is a cache: without it the media are packed.
- **One moment isn't one intention.** If the author has renamed an image but not yet the link to it, the snapshot holds just that. `project check` reports the missing file.

### What is built

The pipeline gets a `Source` with the entries in list order, as built text, then the redirects, and these options:

| Option | From |
|---|---|
| Title, languages, key rules, `custom`, `uuid`, `created` | The manifest |
| `modified` | `info.modified` |
| `source` | The note of the import that made the project, or of the newest version of its source, as `convert` writes it. Without an import, only that the templates were given. |
| Templates | `templates/`, always as given templates, also when there are none |
| Views | `views/`, when `content` is `json`; without `entry.html` nothing is built |
| Resources | The ZIP packed in the snapshot |
| USER section | `user/` |
| Contents trees | `toc_node`, with entries as records, and words as in a file |
| Level, full-text index, check | The profile |

A build can be told to [minify](#layout-and-minifying) the entries, and to leave the media out. These aren't in the manifest: a program that didn't know them would build something else without saying so.

A build whose check finds a mistake isn't published. An entry or redirect with a blank headword or key, which only an import can bring, isn't such a mistake: no lookup can find it, and `project check` reports it.

A profile that doesn't exist is an error, never replaced by another.

### Publishing

No file system replaces two files in one step. A dictionary and its ZIP are therefore published together as one **generation**: a new folder with a number, `build/release/12/`, that is never changed afterwards. The highest number is the current one.

1. Everything is written to `build/<profile>/.new/`, checked if the profile says so, closed and flushed to disk.
2. `.new` is renamed to the next number. **This is the moment of publishing,** and it happens completely or not at all.
3. Older generations are removed. Each is first renamed to `.old-<number>` and then deleted, so a folder with a number is always complete.

| Interrupted | Afterwards |
|---|---|
| Before the rename | The old generation is current |
| After it | The new generation is current |
| While removing old ones | The new generation is current; at most a `.old-…` folder is left |

The next build deletes a leftover `.new` and `.old-…`, which is safe because it holds the build lock. There is no journal and nothing to repair.

- **Files in use:** Windows refuses to rename a folder while a file in it is open. An old generation that a reader has open stays until a later build. If something else, such as a virus scanner, holds the new one, the rename is retried for a few seconds; then the build fails and the old generation stays current.
- **No media:** the generation has no ZIP, so an older one can't be taken for it.
- **Media left out:** neither has it one. `META` still names the ZIP, because a reader with one from an earlier build can go on using it: they pair by UUID. The next build with media packs them again, unless another profile's generation has them.
- **`-o folder`** publishes one generation to a folder of the author's choice, in the same way. The folder must not exist yet.

`convert`, `odix-cli build` and `merge` write their files as before.

### To a folder for readers

An editor can check a project, build it and put the finished files in a folder outside it (`publish` in `odix-project`):

1. **Check and build from one snapshot.** What `project check` looks for, except anchors that aren't in their entry, is looked for in exactly what is built, and the built file is always compared with the project, whatever the profile says. The result is an ordinary generation in `build/`.
2. **The author decides** when there are problems. Editing can go on meanwhile. Some facts are only mentioned: no author, licence or language, entries marked draft or needs review, links to words that nothing has, no full-text index, media that were left out, and stylesheets with which minifying may show.
3. **That generation is copied,** not a new one built. If another build has removed it, publishing stops and says so. The build lock is held during the copy.

Each publication is a new folder in the chosen one, `example-english 2026-12-29`, then `example-english 2026-12-29 (2)`. The files are copied to `.odix-<project_id>.new` there, flushed, compared with the generation, and then the folder gets its name. So a publication appears completely or not at all, and nothing that was there is replaced.

- **When it is stopped,** the unfinished folder is deleted, or by the next publication of the same project there.
- **Refused:** a folder inside the project or inside a library it uses, because its files could become media.
- **Limit:** the comparison may be answered from the system's memory, so it doesn't prove that a removable drive has stored the files.

## Commands

```text
odix-cli project import <x.mdx | source.txt…> <folder> [--expand-compact] [--no-templates] [--format] [--link-anchors keep|ignore]
odix-cli project update <x.odixproj> <x.mdx | x.odix | source.txt…> (--newer[=import] | --other) [--dry-run] [--json]
    [--conflicts keep|take|beside] [--gone keep|delete] [--no-media] [--review]
odix-cli project update <x.odixproj> <patch.jsonl… | own.odix> [the same options]
odix-cli project build <x.odixproj> [--profile release] [-o folder] [--minify] [--no-media]
odix-cli project toc <x.odixproj> [--set <x.toc.json | x.ncx> | --get <file> [--force] | --remove]
odix-cli project check <x.odixproj>
odix-cli project info <x.odixproj> [--json]
odix-cli solution build <x.odixsln> [--profile release]
```

`update` takes what is preselected, except as the options say, and lists the conflicts. `--newer` follows what the project was made from, or the import with that number, and always its newest version.

`toc` shows the contents trees, puts those of a file in their place, writes them to a file as `odix-cli export` does, or removes them. A file with a mistake changes nothing. `--get` writes a node whose entry was deleted as a heading and says so.

`build` prints the paths of the new files, and `info` those of each profile's current generation and of the libraries. `check` changes nothing, and fails when it finds a problem:

- redirects that lead nowhere or in circles
- media that are linked but missing, in entries, templates and compact styles (HTML only; names are compared with case)
- media sources of the manifest that are missing
- libraries that can't be used, and items of `only` that match nothing
- contents nodes whose word nothing has, or whose entry was deleted
- links `toc://slug` to a contents node that doesn't exist (HTML only)
- blank headwords and keys, and ones with control characters
- in a dictionary in JSON: mistakes in the views, entries that aren't JSON or that the views can't show, and entries that don't fit `views/schema.json`, each with the first thing that is wrong

`schema.json` is a [JSON Schema](https://json-schema.org). Nothing but the check and editors use it: an entry that doesn't fit can still be built. A schema can't refer to other files or to the network.

Four things are only mentioned: a pointer in `json` that fits no field of any entry, links to words that no entry and no redirect has, because many dictionaries have them, redirects and contents nodes whose anchor isn't in their entry, because a script may make the element, and stale keys, because they don't change what is built. An editor looks for the anchors only when it is asked to, since that takes a second look at each of these entries. Links in HTML and Markdown count, also those in templates and compact styles, unless a placeholder is in them.

`solution build` is "Build All" of a [Solution](#solutions). `--profile` replaces the profile the Solution names, for this run. It names each project, prints what `project build` prints for it, and fails when a project was not built, or when none is marked.

## Solutions

A Solution is a list of projects, and of the libraries they share if the author wants to see those too. It knows its projects; they don't know it.

```json
{
  "format": "odix-solution",
  "format_version": 1,
  "requires": [],
  "solution_id": "0197b000-0000-7000-8000-000000000003",
  "name": "Example Dictionary Suite",
  "groups": [{"id": "g1", "name": "English", "parent": null}],
  "projects": [
    {
      "id": "0197a1c2-0000-7000-8000-000000000001",
      "kind": "dictionary",
      "path": "example-english/example-english.odixproj",
      "group": "g1",
      "build_all": true
    }
  ],
  "build_all": {"profile": "release", "on_error": "continue"}
}
```

All it needs from a project is `project_id` and the manifest's path, and both exist from version 1. The order of `projects` is the order shown and built. In a tree, the groups come before the projects beside them; whoever changes the list puts `projects` in that order. A path may lead outside the Solution's folder, and one on another drive is absolute.

- Adding, moving or removing a project changes only the `.odixsln`. The code that handles Solutions has no function that deletes project files.
- A project can be in several Solutions, and opening one alone gives an unsaved Solution around it.
- A missing project, or an unknown `kind`, stays in the list and is shown as unavailable.
- "Build All" builds the projects marked for it one after another, in the list's order, each as it is built alone. One that is missing or has no such profile fails. `on_error` says whether the rest is still built (`continue`) or not (`stop`). Cancelling stops it in any case; what was built before stays.
- Removing a group moves what was in it to the group around it.
- A [library](#shared-libraries) is listed with its `library_id`, `"kind": "library"` and `"build_all": false`. Versions without libraries would otherwise try to build it. Build All ignores it whatever that field says. Projects find their libraries by their own links, so the list is only for the author's overview, and removing a library from it changes no project.
- Later features between projects are declared in the project that uses them, with an entry in `requires`.

## Crates

```text
odix-tools      convert, export, merge, pipeline
odix-project    this page, except Solutions         uses core, tools, SQLite, SHA-256
odix-workspace  Solutions                           uses project, tools
odix-cli        the command line                    uses tools, project, workspace
```

- **`odix-cli` has its own crate,** because it uses `odix-project`, which needs the pipeline in `odix-tools`. Inside `odix-tools` the two crates would need each other.
- **The apps don't get SQLite.** `odix-core`, `odix-tools` and `odix-ffi` never depend on `odix-project`, and CI checks this.

The pipeline in `odix-tools` has three things for this. None changes what `convert` and `odix-cli build` write.

1. `prepare`: reading and preparing the records and finding the templates, a step that `convert` and `import` share.
2. `Record::Redirect`, a redirect by headword, so that a project needn't write `@@@LINK=` text, and `Record::Finished`, **finished text** that is stored exactly as it is.
3. `merge` passes entries it doesn't touch as finished text when the file has given templates.

The finished text is needed because `convert` drops spaces at the end of an entry *before* it takes off the shared footer. In `word </div>`, the space is inside the entry. Once the footer is a template, the stored text ends with that space, and trimming it again would change the entry and its `base_hash`.

## Tests

**Same as `convert`.** Each fixture, and made-up dictionaries with media, compact HTML, Markdown and text, go MDX or source text → project → build. `convert` runs with the project's `uuid` and `created` and the same settings. The two results may differ only here:

| Where | Allowed difference |
|---|---|
| `META` | `/source/templates`: missing from `convert`, `"given"` in the project's file |
| Section table | `META`'s length and checksum; the offsets of later sections if `META` takes up another 4 KB page |
| Header | The CRC, which covers the section table |

Every other `META` field, every other section and the whole `.res.zip` must be the same. The test compares `META` field by field and fails on a difference that isn't in the table, and also when the one in the table is missing.

**Builds**
- Two builds of an unchanged project give identical files, with no exceptions; also when entries are edited during one of them, or `norm_key` is stale.
- Changing the manifest, a template, a media file or a USER item during the capture gives a build of the state before or after the change, never a mixture. A file that keeps changing stops the build with its name, and the old generation stays.
- A build stopped at every step of publishing leaves a current generation whose two files belong together, and the next build cleans up. An old generation that is open in a reader survives and is removed later.
- A build without media after one with media has no ZIP.
- Unchanged media are packed once, also for another profile. Any change to them, their order or the UUID packs them again, and so does a damaged or missing note or ZIP. The ZIP is the same, byte for byte, either way, and can be used again while a reader has it open.

**Layout and minifying**
- Random pieces of HTML keep their tags and words and what a reader sees of them, and a second time changes nothing.
- In a project that was laid out, the same source has no differences, a newer version only its own, also after markup was moved.
- Of a minified build that is compared with its project, and of patches made on it, every entry is found.

**Libraries**
- A project with a library builds to the same bytes as one with an own copy of it, with and without `only`, and in either order.
- A missing library, another `library_id`, a path that leads out of a library, and a file that `only` leaves out are refused.
- Changing a library, or only its manifest, during the capture gives a build of the state before or after the change, never a mixture.
- Adding a library and removing it again leaves the project's manifest as it was.

**Hashes**
- A hash of 2^63 or more is stored and read back unchanged, and `lower(hex(body_hash))` equals what `odix_entry_hash` returns for the built HTML entry.
- `base_hash` for each content type equals that of the built file, including compact markers and an entry whose text ends with a space.
- `odix-body-1` has fixed examples of input, output and hash. They may never change.
- The normal form of an entry in JSON has the hash that `odix-cli` gives the built entry, however it was laid out.
- After a change of content type, or of the rules' name, `body_hash` is computed again.
- `merge` on a project's file leaves the hash of every untouched entry as it was.
- An import of several text files records each file's SHA-256.

**Order**
- Two live entries can't have the same headword and `seq`; a deleted one doesn't count.
- Random adds, deletes, renames and reorders, each undone and redone, restore the exact rows.
- Reversing the entries of one headword changes the built file's order and nothing else about them.

**Importing into a project**
- After the author changed a numbered style, once or more, a newer version shows only what changed in it, also in a project whose imports have no note of the styles.
- The same source again changes nothing, not even the revision; also after the templates were changed, and with a new entry that lacks the shared header.
- Each group with each choice; entries of one headword that were changed, moved, added or left out on either side.
- Random edits, then random newer sources, several times over: no text of the author is lost, nothing settled is asked again, and undo and redo restore the exact rows, origins too.
- A project nobody edited, with everything taken, has the same texts for each headword as a new import of that source.
- After a part of another dictionary was taken, its next version preselects nothing that was left out.
- Any choices do exactly what was announced, and a new comparison takes them over.
- Comparing, importing, undoing and redoing, cancelled at every check, leave the database as it was.
- An `.odix` file compares exactly like the source text it was converted from.
- A patch gives the entries that `odix-cli merge` makes of the built file, and importing it again changes nothing.
- New media win or lose as their place says, and importing them again packs nothing.
- A project of format 1 is read, compared, built, changed, and brought back from its old snapshot.
- Two copies of a project, one with moves of markup between random edits, newer versions and choices, get the same groups, reasons and texts, apart from the markup; so do patches made on a build from before the moves.

**The rest**
- Redirects that lead nowhere survive an import and are reported.
- Unknown manifest fields, and missing projects in a Solution, survive a save.
- What is checked before publishing is what is built, also when the project is repaired at any point of the build. Publishing, cancelled at every check, leaves nothing in the chosen folder.
- Import and build, cancelled at every check, leave the old files (as `tests/jobs.rs` does).
- A database with another `project_id` is refused.
- Adding a project to a Solution and removing it leaves every project file unchanged, and building it alone or through a Solution gives the same bytes.

**Moving markup**
- When only parts around entries are moved, every page has the same HTML as before, except for white space at the ends of entries.
- Stopped at any point, a move, its undo or its redo leaves the state before or after, for builds and snapshots too.
- A template that was changed since stops undo; going back all the same makes a snapshot first.

**Contents trees**
- Random dictionaries with random trees: a project made of the source builds the same `TOCS` section as `convert`, and so do the trees when they are written out and set again, which changes nothing.
- Nodes stay with their entries when those are renamed, reordered, deleted and brought back.
- Single nodes added, changed, moved and deleted at random give what the same steps give in a plain list, in the project, after undo and redo, and in the built file.
- Undo and redo of trees between edits of entries restore each state; cancelled at every check, they and setting trees leave the database as it was.
- A project of format 4 is read, checked, built and changed.

**Changing many entries**
- With random links and renamed headwords, every link leads to the same entries afterwards; those that led elsewhere, or to entries that weren't all renamed, are the same bytes. One undo restores the exact rows.
- Links in each form: scheme, quotes, fragment, encoded or not, special characters, Markdown.
- Cancelled at every check, each of these leaves the project as it was.

## Open questions

1. **A fixed path for the built file.** With numbered folders the path changes with each build. That is the price of publishing two files together. A copy at a fixed place would bring back the moment when only one of the two is new.
2. **A mixed pair outside the project.** If someone copies the `.odix` of one build and the ZIP of another, nothing notices, because the ZIP's comment holds only the dictionary's UUID, which stays the same. Marking each build would need a change to the `.odix` specification.
3. **`source` for a project that wasn't imported.** `META` `source` comes from an import. A project started from nothing writes only `"templates": "given"` there. Whether it should also name the program that made it isn't decided; no command creates one yet.
4. **Making a copy a separate dictionary** changes `project_id` in both the manifest and the database. A crash between the two leaves a project that is refused. How an editor recovers must be decided with that feature.

## Left for later

- Importing into a project: headwords that were renamed in the source (they show as one gone and one new), mixing two texts, and the source's settings, templates, contents trees and author's data.
- A new project from an `.odix` file. `odix-cli export` and `project import` do it in two steps.
- Moving markup from the templates back into the entries, other than by undo, and moving it with `odix-cli`.
- Page entries: the format has them, but the pipeline doesn't write them yet.
- A text form of the entries for Git, project packages.
- Importing entries from JSON Lines.
- Shared templates, views and numbered styles, libraries that use others, and commands that make or link a library.
